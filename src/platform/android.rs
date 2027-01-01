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
static NOTICES: crate::mobile::Notices = crate::mobile::Notices::new();
static ROOT: OnceLock<PathBuf> = OnceLock::new();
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
        bail!(crate::i18n::t("android_key_unavailable_check_that_the"))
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
        Event::Error(s) => NOTICES.push(s),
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
            .map_err(|_| anyhow::anyhow!(crate::i18n::t("already_initialized")))?;
        let (vm, ctx) = VM.get().unwrap();
        // Both pointers are owned by process-lifetime VM here.
        unsafe {
            ndk_context::initialize_android_context(
                vm.get_java_vm_pointer().cast(),
                ctx.as_obj().as_raw().cast(),
            )
        };
    }
    let _ = ROOT.set(root.clone());
    let db = Db::load(&profiles::active(&root)?)?;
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
                Err(_) => c.state(crate::i18n::t("network_unavailable")),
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
        .map_err(|_| anyhow::anyhow!(crate::i18n::t("already_running")))?;
    Ok(json!({}))
}
fn command(j: &Value) -> Result<Value> {
    let cmd = j["cmd"].as_str().unwrap_or("");
    if matches!(cmd, "profiles" | "create-profile" | "switch-profile") {
        let root = ROOT.get().context(crate::i18n::t("storage_unavailable"))?;
        ensure!(
            CLIENT.get().is_none_or(|c| c.core.sound.info().is_none()),
            crate::i18n::t("end_the_call_first")
        );
        match cmd {
            "profiles" => {
                let list = profiles::choices(root)?
                    .into_iter()
                    .filter(|(tag, _)| {
                        CLIENT
                            .get()
                            .is_none_or(|c| root.join(tag) != c.core.db().dir)
                    })
                    .map(|(tag, title)| json!({"tag":tag,"title":title}))
                    .collect::<Vec<_>>();
                return Ok(json!({"profiles":list}));
            }
            "create-profile" => profiles::create(root, None)?,
            _ => profiles::switch(root, j["tag"].as_str().unwrap_or(""))?,
        }
        return Ok(json!({}));
    }
    let client = CLIENT
        .get()
        .context(crate::i18n::t("profile_not_open_yet"))?;
    let _guard = client.runtime.enter();
    let c = &client.core;
    let s = &c.sound;
    let id = j["id"].as_str().unwrap_or("");
    let text = j["text"].as_str().unwrap_or("").trim();
    let number = |key: &str| j[key].as_u64().unwrap_or(0);
    match j["cmd"].as_str().unwrap_or("") {
        "service" => return Ok(crate::mobile::service(c)),
        "notice" => return Ok(NOTICES.pop()),
        "state" => return crate::mobile::state(c, id, number("rev") as usize, REV.load(Relaxed)),
        "diagnostics" => return Ok(json!({"text":c.diagnostics(id)})),
        "check-link" => c.check(id)?,
        "call" | "answer" | "check-call" | "check-answer" | "end" => {
            return crate::mobile::call(c, cmd, id, j["ticket"].as_str().unwrap_or(""));
        }
        "retry" => c.retry(),
        "preview" => return Ok(json!({"text":c.preview_request(text)?})),
        "contact-id" => {
            let db = c.db();
            return Ok(
                json!({"text":db.copy_id(Some(id))?,"blocked":db.status(id)==Some(Status::Blocked)}),
            );
        }
        "add" => {
            let k = c.request(text, j["preview"].as_str().unwrap_or_default())?;
            let pending = c.db().status(&k) == Some(Status::Pending);
            REV.fetch_add(1, Relaxed);
            return Ok(
                json!({"notice":if pending{crate::i18n::t("request_queued")}else{crate::i18n::t("contact_already_added_checking_connection")}}),
            );
        }
        "invite" => return Ok(json!({"text":c.route_link()?})),
        "invite-status" => {
            let (status, enabled) = c.invite_status();
            return Ok(json!({"status":status,"enabled":enabled}));
        }
        "id-info" => {
            let me = c.db().id();
            let (side, qr) = invite::qr(me)?;
            return Ok(
                json!({"link":invite::link(me),"nearby":if c.mode.lan{invite::nearby_code(me)}else{String::new()},"side":side,"pixels":BASE64.encode(&qr)}),
            );
        }
        "retry-contact" => {
            c.db().remote(id)?;
            c.retry_contact(id)
        }
        "cancel-request" => c.update(id, Status::Cancelled)?,
        "remove" => c.update(id, Status::Removed)?,
        "request-again" => {
            ensure!(
                matches!(
                    c.db().status(id),
                    Some(Status::Cancelled | Status::Declined)
                ),
                crate::i18n::t("contact_already_changed")
            );
            c.update(id, Status::Pending)?
        }
        "accept" => c.update(id, Status::Friend)?,
        "decline" => c.update(id, Status::Declined)?,
        "block" => c.update(id, Status::Blocked)?,
        "unblock" => {
            ensure!(
                c.db().status(id) == Some(Status::Blocked),
                crate::i18n::t("contact_already_changed")
            );
            c.update(id, Status::Pending)?;
        }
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
                crate::i18n::t("check_message_length")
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
                ensure!(valid_name(text), crate::i18n::t("check_name"));
                p.name = text.to_string();
                p.audio.quality = number("quality").min(3) as u8;
                p.audio.echo = number("echo").min(2) as u8;
                p.audio.noise = number("noise").min(2) as u8;
                p.audio.suppress = p.audio.noise != 0;
                p.audio.agc = j["agc"].as_bool().unwrap_or(true);
            }
            db.configure(p)?;
        }
        "mute" => {
            s.muted.store(j["on"].as_bool().unwrap_or(true), Relaxed);
        }
        "capture" => {
            ensure!(
                s.identity()
                    .is_some_and(|(_, stage, t)| stage == 3 && j["ticket"] == t),
                crate::i18n::t("no_call")
            );
            take_frame();
            while system_audio().pop().is_some() {}
            screen::preview(c.clone(), screen::targets().remove(0), 0)?;
            s.loopback
                .store(j["sound"].as_bool().unwrap_or(false), Relaxed);
            s.sharing.store(true, Relaxed);
        }
        "stopCapture" => {
            if !s.identity().is_some_and(|(_, _, t)| j["ticket"] == t) {
                return Ok(json!({}));
            }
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
            let pass = j["pass"].as_str().context(crate::i18n::t("password"))?;
            return Ok(json!({"data":BASE64.encode(&b.export(pass)?)}));
        }
        "restore" => {
            ensure!(s.info().is_none(), crate::i18n::t("end_the_call_first"));
            let b = Backup::import(
                &BASE64.decode(
                    j["data"]
                        .as_str()
                        .context(crate::i18n::t("backup_2"))?
                        .as_bytes(),
                )?,
                j["pass"].as_str().context(crate::i18n::t("password"))?,
            )?;
            ensure!(
                valid_name(&b.name)
                    && (b.avatar.is_empty() || BASE64.decode(b.avatar.as_bytes())?.len() == 12288),
                crate::i18n::t("profile_format")
            );
            profiles::create(&client.root, Some(&b))?;
        }
        _ => bail!(crate::i18n::t("unknown_command")),
    }
    REV.fetch_add(1, Relaxed);
    Ok(json!({}))
}
fn result(e: &mut JNIEnv, r: Result<Value>) -> jstring {
    let v=r.unwrap_or_else(|err|{let t=err.to_string();json!({"error":if crate::i18n::safe_error(&t){t}else{crate::i18n::t("operation_unavailable").into()}})});
    e.new_string(v.to_string())
        .map_or(std::ptr::null_mut(), |x| x.into_raw())
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_peertalk_App_language(
    _: JNIEnv,
    _: JClass,
    ru: jni::sys::jboolean,
) {
    crate::i18n::set(ru != 0);
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_peertalk_App_boot(
    mut e: JNIEnv,
    _: JClass,
    app: JObject,
    path: JString,
    ru: jni::sys::jboolean,
) -> jstring {
    crate::i18n::set(ru != 0);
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
        ensure!(data.len() <= 200000, crate::i18n::t("command_size"));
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
        for px in row.as_chunks::<4>().0.iter().take(w as usize) {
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
