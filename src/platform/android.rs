//! JNI entry points. Only the Application context is retained, never an Activity.
use crate::{
    db::*,
    net::{self, Core, Event, Shared},
    screen,
    vault::*,
};
use anyhow::{Context, Result, bail, ensure};
use crossbeam_queue::ArrayQueue;
use data_encoding::BASE64;
use jni::{
    JNIEnv, JavaVM,
    objects::{GlobalRef, JByteArray, JClass, JObject, JShortArray, JString, JValue},
    sys::{jbyteArray, jint, jstring},
};
use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
};
use zeroize::Zeroizing;
static VM: OnceLock<(JavaVM, GlobalRef)> = OnceLock::new();
struct Client {
    runtime: tokio::runtime::Runtime,
    core: Shared,
    root: PathBuf,
}
static CLIENT: OnceLock<Client> = OnceLock::new();
static REV: AtomicUsize = AtomicUsize::new(1);
static ERROR: Mutex<Option<String>> = Mutex::new(None);
type Frame = (Vec<u8>, u32, u32);
static FRAME: Mutex<Option<Frame>> = Mutex::new(None);
static SYSTEM: OnceLock<Arc<ArrayQueue<[f32; 960]>>> = OnceLock::new();
pub fn take_frame() -> Option<Frame> {
    FRAME.lock().unwrap().take()
}
pub fn system_audio() -> Arc<ArrayQueue<[f32; 960]>> {
    SYSTEM.get_or_init(|| Arc::new(ArrayQueue::new(4))).clone()
}
pub fn wrap(src: &[u8], protect: bool) -> Result<Zeroizing<Vec<u8>>> {
    let (vm, context) = VM.get().context("Java VM")?;
    let mut e = vm.attach_current_thread()?;
    let data = e.byte_array_from_slice(src)?;
    let response = e.call_method(
        context,
        "protect",
        "([BZ)[B",
        &[JValue::Object(&data), JValue::Bool(protect as u8)],
    );
    if e.exception_check()? {
        e.exception_clear()?;
        bail!("Ключ Android недоступен. Проверьте разблокировку устройства.")
    }
    let result = JByteArray::from(response?.l()?);
    ensure!(!result.is_null(), "Keystore");
    let plain = Zeroizing::new(e.convert_byte_array(&result)?);
    if !protect {
        e.set_byte_array_region(&result, 0, &vec![0; plain.len()])?;
    }
    Ok(plain)
}
fn emit(ev: Event) {
    if let Event::Video(_) = &ev {
        return;
    }
    REV.fetch_add(1, Relaxed);
    match ev {
        Event::Alert(text) => {
            let Some((vm, ctx)) = VM.get() else { return };
            if let Ok(mut e) = vm.attach_current_thread() {
                let _ = e.with_local_frame(8, |e| -> jni::errors::Result<()> {
                    let s = e.new_string(text)?;
                    e.call_method(ctx, "alert", "(Ljava/lang/String;)V", &[JValue::Object(&s)])?;
                    Ok(())
                });
                let _ = e.exception_clear();
            }
        }
        Event::Error(s) => *ERROR.lock().unwrap() = Some(s),
        _ => (),
    }
}
fn boot(e: &mut JNIEnv, app: JObject, dir: JString) -> Result<Value> {
    if CLIENT.get().is_some() {
        return Ok(json!({}));
    }
    let root = PathBuf::from(String::from(e.get_string(&dir)?));
    if VM.get().is_none() {
        let vm = e.get_java_vm()?;
        let ctx = e.new_global_ref(&app)?;
        VM.set((vm, ctx))
            .map_err(|_| anyhow::anyhow!("Повторная инициализация"))?;
        let (vm, ctx) = VM.get().unwrap();
        // Both pointers are owned by process-lifetime VM here.
        unsafe {
            ndk_context::initialize_android_context(
                vm.get_java_vm_pointer().cast(),
                ctx.as_obj().as_raw().cast(),
            )
        };
    }
    let tag = if root.join("current").exists() {
        let tag = fs::read_to_string(root.join("current"))?;
        ensure!(valid_uid(&tag), "Профиль");
        tag
    } else {
        "default".into()
    };
    let db = Db::load(&root.join(tag))?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let core = Core::new(db, emit);
    let c = core.clone();
    runtime.spawn(async move {
        loop {
            match net::start(c.clone()).await {
                Ok(ep) => {
                    c.retry();
                    ep.closed().await;
                }
                Err(_) => c.state("Сеть недоступна"),
            }
            c.wait_retry().await;
        }
    });
    CLIENT
        .set(Client {
            core,
            runtime,
            root,
        })
        .map_err(|_| anyhow::anyhow!("Уже запущено"))?;
    Ok(json!({}))
}
fn state(c: &Shared, id: &str, revision: usize) -> Result<Value> {
    let s = &c.sound;
    let info = s.info();
    let stage = info.as_ref().map_or(0, |v| v.1);
    let peers = s.peers();
    let rev = REV.load(Relaxed);
    let stat = if stage == 3 {
        s.diagnostics(c)
    } else {
        String::new()
    };
    let viewing = s.share_owner().is_some();
    let mut v = json!({"stage":stage,"muted":s.muted.load(Relaxed),"sharing":s.sharing.load(Relaxed),
        "viewing":viewing,"stats":stat,"rev":rev,"notice":ERROR.lock().unwrap().take()});
    let db = c.db();
    if stage != 0 {
        v["call"] = json!(db.label(&info.unwrap().0));
        v["peers"] = json!(
            peers
                .iter()
                .map(|(k, p)| json!({"id":k,"name":db.label(k),"joined":p.joined,
            "volume":db.profile.prefs.get(k).and_then(|p|p.volume).unwrap_or(100)}))
                .collect::<Vec<_>>()
        );
    }
    if rev == revision || revision == i64::MAX as usize {
        return Ok(v);
    }
    let me = display(db.id());
    let mut rows = Vec::new();
    for (k, t) in &db.contacts {
        if t.status == Status::Removed {
            continue;
        }
        rows.push(
            json!({"id":k,"name":db.label(k),"status":format!("{:?}",t.status),
            "route":c.peer_status(k),"unread":db.count(k,false,0)?,"online":c.mesh(k)}),
        )
    }
    for (k, r) in &db.rooms {
        if r.left.contains(&me) {
            continue;
        }
        rows.push(
            json!({"id":k,"name":r.name,"status":if r.active(&me){"Group"}else{"Join"},
        "route":format!("Группа · {}",r.members.len()),"unread":db.count(k,false,0)?}),
        )
    }
    v["rows"] = json!(rows);
    v["me"] = json!(me);
    v["name"] = json!(db.profile.name);
    v["quality"] = json!(db.profile.audio.quality);
    v["echo"] = json!(db.profile.audio.echo);
    v["noise"] = json!(if db.profile.audio.suppress {
        db.profile.audio.noise
    } else {
        0
    });
    v["agc"] = json!(db.profile.audio.agc);
    v["network"] = json!(c.network.lock().unwrap().clone());
    if !id.is_empty() && (db.contacts.contains_key(id) || db.rooms.contains_key(id)) {
        let entries = db.history(id, 80, "")?;
        v["messages"]=json!(entries.iter().map(|e|json!({"me":e.own,"text":e.body.summary(),
            "author":if e.own{"Я".into()}else if e.body.author.is_empty(){db.label(id)}else{db.label(&e.body.author)},
            "time":e.stamp,"state":e.state})).collect::<Vec<_>>());
    }
    Ok(v)
}
fn command(j: &Value) -> Result<Value> {
    let client = CLIENT.get().context("Профиль ещё не открыт")?;
    let _guard = client.runtime.enter();
    let c = &client.core;
    let s = &c.sound;
    let id = j["id"].as_str().unwrap_or("");
    let text = j["text"].as_str().unwrap_or("").trim();
    let number = |key: &str| j[key].as_u64().unwrap_or(0);
    match j["cmd"].as_str().unwrap_or("") {
        "service" => {
            return Ok(
                json!({"stage":s.info().map_or(0,|v|v.1),"sharing":s.sharing.load(Relaxed)}),
            );
        }
        "state" => return state(c, id, number("rev") as usize),
        "retry" => c.retry(),
        "add" => {
            let k = c.db().add(text)?;
            c.wake(&k);
        }
        "invite" => return Ok(json!({"text":c.invite()?})),
        "accept" => c.update(id, Status::Friend)?,
        "decline" => c.update(id, Status::Declined)?,
        "block" => c.update(id, Status::Blocked)?,
        "join" => {
            c.db().room_action(id, "join", "")?;
            c.wake(id);
        }
        "group" => {
            let ids: Vec<String> = serde_json::from_value(j["members"].clone())?;
            let k = c.db().new_room(text.into(), String::new(), ids)?;
            c.wake(&k);
        }
        "read" => {
            c.db().read(id)?;
            c.wake(id);
        }
        "send" => {
            ensure!(
                !text.is_empty() && text.len() <= MAX_TEXT,
                "Проверьте длину сообщения"
            );
            c.db().record(id, &Body::new(text.into()), true, "")?;
            c.wake(id);
        }
        "volume" | "settings" => {
            let mut db = c.db();
            let mut p = db.profile.clone();
            if !id.is_empty() {
                parse(id)?;
                p.prefs.entry(id.into()).or_default().volume =
                    Some(number("volume").min(200) as u16);
            } else {
                ensure!(valid_name(text), "Проверьте имя");
                p.name = text.to_string();
                p.audio.quality = number("quality").min(3) as u8;
                p.audio.echo = number("echo").min(2) as u8;
                p.audio.noise = number("noise").min(2) as u8;
                p.audio.suppress = p.audio.noise != 0;
                p.audio.agc = j["agc"].as_bool().unwrap_or(true);
            }
            db.configure(p)?;
        }
        "call" => s.dial(c, id, false)?,
        "answer" => s.answer(c),
        "end" => s.end(c),
        "mute" => {
            s.muted.store(j["on"].as_bool().unwrap_or(true), Relaxed);
        }
        "capture" => {
            ensure!(s.info().is_some_and(|v| v.1 == 3), "Нет звонка");
            take_frame();
            while system_audio().pop().is_some() {}
            screen::preview(c.clone(), screen::targets().remove(0), 0)?;
            s.loopback
                .store(j["sound"].as_bool().unwrap_or(false), Relaxed);
            s.sharing.store(true, Relaxed);
        }
        "stopCapture" => {
            s.stop_share();
            take_frame();
        }
        "backup" => {
            let b = {
                let db = c.db();
                Backup {
                    seed: db.keys.secret.to_bytes(),
                    name: db.profile.name.clone(),
                    avatar: db.profile.avatar.clone(),
                }
            };
            let pass = j["pass"].as_str().context("Пароль")?;
            return Ok(json!({"data":BASE64.encode(&b.export(pass)?)}));
        }
        "restore" => {
            ensure!(s.info().is_none(), "Сначала завершите звонок");
            let b = Backup::import(
                &BASE64.decode(j["data"].as_str().context("Копия")?.as_bytes())?,
                j["pass"].as_str().context("Пароль")?,
            )?;
            ensure!(
                valid_name(&b.name)
                    && (b.avatar.is_empty() || BASE64.decode(b.avatar.as_bytes())?.len() == 12288),
                "Формат профиля"
            );
            let tag = uid();
            let dir = client.root.join(&tag);
            fs::create_dir(&dir)?;
            Keys::create(&dir, &b.seed)?;
            let mut db = Db::load(&dir)?;
            db.configure(Profile {
                name: b.name.clone(),
                avatar: b.avatar.clone(),
                ..Default::default()
            })?;
            fs::write(client.root.join("next"), &tag)?;
            fs::rename(client.root.join("next"), client.root.join("current"))?;
        }
        _ => bail!("Неизвестная команда"),
    }
    REV.fetch_add(1, Relaxed);
    Ok(json!({}))
}
fn result(e: &mut JNIEnv, r: Result<Value>) -> jstring {
    let v=r.unwrap_or_else(|err|{let t=err.to_string();json!({"error":if t.chars().any(|x|('А'..='я').contains(&x)){t}else{"Операция недоступна".into()}})});
    e.new_string(v.to_string())
        .map_or(std::ptr::null_mut(), |x| x.into_raw())
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_peertalk_App_boot(
    mut e: JNIEnv,
    _: JClass,
    app: JObject,
    path: JString,
) -> jstring {
    let r = boot(&mut e, app, path);
    result(&mut e, r)
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_peertalk_App_command(
    mut e: JNIEnv,
    _: JClass,
    input: JString,
) -> jstring {
    let r = (|| -> Result<Value> {
        let data = Zeroizing::new(String::from(e.get_string(&input)?));
        ensure!(data.len() <= 200000, "Размер команды");
        command(&serde_json::from_str(&data)?)
    })();
    result(&mut e, r)
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_peertalk_App_pixels(
    e: JNIEnv,
    _: JClass,
    bytes: JByteArray,
    w: jint,
    h: jint,
    stride: jint,
) {
    if !(1..=1280).contains(&w) || !(1..=720).contains(&h) || !(4 * w..=8192).contains(&stride) {
        return;
    }
    let Ok(mut slot) = FRAME.try_lock() else {
        return;
    };
    if slot.is_some()
        || !CLIENT
            .get()
            .is_some_and(|c| c.core.sound.sharing.load(Relaxed))
    {
        return;
    }
    let Ok(b) = e.convert_byte_array(bytes) else {
        return;
    };
    if b.len() < (stride * (h - 1) + w * 4) as usize {
        return;
    }
    let mut rgb = Vec::with_capacity((w * h * 3) as usize);
    for row in b.chunks(stride as usize).take(h as usize) {
        for px in row.chunks_exact(4).take(w as usize) {
            rgb.extend_from_slice(&px[..3])
        }
    }
    *slot = Some((rgb, w as u32, h as u32));
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_peertalk_App_pcm(e: JNIEnv, _: JClass, pcm: JShortArray) {
    let mut b = [0i16; 960];
    if e.get_short_array_region(pcm, 0, &mut b).is_ok() {
        system_audio().force_push(b.map(|x| f32::from(x) / 32768.));
    }
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_peertalk_App_view(e: JNIEnv, _: JClass) -> jbyteArray {
    let Some(client) = CLIENT.get() else {
        return std::ptr::null_mut();
    };
    let Some((rgb, w, h)) = client.core.sound.latest.lock().unwrap().take() else {
        return std::ptr::null_mut();
    };
    let mut data = Vec::with_capacity(rgb.len() + 8);
    data.extend(w.to_le_bytes());
    data.extend(h.to_le_bytes());
    data.extend(rgb);
    e.byte_array_from_slice(&data)
        .map_or(std::ptr::null_mut(), |b| b.into_raw())
}

// The platform verifier requires its own class loader for worker-thread TLS.
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_peertalk_App_trust<'a>(
    mut e: jni22::EnvUnowned<'a>,
    _: jni22::objects::JClass<'a>,
    ctx: jni22::objects::JObject<'a>,
) {
    e.with_env(|env| rustls_platform_verifier::android::init_with_env(env, ctx))
        .resolve::<jni22::errors::ThrowRuntimeExAndDefault>();
}
