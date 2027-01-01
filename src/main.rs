#![windows_subsystem = "windows"]
include!("core_modules.rs");
mod conversation;
#[cfg(windows)]
mod keys;
#[cfg(target_os = "linux")]
#[path = "platform/linux_keys.rs"]
mod keys;
use slint::Model;
#[cfg(windows)]
mod win;
#[cfg(target_os = "linux")]
#[path = "platform/linux.rs"]
mod win;
use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Local};
use data_encoding::BASE64;
use db::*;
use net::*;
#[cfg(windows)]
use rfd::{FileDialog, MessageDialog};
use slint::{
    ComponentHandle, Image, ModelRc, Rgb8Pixel, SharedPixelBuffer, SharedString, Timer, TimerMode,
    VecModel,
};
use std::{
    cell::{Cell, RefCell},
    env, fs,
    io::Cursor,
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};
use vault::*;
#[cfg(target_os = "linux")]
use win::FileDialog;
slint::include_modules!();
slint::slint! {
 #[edition = "1.19"]
 export component Tray inherits SystemTrayIcon{
  in property <string> label-0;
    in property <string> label-1;
  icon:@image-url("ui/tray.png");
  tooltip:"PeerTalk";
  visible:true;
  callback restore;
  callback exit-app;
  clicked=>{root.restore();}
  Menu{
   MenuItem{title:root.label-0;activated=>{root.restore();}}
   MenuItem{title:root.label-1;activated=>{root.exit-app();}}
  }
 }
}
slint::slint! {
 #[edition = "1.19"]
 export component Toast inherits Window{
  in property <string> text;
  callback clicked;
  no-frame:true;always-on-top:true;
  width:308px;height:74px;background:#eaf3dc;
  Rectangle{border-color:#9bb779;border-width:1px;
   HorizontalLayout{padding:12px;spacing:12px;
    Image{source:@image-url("ui/tray.png");width:40px;height:40px;}
    VerticalLayout{
     Text{text:"PeerTalk";font-size:15px;font-weight:700;color:#507435;vertical-alignment:center;}
     Text{text:root.text;font-size:14px;color:#344329;vertical-alignment:center;}
    }
   }
   TouchArea{clicked=>{root.clicked();}}
  }
 }
}
fn pixels(data: &[u8], w: u32, h: u32) -> Image {
    if data.len() != (w * h * 3) as usize {
        return Image::default();
    }
    Image::from_rgb8(SharedPixelBuffer::<Rgb8Pixel>::clone_from_slice(data, w, h))
}
fn avatar(data: &str) -> Image {
    if data.is_empty() || data.len() > 16_384 {
        return Image::default();
    }
    // History and call meters refresh repeatedly. Keep only a bounded set of decoded faces.
    thread_local! {
        static FACES: RefCell<std::collections::VecDeque<(String, Image)>> = const { RefCell::new(std::collections::VecDeque::new()) };
    }
    FACES.with(|faces| {
        let mut cache = faces.borrow_mut();
        if let Some((_, face)) = cache.iter().find(|(key, _)| key == data) {
            return face.clone();
        }
        let img = pixels(&BASE64.decode(data.as_bytes()).unwrap_or_default(), 64, 64);
        if cache.len() >= 12 {
            cache.pop_front();
        }
        cache.push_back((data.to_owned(), img.clone()));
        img
    })
}
fn picture(bytes: &[u8]) -> Result<image::DynamicImage> {
    let mut r = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(6000);
    limits.max_image_height = Some(6000);
    limits.max_alloc = Some(96 * 1024 * 1024);
    r.limits(limits);
    Ok(r.decode()?)
}
fn preview(db: &Db, e: &Entry) -> Image {
    let ext = e.body.file.to_lowercase();
    if e.body.size <= 3 * 1024 * 1024 && [".png", ".jpg", ".jpeg"].iter().any(|x| ext.ends_with(x))
    {
        let mut data = Vec::new();
        if db.extract(e, &mut data).is_ok()
            && let Ok(img) = picture(&data)
        {
            let img = img.thumbnail(320, 240).into_rgb8();
            return pixels(&img, img.width(), img.height());
        }
    }
    Image::default()
}
fn model<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    Rc::new(VecModel::from(rows)).into()
}
fn friendly(error: &str) -> String {
    if i18n::safe_error(error) {
        error.into()
    } else {
        crate::i18n::t("cannot_perform_this_action_check_file").into()
    }
}
fn accepted_version(s: &str) -> Result<bool> {
    let v = semver::Version::parse(s).context(crate::i18n::t("invalid_package_version"))?;
    let installed = semver::Version::parse(env!("CARGO_PKG_VERSION"))?;
    Ok((!installed.pre.is_empty() || v.pre.is_empty()) && v.cmp_precedence(&installed).is_ge())
}
fn verify_package(path: &Path) -> Result<String> {
    let mut sig = path.as_os_str().to_owned();
    sig.push(".sig");
    ensure!(
        fs::metadata(&sig).is_ok_and(|m| m.len() <= 1024),
        crate::i18n::t("place_the_release_sig_file_next")
    );
    let doc = fs::read_to_string(sig)?;
    let (body, encoded) = doc
        .rsplit_once('\n')
        .context(crate::i18n::t("damaged_signature"))?;
    let data = BASE64
        .decode(encoded.as_bytes())
        .context(crate::i18n::t("damaged_signature"))?;
    let key = parse(include_str!("release.pub").trim())?;
    key.verify(
        format!("{body}\n").as_bytes(),
        &iroh::Signature::from_bytes(
            data.as_slice()
                .try_into()
                .context(crate::i18n::t("invalid_signature"))?,
        ),
    )
    .context(crate::i18n::t("invalid_signature_do_not_run_this"))?;
    let parts: Vec<_> = body.lines().collect();
    ensure!(
        parts.len() == 4
            && parts[0] == "PeerTalk/release/1"
            && path.file_name().and_then(|v| v.to_str()) == Some(parts[2]),
        crate::i18n::t("check_the_file_name_and_version")
    );
    ensure!(
        accepted_version(parts[1])?,
        crate::i18n::t("this_update_is_older_than_the")
    );
    let mut f = fs::File::open(path)?;
    ensure!(
        f.metadata()?.len() < 256 * 1024 * 1024,
        crate::i18n::t("package_too_large")
    );
    let mut hash = blake3::Hasher::new();
    std::io::copy(&mut f, &mut hash)?;
    ensure!(
        hash.finalize().to_hex().as_str() == parts[3],
        crate::i18n::t("file_changed_do_not_run_it")
    );
    Ok(tf!("signature_and_contents_verified_peertalk", parts[1]))
}
fn show_error(u: &Main, text: &str) {
    let msg = friendly(text);
    if u.get_panel().is_empty() {
        note(u, msg)
    } else {
        u.set_problem(msg.into());
    }
}
fn message(s: &str) {
    #[cfg(target_os = "linux")]
    win::message(s);
    #[cfg(windows)]
    MessageDialog::new()
        .set_title("PeerTalk")
        .set_description(s)
        .show();
}
fn copy(text: &str) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        thread_local! {static CLIP:RefCell<Option<arboard::Clipboard>>=const{RefCell::new(None)};}
        CLIP.with(|state| -> Result<()> {
            let mut cb = state.borrow_mut();
            if cb.is_none() {
                *cb = Some(arboard::Clipboard::new()?);
            }
            cb.as_mut().unwrap().set_text(text.to_owned())?;
            Ok(())
        })?;
    }
    #[cfg(windows)]
    arboard::Clipboard::new()
        .and_then(|mut cb| cb.set_text(text.to_owned()))
        .context(crate::i18n::t("clipboard_busy_try_copying_again"))?;
    Ok(())
}
fn note(ui: &Main, text: impl Into<SharedString>) {
    let text = text.into();
    ui.set_note(text.clone());
    let weak = ui.as_weak();
    Timer::single_shot(Duration::from_secs(4), move || {
        if let Some(u) = weak.upgrade()
            && u.get_note() == text
        {
            u.set_note("".into())
        }
    });
}
fn restore(ui: &Main) {
    let _ = ui.show();
    ui.window().set_minimized(false);
    ui.invoke_refresh()
}
fn base() -> Result<PathBuf> {
    let mut args = env::args_os().skip(1);
    if args.any(|a| a == "--profile") {
        let path = args
            .next()
            .filter(|p| !p.is_empty())
            .context(crate::i18n::t("specify_a_profile_folder_after_profile"))?;
        return Ok(PathBuf::from(path));
    }
    #[cfg(target_os = "linux")]
    {
        win::data()
    }
    #[cfg(windows)]
    {
        let exe = env::current_exe()?;
        let dir = exe.parent().context(crate::i18n::t("launch_path"))?;
        if dir.join("installed.ini").exists() {
            Ok(
                PathBuf::from(env::var_os("LOCALAPPDATA").context("LOCALAPPDATA")?)
                    .join("PeerTalkData"),
            )
        } else {
            Ok(dir.join("PeerTalkData"))
        }
    }
}
slint::slint! {
 #[edition = "1.19"]
 import { Button, ScrollView } from "std-widgets.slint";
 export component Recovery inherits Window {
    in property <string> label-0;
    in property <string> label-1;
    in property <string> label-2;
    title:root.label-0;width:440px;height:360px;background:#f7f9ef;
    in property <string> reason;
    in property <[string]> choices;
    callback choose(int);
    VerticalLayout{padding:18px;spacing:10px;
       Text{text:root.reason;wrap:word-wrap;color:#903652;}
       Text{text:root.label-1;wrap:word-wrap;color:#253522;}
       ScrollView{VerticalLayout{for item[i] in root.choices:Button{text:item;clicked=>{root.choose(i);}}}}
       Button{text:root.label-2;clicked=>{root.choose(-1);}}
    }
 }
}
fn recovery(root: &Path, error: anyhow::Error) -> Result<()> {
    let u = Recovery::new()?;
    u.set_label_0(i18n::t("peertalk_profiles").into());
    u.set_label_1(i18n::t("switch_to_a_saved_profile_or").into());
    u.set_label_2(i18n::t("create_separate_profile").into());
    u.set_reason(friendly(&error.to_string()).into());
    let list = profiles::choices(root).unwrap_or_default();
    u.set_choices(model(list.iter().map(|p| p.1.clone().into()).collect()));
    let root = root.to_owned();
    let weak = u.as_weak();
    u.on_choose(move |idx| {
        let result = if idx < 0 {
            profiles::create(&root, None)
        } else if let Some((tag, _)) = list.get(idx as usize) {
            profiles::switch(&root, tag)
        } else {
            return;
        };
        match result {
            Ok(()) => {
                let _ = slint::quit_event_loop();
            }
            Err(e) => {
                if let Some(w) = weak.upgrade() {
                    w.set_reason(friendly(&e.to_string()).into());
                }
            }
        }
    });
    u.run()?;
    Ok(())
}
struct Ui {
    talk: RefCell<Option<Talk>>,
    sources: RefCell<Vec<screen::Target>>,
    preview_token: Cell<usize>,
    last_cards: Cell<Option<Instant>>,
    faces: RefCell<std::collections::HashMap<(String, String), Image>>,
    pending_drop: RefCell<Option<PathBuf>>,
    core: Shared,
    weak: slint::Weak<Main>,
    selected: RefCell<String>,
    quote: RefCell<String>,
    edit: RefCell<String>,
    picked: RefCell<(String, bool)>,
    pages: RefCell<Vec<i64>>,
    first_row: Cell<Option<i64>>,
    last_type: Cell<Option<Instant>>,
    my_pic: RefCell<String>,
    root: PathBuf,
    drafts: RefCell<std::collections::HashMap<String, String>>,
    pending_backup: std::sync::Arc<std::sync::Mutex<Option<archive::Pending>>>,
    clipboard_image: RefCell<Option<Vec<u8>>>,
    confirm_action: RefCell<Option<(String, &'static str)>>,
    last_line: RefCell<String>,
    pending_read: Timer,
    toast: Toast,
    #[cfg(windows)]
    toast_timer: Timer,
    alert_time: Cell<Option<Instant>>,
    photos: RefCell<std::collections::HashMap<String, Image>>,
}
impl Ui {
    fn id(&self) -> String {
        self.selected.borrow().clone()
    }
    fn window(&self) -> Main {
        self.weak.upgrade().unwrap()
    }
    fn report(&self, r: Result<()>) {
        if let Err(e) = r {
            self.core.log("ACTION_FAILED");
            show_error(&self.window(), &e.to_string())
        }
    }
    fn paste_image(&self) -> Result<bool> {
        use image::ImageEncoder;
        let mut clipboard = arboard::Clipboard::new()
            .context(crate::i18n::t("clipboard_busy_try_pasting_again"))?;
        if clipboard.get_text().is_ok_and(|t| !t.is_empty()) {
            return Ok(false);
        }
        let Ok(img) = clipboard.get_image() else {
            return Ok(false);
        };
        ensure!(
            img.width <= 4096 && img.height <= 4096 && img.width > 0 && img.height > 0,
            crate::i18n::t("resize_the_image_to_4096_4096")
        );
        let mut buf = Vec::new();
        image::codecs::png::PngEncoder::new(&mut buf).write_image(
            &img.bytes,
            img.width as u32,
            img.height as u32,
            image::ExtendedColorType::Rgba8,
        )?;
        ensure!(
            buf.len() <= MAX_FILE as usize,
            crate::i18n::t("image_over_32_mb_reduce_the")
        );
        let thumb = picture(&buf)?.thumbnail(384, 224).into_rgb8();
        self.window()
            .set_paste_preview(pixels(&thumb, thumb.width(), thumb.height()));
        *self.clipboard_image.borrow_mut() = Some(buf);
        self.panel("image", crate::i18n::t("clipboard_image"));
        Ok(true)
    }
    fn refresh(&self) -> Result<()> {
        let u = self.window();
        let core = &self.core;
        if u.get_panel() == "add"
            && invite::as_code(u.get_code().as_str()).is_some()
            && u.get_preview_id() == crate::i18n::t("nearby_missing")
        {
            u.invoke_validate_id();
        }
        let focus = self.pages.borrow().is_empty()
            && u.get_pinned()
            && win::active()
            && u.window().is_visible()
            && !u.window().is_minimized()
            && u.get_panel().is_empty()
            && !u.get_searching();
        let selected = self.id();
        u.set_transfer(
            core.transfer(&selected)
                .map(|(_, p)| tf!("sending_p", p))
                .unwrap_or_default()
                .into(),
        );
        if u.get_panel() == "diagnostic" {
            u.set_diagnostic(core.diagnostics(&selected).into());
        }
        u.set_can_call(core.voice_path(&selected));
        u.set_room(selected.starts_with("g-"));
        u.set_detail(core.peer_status(&selected).into());
        let connected = core.connected(&selected);
        let net = core.network.lock().unwrap().clone();
        u.set_running(connected);
        u.set_network(
            if connected {
                core.route(&selected)
            } else if !selected.is_empty() {
                match core.db().status(&selected) {
                    Some(Status::Blocked) => crate::i18n::t("contact_blocked"),
                    Some(Status::Incoming) => crate::i18n::t("incoming_request"),
                    Some(Status::Declined | Status::Rejected | Status::Cancelled) => {
                        crate::i18n::t("no_active_chat")
                    }
                    _ => core.peer_status(&selected),
                }
            } else if net == crate::i18n::t("network_error") {
                crate::i18n::t("network_offline")
            } else if net == crate::i18n::t("starting_network") {
                crate::i18n::t("starting_network")
            } else if core.mode.lan_only {
                crate::i18n::t("local_mode")
            } else if core.mode.direct_only {
                crate::i18n::t("direct_connections_only")
            } else {
                crate::i18n::t("network_running")
            }
            .into(),
        );
        let db = core.db();
        let p = &db.profile;
        if p.presence == 2 {
            u.set_network(crate::i18n::t("offline").into());
        } else if p.presence == 1 && selected.is_empty() {
            u.set_network(crate::i18n::t("do_not_disturb").into());
        }
        u.set_quiet(p.prefs.get(&selected).is_some_and(|v| v.quiet));
        u.set_favorite(p.prefs.get(&selected).is_some_and(|v| v.pinned));
        let me = display(db.id());
        u.set_me(p.name.clone().into());
        u.set_my_id(me.clone().into());
        u.set_mini_id(format!("{}…{}", &me[..8], &me[me.len() - 4..]).into());
        u.set_my_pic(avatar(&p.avatar));
        let mut wait_for_focus = false;
        let mut peers = vec![];
        let filter = u.get_lookup().to_lowercase();
        let mut current = Buddy::default();
        let read = focus
            && (db.status(&selected) == Some(Status::Friend)
                || db.rooms.get(&selected).is_some_and(|r| r.active(&me)))
            && db.read(&selected)? > 0;
        for (id, c) in &db.contacts {
            if c.status == Status::Removed {
                continue;
            }
            let conn = core.online(id);
            let online = core.connected(id);
            let label = if c.sync.alias.is_empty() {
                &c.name
            } else {
                &c.sync.alias
            };
            let unread = db.count(id, false, 0)?;
            let sub = match c.status {
                Status::Incoming => crate::i18n::t("contact_request"),
                Status::Delivered | Status::Pending | Status::Accepting => {
                    core.request_status(id, c.status)
                }
                Status::Cancelled => crate::i18n::t("request_cancelled"),
                Status::Removed => continue,
                Status::Declined => crate::i18n::t("you_declined_the_request"),
                Status::Rejected => crate::i18n::t("request_declined"),
                Status::Blocked => crate::i18n::t("blocked"),
                Status::Friend
                    if conn
                        .as_ref()
                        .and_then(|l| l.typing)
                        .is_some_and(|t| t.elapsed() < Duration::from_secs(4)) =>
                {
                    crate::i18n::t("typing")
                }
                Status::Friend if conn.as_ref().is_some_and(|l| l.dnd) => {
                    crate::i18n::t("do_not_disturb")
                }
                Status::Friend if online => crate::i18n::t("online"),
                Status::Friend => core.peer_status(id),
            };
            let status = match c.status {
                Status::Pending | Status::Delivered => 0,
                Status::Accepting => 6,
                Status::Cancelled => 7,
                Status::Removed => continue,
                Status::Incoming => 1,
                Status::Friend => 2,
                Status::Blocked => 3,
                Status::Declined => 4,
                Status::Rejected => 5,
            };
            let mut b = Buddy {
                id: id.clone().into(),
                who: label.clone().into(),
                initial: short(label, 1).to_uppercase().into(),
                pic: avatar(&c.avatar),
                online,
                sub: sub.into(),
                badge: if status == 1 {
                    "!".into()
                } else if unread > 0 {
                    unread.to_string().into()
                } else {
                    Default::default()
                },
                status,
            };
            if *id == selected {
                wait_for_focus = unread > 0 && status == 2;
                current = b.clone();
                if online && sub == crate::i18n::t("online") {
                    current.sub = format!(
                        "{}{}",
                        core.route(id),
                        if c.verified {
                            crate::i18n::t("key_verified")
                        } else {
                            ""
                        }
                    )
                    .into()
                }
            }
            if !filter.is_empty()
                && !c.name.to_lowercase().contains(&filter)
                && !label.to_lowercase().contains(&filter)
                && !id.to_lowercase().contains(&filter)
            {
                continue;
            }
            if status == 2
                && sub != crate::i18n::t("typing")
                && sub != crate::i18n::t("do_not_disturb")
                && let Some(e) = db.history(id, 1, "")?.first()
            {
                b.sub = short(&e.body.summary(), 36).into()
            }
            if !id.starts_with("g-") {
                b.who = format!("{} · {}", short(b.who.as_str(), 16), brief(id)).into();
            }
            peers.push(b);
        }
        for (id, r) in &db.rooms {
            if r.left.contains(&me) {
                continue;
            }
            let joined = r.active(&me);
            let unread = db.count(id, false, 0)?;
            let online = joined
                && r.members
                    .iter()
                    .any(|k| db.room_access(id, k) && core.voice_path(k));
            let sub = if joined {
                tf!("group_of", r.joined.len(), r.members.len())
            } else {
                tf!("invited_by", db.label(&r.owner))
            };
            let b = Buddy {
                id: id.into(),
                who: r.name.clone().into(),
                sub: sub.into(),
                pic: avatar(&r.avatar),
                initial: short(&r.name, 1).to_uppercase().into(),
                online,
                status: if joined { 8 } else { 9 },
                badge: if !joined {
                    "+".into()
                } else if unread > 0 {
                    unread.to_string().into()
                } else {
                    Default::default()
                },
            };
            if selected == *id {
                wait_for_focus = unread > 0 && joined;
                current = b.clone();
                u.set_can_call(online);
                u.set_owner(r.owner == me && joined);
                u.set_network(
                    if online {
                        crate::i18n::t("group_quic")
                    } else {
                        crate::i18n::t("group_waiting_for_connection")
                    }
                    .into(),
                );
                u.set_running(online);
                u.set_roster(
                    r.members
                        .iter()
                        .map(|k| {
                            format!(
                                "{} · {}",
                                db.label(k),
                                if r.left.contains(k) {
                                    crate::i18n::t("left")
                                } else if *k == me {
                                    crate::i18n::t("you_2")
                                } else if !db.contacts.contains_key(k) {
                                    crate::i18n::t("not_a_contact")
                                } else if !r.active(k) {
                                    crate::i18n::t("invited")
                                } else if core.mesh(k) {
                                    crate::i18n::t("online_2")
                                } else {
                                    crate::i18n::t("offline_2")
                                }
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                        .into(),
                );
            }
            if r.name.to_lowercase().contains(&filter) {
                peers.push(b)
            }
        }
        for b in &mut peers {
            if let Some(pref) = p.prefs.get(b.id.as_str()) {
                if pref.pinned {
                    b.who = format!("★ {}", b.who).into();
                }
                if pref.quiet {
                    b.sub = tf!("quiet", b.sub).into();
                }
            }
        }
        peers.sort_by_key(|b| {
            (
                b.status != 1,
                !p.prefs.get(b.id.as_str()).is_some_and(|v| v.pinned),
                b.status == 3,
                b.badge.is_empty(),
                !b.online,
                b.who.to_lowercase(),
            )
        });
        u.set_people(model(peers));
        u.set_peer(current);
        let mut lines = Vec::new();
        let mut last = String::new();
        let mut day = String::new();
        // Keep only one bounded page of decrypted bodies and Slint elements.
        const PAGE: usize = 50;
        let before = self.pages.borrow().last().copied();
        let mut rows = db.history_before(&selected, before, PAGE + 1, u.get_needle().as_str())?;
        u.set_earlier(rows.len() > PAGE);
        u.set_newer(before.is_some());
        if rows.len() > PAGE {
            rows.remove(0);
        }
        self.first_row.set(rows.first().map(|e| e.rowid));
        for e in rows {
            let b = &e.body;
            last = b.uid.clone();
            let stamp = DateTime::from_timestamp(e.stamp, 0)
                .unwrap_or_default()
                .with_timezone(&Local);
            let date = if stamp.date_naive() == Local::now().date_naive() {
                crate::i18n::t("today").to_string()
            } else {
                stamp
                    .format(if i18n::ru() { "%d.%m.%Y" } else { "%Y-%m-%d" })
                    .to_string()
            };
            let label = if day != date {
                day = date.clone();
                date
            } else {
                String::new()
            };
            let mut info = stamp.format("%H:%M").to_string();
            if !b.room.is_empty() && !e.own {
                info = format!("{} · {}", db.label(&b.author), info);
            }
            if b.rev > 0 && !b.deleted {
                info.push_str(crate::i18n::t("edited"))
            }
            if e.own {
                info.push_str(match e.state {
                    0 => crate::i18n::t("queued"),
                    1 => crate::i18n::t("delivered"),
                    2 => crate::i18n::t("read"),
                    _ => crate::i18n::t("incomplete_delivery"),
                })
            }
            let photo = if !e.token.is_empty() {
                let mut cache = self.photos.borrow_mut();
                if cache.len() > 50 {
                    cache.clear()
                }
                cache
                    .entry(e.token.clone())
                    .or_insert_with(|| preview(&db, &e))
                    .clone()
            } else {
                Image::default()
            };
            let mut body = b.summary();
            if !b.file.is_empty() && !b.voice {
                let size = tf!("1_kb", b.size as f64 / 1024.0);
                if i18n::ru() {
                    body.push_str(&size.replace('.', ","));
                } else {
                    body.push_str(&size);
                }
            }
            lines.push(Line {
                uid: b.uid.clone().into(),
                mine: e.own,
                body: body.into(),
                info: info.into(),
                file: !b.file.is_empty(),
                voice: b.voice,
                quote: b.quote.clone().into(),
                gone: b.deleted,
                day: label.into(),
                photo,
            });
        }
        u.set_lines(model(lines));
        if *self.last_line.borrow() != last {
            *self.last_line.borrow_mut() = last;
            let weak = u.as_weak();
            Timer::single_shot(Duration::from_millis(45), move || {
                if let Some(u) = weak.upgrade().filter(|v| v.get_pinned()) {
                    u.set_bottom(u.get_bottom().wrapping_add(1))
                }
            });
        }
        if let Some((id, stage, video)) = core.sound.info() {
            let mut name = short(&db.label(&id), 18);
            if !id.starts_with("g-") && (crate::i18n::placeholder(&name) || name.is_empty()) {
                name = tf!("contact", brief(&id));
            }
            let what = match (stage, video) {
                (1, _) => crate::i18n::t("calling_2"),
                (2, true) => crate::i18n::t("incoming_video_call"),
                (2, _) => crate::i18n::t("incoming_call_2"),
                (_, true) => crate::i18n::t("video_call_2"),
                _ => crate::i18n::t("call_2"),
            };
            u.set_calling(format!("{name} · {what}").into());
            u.set_stage(stage as i32);
            u.set_video(video)
        } else {
            u.set_stage(0);
            u.set_remote_frame(Image::default())
        }
        u.set_recording(core.sound.recording());
        drop(db);
        if read {
            core.wake(&selected)
        }
        if wait_for_focus && !self.pending_read.running() {
            let w = u.as_weak();
            self.pending_read
                .start(TimerMode::Repeated, Duration::from_millis(900), move || {
                    if win::active()
                        && let Some(ui) = w.upgrade()
                        && ui.get_panel().is_empty()
                        && ui.get_pinned()
                        && !ui.get_searching()
                        && !ui.window().is_minimized()
                        && ui.window().is_visible()
                    {
                        ui.invoke_refresh()
                    }
                });
        } else if !wait_for_focus {
            self.pending_read.stop()
        }
        Ok(())
    }
    fn alert(&self, text: SharedString) {
        if self
            .alert_time
            .get()
            .is_some_and(|t| t.elapsed() < Duration::from_millis(1200))
        {
            return;
        }
        self.alert_time.set(Some(Instant::now()));
        let p = self.core.db().profile.clone();
        if p.presence != 0 {
            return;
        }
        if p.sound {
            if self.core.sound.info().is_some_and(|v| v.1 == 3) {
                self.core
                    .sound
                    .chime
                    .store(6, std::sync::atomic::Ordering::Relaxed);
            } else {
                sound::tone(
                    p.audio.clone(),
                    text.as_str() == crate::i18n::t("incoming_call_2"),
                );
            }
        }
        if p.notifications && !win::active() {
            #[cfg(target_os = "linux")]
            win::notify(&text);
            #[cfg(windows)]
            {
                self.toast.set_text(text);
                let w = self.toast.window();
                unsafe {
                    use windows_sys::Win32::UI::WindowsAndMessaging::*;
                    let scale = w.scale_factor();
                    w.set_position(slint::PhysicalPosition::new(
                        GetSystemMetrics(SM_CXSCREEN) - (328. * scale) as i32,
                        GetSystemMetrics(SM_CYSCREEN) - (161. * scale) as i32,
                    ));
                }
                let _ = self.toast.show();
                let weak = self.toast.as_weak();
                self.toast_timer
                    .start(TimerMode::SingleShot, Duration::from_secs(4), move || {
                        if let Some(t) = weak.upgrade() {
                            let _ = t.hide();
                        }
                    });
            }
        }
    }
    fn reset(&self) {
        self.quote.borrow_mut().clear();
        self.edit.borrow_mut().clear();
        let u = self.window();
        u.set_compose_mode("".into());
        u.set_draft("".into());
        u.set_tall(false);
    }
    fn select(&self, id: String) -> Result<()> {
        if self.id() != id {
            self.window().set_note("".into());
            ensure!(
                !self.core.sound.recording(),
                crate::i18n::t("finish_recording_before_switching_chats")
            );
            let u = self.window();
            if self.edit.borrow().is_empty() && !self.id().is_empty() && !u.get_draft().is_empty() {
                self.drafts
                    .borrow_mut()
                    .insert(self.id(), u.get_draft().to_string());
            }
            self.reset();
            if let Some(draft) = self.drafts.borrow_mut().remove(&id) {
                u.set_tall(draft.contains('\n') || draft.len() > 60);
                u.set_draft(draft.into());
            }
            self.pages.borrow_mut().clear();
            u.set_pinned(true);
            u.set_input_focus(u.get_input_focus() + 1);
            u.set_searching(false);
            u.set_needle("".into());
            self.photos.borrow_mut().clear();
            self.last_line.borrow_mut().clear();
            *self.selected.borrow_mut() = id;
        }
        self.refresh()
    }
    fn ask(&self, action: &'static str, title: &str, description: &str) {
        *self.confirm_action.borrow_mut() = Some((self.id(), action));
        let u = self.window();
        u.set_confirm_label(title.into());
        u.set_confirm_text(description.into());
        self.panel("confirm", crate::i18n::t("confirm"));
    }
    fn composer_focus(&self) {
        let weak = self.weak.clone();
        Timer::single_shot(Duration::from_millis(15), move || {
            if let Some(u) = weak
                .upgrade()
                .filter(|u| u.get_panel().is_empty() && !u.get_searching())
            {
                u.set_input_focus(u.get_input_focus() + 1)
            }
        });
    }
    fn panel(&self, key: &str, title: &str) {
        let u = self.window();
        u.set_panel_title(title.into());
        u.set_panel(key.into());
    }
    fn item(&self, uid: &str, mine: bool, what: &str) -> Result<()> {
        let id = self.id();
        let c = &self.core;
        let u = self.window();
        let e = c
            .db()
            .get(&id, uid, mine)?
            .context(crate::i18n::t("message_no_longer_available"))?;
        let b = &e.body;
        u.set_panel("".into());
        match what {
            "actions" => {
                *self.picked.borrow_mut() = (uid.into(), mine);
                u.set_action_cancel(mine && !b.file.is_empty() && e.state == 0 && !b.deleted);
                u.set_action_retry(mine && e.state == 0 && !b.deleted);
                u.set_action_edit(mine && !b.deleted && b.file.is_empty());
                u.set_action_delete(mine && !b.deleted);
                self.panel("actions", crate::i18n::t("message_3"));
            }
            "copy" => {
                copy(&b.summary())?;
                note(&u, crate::i18n::t("text_copied"));
            }
            "cancel-file" if mine => {
                c.cancel(&id, uid)?;
                note(
                    &u,
                    crate::i18n::t("sending_stopped_the_recipient_may_already"),
                );
            }
            "retry" if mine && e.state == 0 => {
                c.wake(&id);
                note(&u, crate::i18n::t("will_retry_when_connected"));
            }
            "reply" => {
                self.composer_focus();
                self.reset();
                let quote = short(&b.summary(), 120);
                u.set_compose_mode(tf!("reply_quote", quote).into());
                *self.quote.borrow_mut() = quote;
            }
            "edit" if mine && b.file.is_empty() && !b.deleted => {
                self.reset();
                *self.edit.borrow_mut() = uid.into();
                self.composer_focus();
                u.set_tall(b.text.contains('\n') || b.text.len() > 60);
                u.set_draft(b.text.clone().into());
                u.set_compose_mode(crate::i18n::t("editing_message").into());
            }
            "delete" if mine && !b.deleted => {
                *self.picked.borrow_mut() = (uid.to_owned(), mine);
                self.ask(
                    "delete",
                    crate::i18n::t("delete_for_both"),
                    crate::i18n::t("delete_for_both_at_next_delivery"),
                );
            }
            "confirmed-delete" if mine && !b.deleted => {
                let body = Body {
                    uid: b.uid.clone(),
                    rev: b.rev + 1,
                    deleted: true,
                    ..Default::default()
                };
                c.db().record(&id, &body, true, "")?;
                c.wake(&id);
                self.reset();
                self.refresh()?
            }
            "open" if b.voice => {
                ensure!(
                    b.size < 4 * 1024 * 1024,
                    crate::i18n::t("recording_too_long")
                );
                let mut data = vec![];
                c.db().extract(&e, &mut data)?;
                c.sound.play(c.clone(), data);
            }
            "open" if !b.file.is_empty() => {
                let name = if [
                    "png", "jpg", "jpeg", "txt", "pdf", "wav", "mp3", "mp4", "zip",
                ]
                .contains(
                    &b.file
                        .rsplit('.')
                        .next()
                        .unwrap_or("")
                        .to_lowercase()
                        .as_str(),
                ) {
                    b.file.clone()
                } else {
                    note(
                        &u,
                        crate::i18n::t("potentially_unsafe_attachment_check_it_before"),
                    );
                    format!("{}.download", b.file)
                };
                if let Some(path) = FileDialog::new().set_file_name(name).save_file() {
                    let mut f = fs::File::create_new(&path)
                        .context(crate::i18n::t("choose_a_new_file_name_for"))?;
                    let result = c.db().extract(&e, &mut f).and_then(|_| Ok(f.sync_all()?));
                    drop(f);
                    if let Err(err) = result {
                        let _ = fs::remove_file(path);
                        return Err(err);
                    }
                    note(&u, crate::i18n::t("file_saved"));
                }
            }
            _ => bail!(crate::i18n::t("action_unavailable")),
        }
        Ok(())
    }

    fn attach(
        &self,
        id: String,
        name: String,
        size: u64,
        file: impl std::io::Read + Send + 'static,
    ) {
        let cc = self.core.clone();
        self.pages.borrow_mut().clear();
        self.window().set_pinned(true);
        note(&self.window(), crate::i18n::t("preparing_attachment"));
        let w = self.weak.clone();
        tokio::task::spawn_blocking(move || {
            let res = (|| -> Result<()> {
                let mut pending = cc.db().prepare_file(name, false, size)?;
                pending.write(file)?;
                pending.commit(&cc.db(), &id)
            })();
            let _ = w.upgrade_in_event_loop(|u| {
                if u.get_note() == crate::i18n::t("preparing_attachment") {
                    u.set_note("".into())
                }
            });
            if let Err(e) = res {
                cc.notice(e.to_string())
            } else {
                cc.changed();
                cc.wake(&id);
            }
        });
    }
    fn act(&self, key: &str) -> Result<()> {
        let u = self.window();
        let c = &self.core;
        let id = self.id();
        let close = || {
            u.set_panel("".into());
            u.set_pass("".into());
            u.set_code("".into());
        };
        if !u.get_busy().is_empty() {
            return Ok(());
        }
        match key {
            "voice" => self.voice(),
            "save-voice" | "test-mic" | "test-out" | "shortcuts" | "save-keys" => {
                self.save_audio(key)?
            }
            "talk" => {
                if let Some(t) = self.talk.borrow().as_ref() {
                    t.show()?;
                    t.window().set_minimized(false);
                }
            }
            "new-room" | "conference" | "room-invite" | "call-invite" => self.choices(key),
            s if s.starts_with("pick/") => {
                let mut list = u.get_choices().iter().collect::<Vec<_>>();
                if let Some(b) = list.iter_mut().find(|x| x.id.as_str() == &s[5..]) {
                    b.badge = if b.badge.is_empty() {
                        "✓".into()
                    } else {
                        Default::default()
                    };
                }
                u.set_choices(model(list));
            }
            "group-apply" => self.group_apply()?,
            "key" if id.starts_with("g-") => self.panel("room", crate::i18n::t("group_members")),
            "join" => {
                c.db().room_action(&id, "join", "")?;
                c.wake(&id);
                close();
                self.refresh()?;
            }
            "leave" => self.ask(
                "leave",
                crate::i18n::t("leave_group"),
                crate::i18n::t("you_will_stop_receiving_messages_you"),
            ),
            "pin" | "quiet" => {
                let mut db = c.db();
                let mut p = db.profile.clone();
                let f = p.prefs.entry(id).or_default();
                if key == "pin" {
                    f.pinned = !f.pinned
                } else {
                    f.quiet = !f.quiet
                }
                db.configure(p)?;
                drop(db);
                self.refresh()?;
            }
            "dismiss" => {
                c.sound
                    .test
                    .store(false, std::sync::atomic::Ordering::Relaxed);
                self.pending_drop.borrow_mut().take();
                self.pending_backup.lock().unwrap().take();
                self.clipboard_image.borrow_mut().take();
                self.confirm_action.borrow_mut().take();
                self.composer_focus();
            }
            "confirm" if u.get_panel() == "confirm" => {
                let (target, action) = self
                    .confirm_action
                    .borrow_mut()
                    .take()
                    .context(crate::i18n::t("try_again_2"))?;
                ensure!(
                    target == id,
                    crate::i18n::t("select_the_original_chat_and_try")
                );
                close();
                match action {
                    "new-profile" => {
                        ensure!(
                            c.sound.info().is_none() && !c.sound.recording(),
                            crate::i18n::t("end_the_call_or_recording_first")
                        );
                        profiles::create(&self.root, None)?;
                        slint::quit_event_loop()?;
                    }
                    "leave" => {
                        c.db().room_action(&id, "leave", "")?;
                        c.wake(&id);
                        if c.sound.info().is_some_and(|v| v.0 == id) {
                            c.sound.end(c)
                        }
                        self.select(String::new())?;
                    }
                    "drop" => {
                        let path = self
                            .pending_drop
                            .borrow_mut()
                            .take()
                            .context(crate::i18n::t("no_file"))?;
                        let file = fs::File::open(&path)?;
                        let size = file.metadata()?.len();
                        ensure!(size <= MAX_FILE, crate::i18n::t("maximum_32_mib"));
                        self.attach(
                            id,
                            path.file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .into(),
                            size,
                            file,
                        );
                    }
                    "delete" => {
                        let (uid, mine) = self.picked.borrow().clone();
                        self.item(&uid, mine, "confirmed-delete")?;
                    }
                    "block" => c.update(&id, Status::Blocked)?,
                    "unblock" => {
                        ensure!(
                            c.db().status(&id) == Some(Status::Blocked),
                            crate::i18n::t("contact_already_changed")
                        );
                        c.update(&id, Status::Pending)?;
                    }
                    "remove" => {
                        ensure!(
                            !c.sound.recording(),
                            crate::i18n::t("finish_recording_before_deleting")
                        );
                        c.update(&id, Status::Removed)?;
                        self.select(String::new())?;
                    }
                    "clear" => {
                        c.db().clear(&id)?;
                        self.photos.borrow_mut().clear();
                        self.drafts.borrow_mut().remove(&id);
                        self.reset();
                        self.refresh()?;
                    }
                    _ => bail!(crate::i18n::t("action_unavailable_2")),
                }
            }
            "invite" => {
                c.share_invitation(copy)?;
                u.set_invite_status(c.invite_status().0.into());
                note(&u, crate::i18n::t("invitation_copied_valid_for_one_hour"));
            }
            "check" => {
                c.check(&id)?;
                u.set_diagnostic(c.diagnostics(&id).into());
            }
            "cancel-request" => c.update(&id, Status::Cancelled)?,
            "remove" => self.ask(
                "remove",
                crate::i18n::t("remove_contact"),
                crate::i18n::t("remove_contact_your_history_stays_on"),
            ),
            "verify-package" => {
                if let Some(path) = FileDialog::new()
                    .add_filter("PeerTalk", &["exe", "zip", "AppImage", "deb", "apk"])
                    .pick_file()
                {
                    let weak = u.as_weak();
                    u.set_busy(crate::i18n::t("checking_signature").into());
                    u.set_problem("".into());
                    tokio::task::spawn_blocking(move || {
                        let result = verify_package(&path);
                        let _ = weak.upgrade_in_event_loop(move |u| {
                            u.set_busy("".into());
                            match result {
                                Ok(s) => note(&u, s),
                                Err(e) => show_error(&u, &e.to_string()),
                            }
                        });
                    });
                }
            }
            "diagnostic" => {
                u.set_diagnostic(c.diagnostics(&id).into());
                self.panel("diagnostic", crate::i18n::t("network_status"));
            }
            "copy-link" | "copy-nearby" => {
                let me = c.db().id();
                let value = if key == "copy-link" {
                    invite::link(me)
                } else {
                    invite::nearby_code(me)
                };
                copy(&value)?;
                note(&u, crate::i18n::t("text_copied"));
            }
            "retry-contact" => {
                c.retry_contact(&id);
                note(&u, crate::i18n::t("checking_connection"));
            }
            "copy-diag" => {
                copy(&u.get_diagnostic())?;
                note(&u, crate::i18n::t("diagnostics_copied"));
            }
            "retry" => {
                c.retry();
                note(&u, crate::i18n::t("checking_connection"));
            }
            "decline" if c.db().status(&id) == Some(Status::Incoming) => {
                c.update(&id, Status::Declined)?;
            }
            "request-again"
                if matches!(
                    c.db().status(&id),
                    Some(Status::Declined | Status::Cancelled)
                ) =>
            {
                c.update(&id, Status::Pending)?;
            }
            "read" => {
                self.pages.borrow_mut().clear();
                u.set_pinned(true);
                self.refresh()?;
            }
            "cancel-file" => {
                let (uid, _) = c
                    .transfer(&id)
                    .context(crate::i18n::t("transfer_complete"))?;
                c.cancel(&id, &uid)?;
                note(&u, crate::i18n::t("sending_stopped"));
            }
            "send-image" => {
                let data = self
                    .clipboard_image
                    .borrow_mut()
                    .take()
                    .context(crate::i18n::t("paste_the_image_again"))?;
                self.attach(
                    id,
                    tf!("screenshot_png", Local::now().format("%Y%m%d-%H%M%S")),
                    data.len() as u64,
                    Cursor::new(data),
                );
                close();
            }
            "language" => {
                fs::create_dir_all(&self.root)?;
                fs::write(
                    self.root.join("language"),
                    if i18n::ru() { "en" } else { "ru" },
                )
                .context(i18n::t("save_language_failed"))?;
                note(&u, i18n::t("save_language"));
            }
            "quit" => {
                c.sound.end(c);
                slint::quit_event_loop()?;
            }
            "hide" => {
                c.sound
                    .test
                    .store(false, std::sync::atomic::Ordering::Relaxed);
                u.hide()?
            }
            "add" => {
                u.set_code("".into());
                self.panel("add", crate::i18n::t("add_a_friend"))
            }
            "request" if u.get_panel() == "add" => {
                ensure!(
                    !c.sound.recording(),
                    crate::i18n::t("finish_recording_before_adding_a_contact")
                );
                let who = c.request(u.get_code().as_str(), u.get_preview_id().as_str())?;
                close();
                u.set_lookup("".into());
                let pending = c.db().status(&who) == Some(Status::Pending);
                self.select(who)?;
                note(
                    &u,
                    if pending {
                        crate::i18n::t("request_queued")
                    } else {
                        crate::i18n::t("contact_already_added_checking_connection")
                    },
                );
            }
            "accept" if c.db().status(&id) == Some(Status::Incoming) => {
                c.update(&id, Status::Friend)?;
                u.set_note("".into());
            }
            "copy" | "copy-peer" => {
                let value = c
                    .db()
                    .copy_id((key == "copy-peer").then_some(id.as_str()))?;
                copy(&value)?;
                note(&u, crate::i18n::t("id_copied_to_clipboard"));
            }
            "profiles" => {
                let active = c.db().dir.clone();
                let items = profiles::choices(&self.root)?
                    .into_iter()
                    .filter(|(tag, _)| self.root.join(tag) != active)
                    .map(|(tag, label)| Buddy {
                        id: tag.into(),
                        who: label.into(),
                        ..Default::default()
                    })
                    .collect();
                u.set_profiles(model(items));
                self.panel("profiles", crate::i18n::t("profiles_on_this_device"));
            }
            "new-profile" if u.get_panel() == "profiles" => self.ask(
                "new-profile",
                crate::i18n::t("create_separate_profile"),
                crate::i18n::t("this_creates_a_new_id_and"),
            ),
            k if k.starts_with("switch/") && u.get_panel() == "profiles" => {
                ensure!(
                    c.sound.info().is_none() && !c.sound.recording(),
                    crate::i18n::t("end_the_call_or_recording_first")
                );
                profiles::switch(&self.root, &k[7..])?;
                slint::quit_event_loop()?;
            }
            "profile" => {
                let p = c.db().profile.clone();
                u.set_presence(p.presence.into());
                u.set_nick(p.name.into());
                u.set_temporary(avatar(&p.avatar));
                *self.my_pic.borrow_mut() = p.avatar;
                self.panel("profile", crate::i18n::t("my_profile"))
            }
            "picture" => {
                if let Some(path) = FileDialog::new()
                    .add_filter(crate::i18n::t("images"), &["jpg", "png", "jpeg"])
                    .pick_file()
                {
                    ensure!(
                        path.metadata()?.len() < 12 * 1024 * 1024,
                        crate::i18n::t("photo_must_be_12_mb_or")
                    );
                    let pic = picture(&fs::read(path)?)
                        .context(crate::i18n::t("cannot_read_photo_choose_a_png"))?
                        .resize_to_fill(64, 64, image::imageops::FilterType::Triangle)
                        .into_rgb8();
                    u.set_temporary(pixels(&pic, 64, 64));
                    *self.my_pic.borrow_mut() = BASE64.encode(&pic);
                }
            }
            "resetpic" => {
                self.my_pic.borrow_mut().clear();
                u.set_temporary(Image::default());
            }
            "save" => {
                let mut p = c.db().profile.clone();
                p.presence = u.get_presence().clamp(0, 2) as u8;
                p.name = u.get_nick().trim().to_string();
                p.avatar = self.my_pic.borrow().clone();
                c.db().configure(p)?;
                close();
                if u.get_presence() == 2 {
                    c.sound.end(c);
                }
                if u.get_presence() != 2 {
                    c.retry();
                }
                c.presence.notify_one();
                let ids: Vec<String> = c.links.lock().unwrap().keys().cloned().collect();
                for id in ids {
                    c.drop_peer(&id);
                    c.wake(&id)
                }
                self.refresh()?;
            }
            "id" => {
                let (state, enabled) = c.invite_status();
                u.set_invite_status(state.into());
                u.set_can_invite(enabled);
                u.set_fingerprint(fingerprint(c.db().id()).into());
                self.panel("id", crate::i18n::t("my_id"))
            }
            "key" => {
                u.set_fingerprint(fingerprint(parse(&id)?).into());
                if let Some(x) = c.db().contacts.get(&id) {
                    u.set_alias(x.sync.alias.clone().into());
                    u.set_remote_name(x.name.clone().into());
                }
                u.set_verified(c.db().contacts.get(&id).is_some_and(|p| p.verified));
                self.panel("key", crate::i18n::t("contact_details"))
            }
            "verify" => {
                let mut db = c.db();
                let mut contact = db
                    .contacts
                    .get(&id)
                    .context(crate::i18n::t("no_contact"))?
                    .clone();
                let alias = u.get_alias().trim().to_owned();
                ensure!(
                    alias.is_empty() || valid_name(&alias),
                    crate::i18n::t("local_name_must_be_40_characters")
                );
                contact.sync.alias = alias;
                contact.verified = u.get_verified();
                db.set(&id, contact)?;
                drop(db);
                close();
                self.refresh()?
            }
            "block" => {
                let s = c.db().status(&id);
                if s == Some(Status::Blocked) {
                    self.ask(
                        "unblock",
                        crate::i18n::t("unblock"),
                        crate::i18n::t("unblock_send_request"),
                    );
                } else {
                    self.ask(
                        "block",
                        crate::i18n::t("block"),
                        crate::i18n::t("block_this_person_and_disconnect"),
                    );
                }
            }
            "clear" => self.ask(
                "clear",
                crate::i18n::t("clear_chat"),
                crate::i18n::t("clear_this_chat_on_your_computer"),
            ),
            "backup" => {
                u.set_pass("".into());
                self.panel("backup", crate::i18n::t("profile_backup"))
            }
            "export" | "export-full" => {
                let full = (key == "export-full").then(|| {
                    let db = c.db();
                    (db.dir.clone(), db.keys.key.clone())
                });
                let b = {
                    let db = c.db();
                    Backup {
                        seed: db.keys.secret.to_bytes(),
                        name: db.profile.name.clone(),
                        avatar: db.profile.avatar.clone(),
                    }
                };
                let pass = zeroize::Zeroizing::new(u.get_pass().to_string());
                ensure!(
                    pass.chars().count() >= 12,
                    crate::i18n::t("use_at_least_12_characters_for")
                );
                if let Some(path) = FileDialog::new()
                    .set_file_name("PeerTalk.ptbackup")
                    .save_file()
                {
                    let weak = u.as_weak();
                    u.set_busy(crate::i18n::t("encrypting_backup").into());
                    tokio::task::spawn_blocking(move || {
                        let result = (|| -> Result<()> {
                            use std::io::Write;
                            if let Some((dir, key)) = full {
                                return archive::save(&path, &pass, &dir, &b.seed, &key);
                            }
                            let encrypted = b.export(&pass)?;
                            let mut out = fs::File::create_new(&path)
                                .context(crate::i18n::t("choose_a_new_file_name"))?;
                            if out
                                .write_all(&encrypted)
                                .and_then(|_| out.sync_all())
                                .is_err()
                            {
                                drop(out);
                                let _ = fs::remove_file(path);
                                bail!(crate::i18n::t("cannot_write_backup_check_free_space"));
                            }
                            Ok(())
                        })();
                        let _ = weak.upgrade_in_event_loop(move |u| {
                            u.set_busy("".into());
                            match result {
                                Ok(()) => {
                                    u.set_pass("".into());
                                    u.set_panel("".into());
                                    note(&u, crate::i18n::t("encrypted_backup_saved"));
                                }
                                Err(e) => show_error(&u, &e.to_string()),
                            }
                        });
                    });
                }
            }
            "import" => {
                let pass = zeroize::Zeroizing::new(u.get_pass().to_string());
                ensure!(
                    pass.chars().count() >= 12,
                    crate::i18n::t("enter_the_backup_password_at_least")
                );
                if let Some(path) = FileDialog::new()
                    .add_filter("PeerTalk", &["ptbackup"])
                    .pick_file()
                {
                    let pending = self.pending_backup.clone();
                    let root = self.root.clone();
                    let weak = u.as_weak();
                    u.set_busy(crate::i18n::t("verifying_backup").into());
                    tokio::task::spawn_blocking(move || {
                        let decoded = archive::prepare(&root, &path, &pass);
                        let _ = weak.upgrade_in_event_loop(move |u| {
                            u.set_busy("".into());
                            match decoded {
                                Ok(b) => {
                                    *pending.lock().unwrap() = Some(b);
                                    u.set_pass("".into());
                                    u.set_panel_title(crate::i18n::t("restore_profile").into());
                                    u.set_panel("restore-backup".into());
                                }
                                Err(e) => show_error(&u, &e.to_string()),
                            }
                        });
                    });
                }
            }
            "restore-backup" if u.get_panel() == "restore-backup" => {
                let mut pending = self.pending_backup.lock().unwrap();
                let b = pending
                    .as_mut()
                    .context(crate::i18n::t("reopen_the_backup"))?;
                ensure!(
                    c.sound.info().is_none() && !c.sound.recording(),
                    crate::i18n::t("end_the_call_or_recording_first")
                );
                b.commit(&self.root)?;
                pending.take();
                slint::quit_event_loop()?;
            }
            "about" => self.panel("about", crate::i18n::t("about")),
            "settings" => {
                let p = c.db().profile.clone();
                u.set_keep(p.history);
                u.set_beep(p.sound);
                u.set_popups(p.notifications);
                u.set_tray(p.tray);
                u.set_autorun(win::startup());
                u.set_direct(p.direct_only);
                u.set_dht(p.dht);
                u.set_public_lookup(p.public_lookup);
                u.set_publish_direct(p.publish_direct);
                u.set_local(p.lan_only);
                u.set_lan(p.lan);
                u.set_relay(p.relay.into());
                u.set_discovery(p.discovery.into());
                self.panel("settings", crate::i18n::t("settings"))
            }
            "apply" => {
                let mut p = c.db().profile.clone();
                p.history = u.get_keep();
                p.sound = u.get_beep();
                p.notifications = u.get_popups();
                p.tray = u.get_tray();
                p.direct_only = u.get_direct();
                p.dht = u.get_dht();
                p.lan_only = u.get_local();
                p.lan = u.get_lan();
                p.relay = u.get_relay().trim().into();
                p.discovery = u.get_discovery().trim().into();
                p.public_lookup = !p.discovery.is_empty() && u.get_public_lookup();
                p.publish_direct = p.dht && p.direct_only && !p.lan_only && u.get_publish_direct();
                ensure!(
                    !p.lan_only || p.lan,
                    crate::i18n::t("enable_local_network_discovery")
                );
                for s in [&p.relay, &p.discovery] {
                    ensure!(
                        s.is_empty()
                            || (s.starts_with("https://")
                                && !s.contains(['@', '\\'])
                                && !s.chars().any(char::is_whitespace)
                                && s.parse::<iroh::RelayUrl>().is_ok()),
                        crate::i18n::t("enter_a_full_https_address_without")
                    );
                }
                let restart = {
                    let db = c.db();
                    let old = &db.profile;
                    old.direct_only != p.direct_only
                        || old.dht != p.dht
                        || old.public_lookup != p.public_lookup
                        || old.publish_direct != p.publish_direct
                        || old.history != p.history
                        || old.lan != p.lan
                        || old.lan_only != p.lan_only
                        || old.relay != p.relay
                        || old.discovery != p.discovery
                };
                win::set_startup(u.get_autorun())?;
                c.db().configure(p)?;
                close();
                note(
                    &u,
                    if restart {
                        crate::i18n::t("settings_saved_restart_peertalk_to_apply")
                    } else {
                        crate::i18n::t("settings_saved")
                    },
                )
            }
            "cancel" => self.reset(),
            "more" | "newer" => {
                if key == "more" {
                    if let Some(n) = self.first_row.get() {
                        self.pages.borrow_mut().push(n);
                    }
                } else {
                    self.pages.borrow_mut().pop();
                }
                u.set_pinned(false);
                self.refresh()?;
                let weak = u.as_weak();
                Timer::single_shot(Duration::from_millis(45), move || {
                    if let Some(u) = weak.upgrade() {
                        u.set_bottom(u.get_bottom().wrapping_add(1));
                    }
                });
            }
            "file" => {
                if let Some(path) = FileDialog::new().pick_file() {
                    let name = path
                        .file_name()
                        .context(crate::i18n::t("missing_file_name"))?
                        .to_string_lossy()
                        .to_string();
                    let file = fs::File::open(&path)?;
                    let size = file.metadata()?.len();
                    ensure!(
                        size <= MAX_FILE,
                        crate::i18n::t("maximum_attachment_size_is_32_mb")
                    );
                    self.attach(id, name, size, file);
                }
            }
            "record" => {
                c.sound.record(c.clone(), id)?;
                self.refresh()?;
            }
            "discard" => c.sound.stop(false),
            "call" | "video" => {
                c.sound.dial(c, &id, key == "video")?;
            }
            "answer" => c.sound.answer(c),
            "end" => c.sound.end(c),
            "send" if c.sound.recording() => c.sound.stop(true),
            "send" => {
                let text = u.get_draft().trim().to_owned();
                if text.is_empty() {
                    return Ok(());
                }
                ensure!(
                    text.len() <= MAX_TEXT,
                    crate::i18n::t("message_exceeds_8192_bytes")
                );
                let edit = self.edit.borrow().clone();
                let mut b = if edit.is_empty() {
                    Body {
                        quote: self.quote.borrow().clone(),
                        ..Body::new(String::new())
                    }
                } else {
                    let mut b = c
                        .db()
                        .get(&id, &edit, true)?
                        .context(crate::i18n::t("message_not_found"))?
                        .body;
                    ensure!(!b.deleted, crate::i18n::t("already_deleted"));
                    b.rev += 1;
                    b
                };
                b.text = text;
                self.pages.borrow_mut().clear();
                c.db().record(&id, &b, true, "")?;
                u.set_pinned(true);
                u.set_input_focus(u.get_input_focus() + 1);
                self.reset();
                u.set_searching(false);
                u.set_needle("".into());
                c.wake(&id);
                self.refresh()?;
            }
            k if k.ends_with("-one") => {
                let (uid, mine) = self.picked.borrow().clone();
                self.item(&uid, mine, k.trim_end_matches("-one"))?;
            }
            _ => bail!(crate::i18n::t("command_unavailable")),
        }
        Ok(())
    }
}
#[cfg(feature = "ui-audit")]
mod audit;
fn run() -> Result<()> {
    #[cfg(feature = "ui-audit")]
    let audit_dir = std::env::var_os("PT_AUDIT_DIR").map(PathBuf::from);
    #[cfg(feature = "ui-audit")]
    let root = if let Some(dir) = &audit_dir {
        let p = dir.join("sandbox");
        if std::env::var_os("PT_AUDIT_REOPEN").is_some() {
            ensure!(
                p.join("default").join("keys.dpapi").is_file(),
                crate::i18n::t("no_test_profile")
            );
        } else {
            fs::create_dir(&p)?;
        }
        p
    } else {
        base()?
    };
    #[cfg(not(feature = "ui-audit"))]
    let root = base()?;
    let saved = fs::read_to_string(root.join("language")).ok();
    let system = sys_locale::get_locale().unwrap_or_default();
    #[cfg(feature = "ui-audit")]
    let system = if audit_dir.is_some() {
        std::env::var("PT_QA_LANG").unwrap_or_else(|_| "ru".into())
    } else {
        system
    };
    i18n::set(i18n::choose(saved.as_deref(), &system));
    let db = match profiles::active(&root).and_then(|dir| Db::load(&dir)) {
        Ok(db) => db,
        Err(e) if e.to_string().contains(crate::i18n::t("already_open")) => return Err(e),
        Err(e) => return recovery(&root, e),
    };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(3)
        .enable_all()
        .build()?;
    let _guard = rt.enter();
    let u = Main::new()?;
    if db.profile.lan {
        u.set_nearby_code(invite::nearby_code(db.id()).into());
    }
    if let Ok((side, qr)) = invite::qr(db.id()) {
        let rgb: Vec<_> = qr.iter().flat_map(|p| [*p; 3]).collect();
        u.set_link_qr(pixels(&rgb, side as u32, side as u32));
    }
    u.global::<Language>().set_ru(i18n::ru());
    let weak = u.as_weak();
    let core = Core::new(db, move |event| {
        let _ = weak.upgrade_in_event_loop(move |u| match event {
            Event::Shortcut(i) => u.invoke_act(format!("hot/{i}").into()),
            Event::Refresh => u.invoke_refresh(),
            Event::Error(s) => show_error(&u, &s),
            Event::Alert(s) => u.invoke_alert(s.into()),
            Event::Video(b) => {
                if u.get_video() && u.get_stage() == 3 {
                    u.set_remote_frame(pixels(&b, video::W, video::H))
                }
            }
            Event::Network(state) => {
                if !state.is_empty() {
                    u.invoke_refresh();
                }
            }
        });
    });
    let app = Rc::new(Ui {
        talk: Default::default(),
        sources: Default::default(),
        preview_token: Default::default(),
        faces: Default::default(),
        last_cards: Default::default(),
        pending_drop: Default::default(),
        weak: u.as_weak(),
        core: core.clone(),
        selected: Default::default(),
        edit: Default::default(),
        quote: Default::default(),
        picked: Default::default(),
        pages: Default::default(),
        first_row: Cell::new(None),
        last_type: Default::default(),
        my_pic: Default::default(),
        root,
        confirm_action: Default::default(),
        drafts: Default::default(),
        clipboard_image: Default::default(),
        pending_backup: Default::default(),
        last_line: Default::default(),
        pending_read: Timer::default(),
        toast: Toast::new()?,
        #[cfg(windows)]
        toast_timer: Default::default(),
        alert_time: Default::default(),
        photos: Default::default(),
    });
    let a = app.clone();
    u.on_refresh(move || a.report(a.refresh()));
    let a = app.clone();
    u.on_filter(move || a.report(a.refresh()));
    let a = app.clone();
    u.on_find(move || {
        a.pages.borrow_mut().clear();
        a.report(a.refresh())
    });
    let a = app.clone();
    u.on_act(move |key| {
        if let Some(i) = key.strip_prefix("hot/").and_then(|v| v.parse().ok()) {
            a.shortcut(i)
        } else {
            a.report(a.act(key.as_str()))
        }
    });
    let a = app.clone();
    u.on_select(move |id| a.report(a.select(id.to_string())));
    let a = app.clone();
    u.on_contact_action(move |id, action| {
        // Selection can fail, e.g. while a voice note is being recorded.
        // Never apply a context-menu command to the previously open chat.
        a.report(a.select(id.to_string()).and_then(|_| {
            ensure!(
                a.id() == id.as_str(),
                crate::i18n::t("contact_already_changed")
            );
            a.act(action.as_str())
        }))
    });
    let a = app.clone();
    u.on_alert(move |text| a.alert(text));
    let a = app.clone();
    u.on_item(move |uid, mine, action| a.report(a.item(uid.as_str(), mine, action.as_str())));
    let a = app.clone();
    u.on_validate_id(move || {
        let u = a.window();
        let raw = u.get_code();
        let preview = if raw.trim().is_empty() {
            String::new()
        } else {
            a.core
                .preview_request(&raw)
                .unwrap_or_else(|e| friendly(&e.to_string()))
        };
        if raw.contains(['\n', '\r', '\t'])
            && let Ok(pk) = parse(&raw)
        {
            u.set_code(display(pk).into());
        }
        u.set_preview_id(preview.into());
        if u.get_panel() == "add" {
            u.set_problem("".into());
        }
    });
    let a = app.clone();
    u.on_paste_image(move || match a.paste_image() {
        Ok(s) => s,
        Err(e) => {
            a.report(Err(e));
            true
        }
    });
    let a = app.clone();
    u.on_type(move || {
        let u = a.window();
        let text = u.get_draft();
        u.set_tall(text.contains('\n') || text.chars().count() > 60);
        if a.last_type
            .get()
            .is_none_or(|t| t.elapsed() > Duration::from_secs(1))
        {
            a.last_type.set(Some(Instant::now()));
            a.core.typing(&a.id())
        }
    });
    let a = Rc::downgrade(&app);
    app.toast.on_clicked(move || {
        if let Some(a) = a.upgrade() {
            let _ = a.toast.hide();
            restore(&a.window());
        }
    });
    let tray = Tray::new()?;
    tray.set_label_0(i18n::t("open_peertalk").into());
    tray.set_label_1(i18n::t("quit").into());
    #[cfg(windows)]
    let tray_available = {
        tray.show()?;
        true
    };
    #[cfg(target_os = "linux")]
    let tray_available = win::has_tray() && tray.show().is_ok();
    let w = u.as_weak();
    tray.on_restore(move || {
        if let Some(u) = w.upgrade() {
            restore(&u)
        }
    });
    tray.on_exit_app(|| {
        let _ = slint::quit_event_loop();
    });
    let c = core.clone();
    u.window().on_close_requested(move || {
        c.sound
            .test
            .store(false, std::sync::atomic::Ordering::Relaxed);
        if !tray_available || !c.db().profile.tray {
            let _ = slint::quit_event_loop();
        }
        slint::CloseRequestResponse::HideWindow
    });
    let cc = core.clone();
    let (shutdown, mut done) = tokio::sync::oneshot::channel::<()>();
    let endpoint = rt.spawn(async move {
        let mut ep: Option<iroh::Endpoint> = None;
        loop {
            let offline = cc.db().profile.presence == 2;
            if offline {
                if let Some(e) = ep.take() {
                    e.close().await;
                }
                cc.routing.pause();
                cc.state(crate::i18n::t("offline"));
            } else if ep.is_none() {
                match net::start(cc.clone()).await {
                    Ok(e) => {
                        ep = Some(e);
                        cc.retry();
                    }
                    Err(e) => {
                        cc.notice(e.to_string());
                        cc.state(crate::i18n::t("network_error"));
                    }
                }
            }
            tokio::select! {
                _=&mut done=>break,
                _=cc.presence.notified()=>(),
                _=cc.wait_retry(),if ep.is_none()=>()
            }
        }
        if let Some(e) = ep {
            e.close().await;
        }
    });
    let detail_timer = Timer::default();
    let a = app.clone();
    detail_timer.start(TimerMode::Repeated, Duration::from_secs(2), move || {
        let u = a.window();
        if !u.window().is_visible() {
            return;
        }
        let id = a.id();
        if u.get_panel() == "diagnostic" {
            u.set_diagnostic(a.core.diagnostics(&id).into());
        }
        if u.get_panel() == "id" {
            let (state, enabled) = a.core.invite_status();
            u.set_invite_status(state.into());
            u.set_can_invite(enabled);
        }
        if a.core.connected(&id) && u.get_network().as_str() != a.core.route(&id) {
            a.report(a.refresh());
        }
    });
    u.show()?;
    app.refresh()?;
    let media_timer = Rc::new(Timer::default());
    let timer = Rc::downgrade(&media_timer);
    let a = app.clone();
    #[cfg(windows)]
    let mut hotkeys = keys::Keys::start(core.clone())?;
    let mut fast = false;
    media_timer.start(TimerMode::Repeated, Duration::from_millis(300), move || {
        let stage = a.window().get_stage();
        let active = stage > 0 || a.talk.borrow().is_some() || a.window().get_panel() == "voice";
        if active != fast {
            fast = active;
            if let Some(timer) = timer.upgrade() {
                timer.set_interval(Duration::from_millis(if active { 32 } else { 300 }));
            }
        }
        #[cfg(windows)]
        {
            let db = a.core.db();
            hotkeys.tick(&a.core, &db.profile.audio, stage);
        }
        if active {
            a.report(a.tick());
        }
    });
    {
        use slint::winit_030::{EventResult, WinitWindowAccessor, winit::event::WindowEvent};
        let a = app.clone();
        #[cfg(target_os = "linux")]
        let mut hotkeys = keys::Keys::default();
        u.window().on_winit_window_event(move |_, event| {
            #[cfg(target_os = "linux")]
            if hotkeys.handle(&a.core, event) {
                return EventResult::PreventDefault;
            }
            let u = a.window();
            match event {
                WindowEvent::HoveredFile(_) => {
                    u.set_has_drop(u.get_panel().is_empty() && matches!(u.get_peer().status, 2 | 8))
                }
                WindowEvent::HoveredFileCancelled => u.set_has_drop(false),
                WindowEvent::DroppedFile(path) => {
                    u.set_has_drop(false);
                    if u.get_panel().is_empty()
                        && matches!(u.get_peer().status, 2 | 8)
                        && path.is_file()
                    {
                        a.pending_drop.replace(Some(path.clone()));
                        a.ask(
                            "drop",
                            crate::i18n::t("send_file"),
                            &tf!(
                                "send_to_this_chat",
                                path.file_name().unwrap_or_default().to_string_lossy()
                            ),
                        );
                    }
                }
                _ => (),
            }
            EventResult::Propagate
        });
    }

    #[cfg(feature = "ui-audit")]
    let _driver = audit_dir.map(|dir| audit::driver(dir, app.clone()));
    slint::run_event_loop_until_quit()?;
    core.sound.end(&core);
    core.sound.stop(false);
    let _ = shutdown.send(());
    core.sound
        .test
        .store(false, std::sync::atomic::Ordering::Relaxed);
    rt.block_on(async {
        let _ = tokio::time::timeout(Duration::from_secs(3), endpoint).await;
    });
    Ok(())
}
fn main() {
    #[cfg(windows)]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--wgc-pipe")) {
        if screen::child().is_err() {
            std::process::exit(1)
        }
        return;
    }
    if let Err(e) = run() {
        message(&tf!("peertalk_could_not_start_n", friendly(&e.to_string())));
    }
}

#[cfg(test)]
mod mobile;
#[cfg(test)]
mod tests;

#[cfg(test)]
mod mesh_tests;
#[cfg(test)]
mod stability_tests;
