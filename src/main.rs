#![windows_subsystem = "windows"]
mod db;
mod net;
mod sound;
mod vault;
mod video;
mod win;
use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Local};
use data_encoding::BASE64;
use db::*;
use net::*;
use rfd::{FileDialog, MessageButtons, MessageDialog, MessageDialogResult};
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
slint::include_modules!();
slint::slint! {
 #[edition = "1.19"]
 export component Tray inherits SystemTrayIcon{
  icon:@image-url("ui/tray.png");
  tooltip:"PeerTalk";
  visible:true;
  callback restore;
  callback exit-app;
  clicked=>{root.restore();}
  Menu{
   MenuItem{title:"Открыть PeerTalk";activated=>{root.restore();}}
   MenuItem{title:"Выход";activated=>{root.exit-app();}}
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
    pixels(&BASE64.decode(data.as_bytes()).unwrap_or_default(), 64, 64)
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
        if db.extract(e, &mut data).is_ok() {
            if let Ok(img) = picture(&data) {
                let img = img.thumbnail(320, 240).into_rgb8();
                return pixels(&img, img.width(), img.height());
            }
        }
    }
    Image::default()
}
fn model<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    Rc::new(VecModel::from(rows)).into()
}
fn message(s: &str) {
    MessageDialog::new()
        .set_title("PeerTalk")
        .set_description(s)
        .show();
}
fn confirm(s: &str) -> bool {
    MessageDialog::new()
        .set_title("PeerTalk")
        .set_description(s)
        .set_buttons(MessageButtons::YesNo)
        .show()
        == MessageDialogResult::Yes
}
fn copy(text: &str) -> Result<()> {
    arboard::Clipboard::new()?.set_text(text.to_owned())?;
    Ok(())
}
fn note(ui: &Main, text: impl Into<SharedString>) {
    let text = text.into();
    ui.set_note(text.clone());
    let weak = ui.as_weak();
    Timer::single_shot(Duration::from_secs(4), move || {
        if let Some(u) = weak.upgrade() {
            if u.get_note() == text {
                u.set_note("".into())
            }
        }
    });
}
fn restore(ui: &Main) {
    let _ = ui.show();
    ui.window().set_minimized(false);
    ui.invoke_refresh()
}
fn base() -> Result<PathBuf> {
    let exe = env::current_exe()?;
    let dir = exe.parent().context("Путь запуска")?;
    if let Some(path) = env::args_os().skip_while(|x| x != "--profile").nth(1) {
        return Ok(PathBuf::from(path));
    }
    if dir.join("installed.ini").exists() {
        Ok(
            PathBuf::from(env::var_os("LOCALAPPDATA").context("LOCALAPPDATA")?)
                .join("PeerTalkData"),
        )
    } else {
        Ok(dir.join("PeerTalkData"))
    }
}
fn profile_dir(root: &Path) -> Result<PathBuf> {
    let current = root.join("current");
    if !current.try_exists()? {
        return Ok(root.join("default"));
    }
    let s = fs::read_to_string(current)?;
    ensure!(valid_uid(&s), "Неверная ссылка профиля");
    Ok(root.join(s))
}
struct Ui {
    core: Shared,
    weak: slint::Weak<Main>,
    selected: RefCell<String>,
    quote: RefCell<String>,
    edit: RefCell<String>,
    picked: RefCell<(String, bool)>,
    max: Cell<usize>,
    last_type: Cell<Option<Instant>>,
    my_pic: RefCell<String>,
    root: PathBuf,
    last_line: RefCell<String>,
    pending_read: Timer,
    toast: Toast,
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
            note(&self.window(), e.to_string())
        }
    }
    fn refresh(&self) -> Result<()> {
        let u = self.window();
        let core = &self.core;
        let focus = win::active()
            && u.window().is_visible()
            && !u.window().is_minimized()
            && u.get_panel().is_empty()
            && !u.get_searching();
        let selected = self.id();
        let db = core.db();
        let p = &db.profile;
        let me = display(db.id());
        u.set_me(p.name.clone().into());
        u.set_my_id(me.clone().into());
        u.set_mini_id(format!("{}…{}", &me[..8], &me[me.len() - 4..]).into());
        u.set_my_pic(avatar(&p.avatar));
        let mut wait_for_focus = false;
        let mut peers = vec![];
        let filter = u.get_lookup().to_lowercase();
        let mut current = Buddy::default();
        let read = focus && !selected.is_empty() && db.read(&selected)? > 0;
        for (id, c) in &db.contacts {
            let conn = core.online(id);
            let online = conn.is_some();
            let unread = db.count(id, false, 0)?;
            let sub = match c.status {
                Status::Incoming => "Запрос в контакты",
                Status::Pending => "Ожидаем ответа",
                Status::Blocked => "Заблокирован",
                Status::Friend
                    if conn
                        .as_ref()
                        .and_then(|l| l.typing)
                        .is_some_and(|t| t.elapsed() < Duration::from_secs(4)) =>
                {
                    "Печатает…"
                }
                Status::Friend if online => "В сети",
                Status::Friend => "Не в сети",
            };
            let status = match c.status {
                Status::Pending => 0,
                Status::Incoming => 1,
                Status::Friend => 2,
                Status::Blocked => 3,
            };
            let mut b = Buddy {
                id: id.clone().into(),
                who: c.name.clone().into(),
                initial: short(&c.name, 1).to_uppercase().into(),
                pic: avatar(&c.avatar),
                online,
                sub: sub.into(),
                badge: if unread > 0 {
                    unread.to_string().into()
                } else {
                    Default::default()
                },
                status,
            };
            if *id == selected {
                wait_for_focus = unread > 0 && status == 2;
                current = b.clone();
                if online && sub == "В сети" {
                    current.sub = format!(
                        "В сети  ·  {}{}",
                        if conn.unwrap().conn.paths().iter().any(|p| p.is_ip()) {
                            "прямой канал"
                        } else {
                            "через relay"
                        },
                        if c.verified {
                            "  ·  ключ сверен"
                        } else {
                            ""
                        }
                    )
                    .into()
                }
            }
            if !filter.is_empty()
                && !c.name.to_lowercase().contains(&filter)
                && !id.to_lowercase().contains(&filter)
            {
                continue;
            }
            if status == 2 && sub != "Печатает…" {
                if let Some(e) = db.history(id, 1, "")?.first() {
                    b.sub = short(&e.body.summary(), 36).into()
                }
            }
            peers.push(b);
        }
        peers.sort_by_key(|b| {
            (
                b.status == 3,
                b.badge.is_empty(),
                b.status != 1,
                !b.online,
                b.who.to_lowercase(),
            )
        });
        u.set_people(model(peers));
        u.set_peer(current);
        let mut lines = Vec::new();
        let mut last = String::new();
        let mut day = String::new();
        let mut rows = db.history(&selected, self.max.get() + 1, u.get_needle().as_str())?;
        u.set_earlier(rows.len() > self.max.get());
        if rows.len() > self.max.get() {
            rows.remove(0);
        }
        for e in rows {
            let b = &e.body;
            last = b.uid.clone();
            let stamp = DateTime::from_timestamp(e.stamp, 0)
                .unwrap_or_default()
                .with_timezone(&Local);
            let date = if stamp.date_naive() == Local::now().date_naive() {
                "Сегодня".to_string()
            } else {
                stamp.format("%d.%m.%Y").to_string()
            };
            let label = if day != date {
                day = date.clone();
                date
            } else {
                String::new()
            };
            let mut info = stamp.format("%H:%M").to_string();
            if b.rev > 0 && !b.deleted {
                info.push_str(" · изм.")
            }
            if e.own {
                info.push_str(match e.state {
                    0 => " · В очереди",
                    1 => " · Доставлено",
                    _ => " · Прочитано",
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
                body.push_str(&format!("  ·  {:.1} КБ", b.size as f64 / 1024.0))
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
                if let Some(u) = weak.upgrade() {
                    u.set_bottom(u.get_bottom().wrapping_add(1))
                }
            });
        }
        if let Some((id, stage, video)) = core.sound.info() {
            let name = db
                .contacts
                .get(&id)
                .map(|c| short(&c.name, 18))
                .unwrap_or_default();
            let what = match (stage, video) {
                (1, _) => "Вызов…",
                (2, true) => "Входящий видеозвонок",
                (2, _) => "Входящий звонок",
                (_, true) => "Видеосвязь",
                _ => "Разговор",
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
                    if win::active() {
                        if let Some(ui) = w.upgrade() {
                            if ui.get_panel().is_empty()
                                && !ui.get_searching()
                                && ui.window().is_visible()
                            {
                                ui.invoke_refresh()
                            }
                        }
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
        if p.sound {
            win::beep()
        }
        if p.notifications && !win::active() {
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
    fn reset(&self) {
        self.quote.borrow_mut().clear();
        self.edit.borrow_mut().clear();
        let u = self.window();
        u.set_compose_mode("".into());
        u.set_draft("".into());
    }
    fn select(&self, id: String) -> Result<()> {
        if self.id() != id {
            ensure!(
                !self.core.sound.recording(),
                "Завершите запись перед сменой чата"
            );
            self.reset();
            self.max.set(50);
            let u = self.window();
            u.set_searching(false);
            u.set_needle("".into());
            self.photos.borrow_mut().clear();
            self.last_line.borrow_mut().clear();
            *self.selected.borrow_mut() = id;
        }
        self.refresh()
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
            .context("Сообщение больше недоступно")?;
        let b = &e.body;
        u.set_panel("".into());
        match what {
            "actions" => {
                *self.picked.borrow_mut() = (uid.into(), mine);
                u.set_action_edit(mine && !b.deleted && b.file.is_empty());
                u.set_action_delete(mine && !b.deleted);
                self.panel("actions", "Сообщение");
            }
            "copy" => {
                copy(&b.summary())?;
                note(&u, "Текст скопирован");
            }
            "reply" => {
                self.reset();
                let quote = short(&b.summary(), 120);
                u.set_compose_mode(format!("Ответ · {quote}").into());
                *self.quote.borrow_mut() = quote;
            }
            "edit" if mine && b.file.is_empty() && !b.deleted => {
                self.reset();
                *self.edit.borrow_mut() = uid.into();
                u.set_draft(b.text.clone().into());
                u.set_compose_mode("Редактирование сообщения".into());
            }
            "delete" if mine && !b.deleted => {
                if confirm(
                    "Удалить сообщение у обоих при следующей доставке? Сохранённые копии и цитаты останутся.",
                ) {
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
            }
            "open" if b.voice => {
                ensure!(b.size < 4 * 1024 * 1024, "Слишком длинная запись");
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
                    format!("{}.download", b.file)
                };
                if let Some(path) = FileDialog::new().set_file_name(name).save_file() {
                    let mut f = fs::File::create_new(&path)
                        .context("Для безопасности выберите новое имя файла")?;
                    let result = c.db().extract(&e, &mut f);
                    drop(f);
                    if let Err(err) = result {
                        let _ = fs::remove_file(path);
                        return Err(err);
                    }
                    note(&u, "Файл сохранён");
                }
            }
            _ => bail!("Действие недоступно"),
        }
        Ok(())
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
        match key {
            "quit" => {
                c.sound.end(c);
                slint::quit_event_loop()?;
            }
            "hide" => u.hide()?,
            "add" => {
                u.set_code("".into());
                self.panel("add", "Новый контакт")
            }
            "request" => {
                let who = c.db().add(u.get_code().as_str())?;
                c.wake(&who);
                close();
                u.set_lookup("".into());
                self.select(who)?
            }
            "accept" => {
                c.update(&id, Status::Friend)?;
            }
            "copy" | "copy-peer" => {
                let value = if key == "copy" {
                    display(c.db().id())
                } else {
                    id
                };
                copy(&value)?;
                note(&u, "ID скопирован в буфер обмена");
            }
            "profile" => {
                let p = c.db().profile.clone();
                u.set_nick(p.name.into());
                u.set_temporary(avatar(&p.avatar));
                *self.my_pic.borrow_mut() = p.avatar;
                self.panel("profile", "Мой профиль")
            }
            "picture" => {
                if let Some(path) = FileDialog::new()
                    .add_filter("Изображения", &["jpg", "png", "jpeg"])
                    .pick_file()
                {
                    ensure!(
                        path.metadata()?.len() < 12 * 1024 * 1024,
                        "Фото не должно превышать 12 МБ"
                    );
                    let pic = picture(&fs::read(path)?)?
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
                p.name = u.get_nick().trim().to_string();
                p.avatar = self.my_pic.borrow().clone();
                c.db().configure(p)?;
                close();
                let ids: Vec<String> = c.links.lock().unwrap().keys().cloned().collect();
                for id in ids {
                    c.drop_peer(&id);
                    c.wake(&id)
                }
                self.refresh()?;
            }
            "id" => {
                u.set_fingerprint(fingerprint(c.db().id()).into());
                self.panel("id", "Мой ID")
            }
            "key" => {
                u.set_fingerprint(fingerprint(parse(&id)?).into());
                u.set_verified(c.db().contacts.get(&id).is_some_and(|p| p.verified));
                self.panel("key", "Карточка контакта")
            }
            "verify" => {
                let mut db = c.db();
                let mut contact = db.contacts.get(&id).context("Нет контакта")?.clone();
                contact.verified = u.get_verified();
                db.set(&id, contact)?;
                drop(db);
                close();
                self.refresh()?
            }
            "block" => {
                let s = c.db().status(&id);
                if s == Some(Status::Blocked) {
                    c.update(&id, Status::Pending)?;
                } else if confirm("Заблокировать собеседника и прервать соединение?")
                {
                    c.update(&id, Status::Blocked)?;
                }
                close();
            }
            "clear" => {
                if confirm(
                    "Очистить этот чат на вашем компьютере? Удалятся также вложения и очередь отправки. У собеседника копия останется.",
                ) {
                    c.db().clear(&id)?;
                    self.photos.borrow_mut().clear();
                    close();
                    self.reset();
                    self.refresh()?;
                }
            }
            "backup" => {
                u.set_pass("".into());
                self.panel("backup", "Копия профиля")
            }
            "export" => {
                let b = {
                    let db = c.db();
                    Backup {
                        seed: db.keys.secret.to_bytes(),
                        name: db.profile.name.clone(),
                        avatar: db.profile.avatar.clone(),
                    }
                };
                let encrypted = b.export(u.get_pass().as_str())?;
                if let Some(path) = FileDialog::new()
                    .set_file_name("PeerTalk.ptbackup")
                    .save_file()
                {
                    use std::io::Write;
                    let mut out = fs::File::create_new(path).context("Выберите новое имя файла")?;
                    out.write_all(&encrypted)?;
                    out.sync_all()?;
                    close();
                    note(&u, "Зашифрованная копия сохранена")
                }
            }
            "import" => {
                if let Some(path) = FileDialog::new()
                    .add_filter("PeerTalk", &["ptbackup"])
                    .pick_file()
                {
                    ensure!(path.metadata()?.len() <= 100000, "Неверный размер профиля");
                    let b = Backup::import(&fs::read(path)?, u.get_pass().as_str())?;
                    ensure!(
                        valid_name(&b.name)
                            && (b.avatar.is_empty()
                                || BASE64.decode(b.avatar.as_bytes())?.len() == 12288),
                        "Неверный формат профиля"
                    );
                    if confirm(
                        "Открывать восстановленный профиль со следующего запуска? Текущий профиль останется в отдельной папке.",
                    ) {
                        let tag = uid();
                        let dest = self.root.join(&tag);
                        fs::create_dir(&dest)?;
                        Keys::create(&dest, &b.seed)?;
                        let mut db = Db::load(&dest)?;
                        db.configure(Profile {
                            name: b.name.clone(),
                            avatar: b.avatar.clone(),
                            ..Default::default()
                        })?;
                        fs::write(self.root.join("next"), tag)?;
                        fs::rename(self.root.join("next"), self.root.join("current"))?;
                        close();
                        message("Импорт завершён. Запустите PeerTalk снова.");
                        slint::quit_event_loop()?;
                    }
                }
            }
            "about" => self.panel("about", "О программе"),
            "settings" => {
                let p = c.db().profile.clone();
                u.set_keep(p.history);
                u.set_beep(p.sound);
                u.set_popups(p.notifications);
                u.set_tray(p.tray);
                u.set_autorun(win::startup());
                u.set_local(p.lan_only);
                u.set_lan(p.lan);
                u.set_relay(p.relay.into());
                u.set_discovery(p.discovery.into());
                self.panel("settings", "Настройки")
            }
            "apply" => {
                let mut p = c.db().profile.clone();
                p.history = u.get_keep();
                p.sound = u.get_beep();
                p.notifications = u.get_popups();
                p.tray = u.get_tray();
                p.lan_only = u.get_local();
                p.lan = u.get_lan();
                p.relay = u.get_relay().trim().into();
                p.discovery = u.get_discovery().trim().into();
                ensure!(
                    !p.lan_only || p.lan,
                    "Включите обнаружение в локальной сети"
                );
                for s in [&p.relay, &p.discovery] {
                    ensure!(
                        s.is_empty()
                            || (s.starts_with("https://") && s.parse::<iroh::RelayUrl>().is_ok()),
                        "Проверьте адрес сервера HTTPS"
                    );
                }
                win::set_startup(u.get_autorun())?;
                c.db().configure(p)?;
                close();
                note(&u, "Настройки сохранены")
            }
            "cancel" => self.reset(),
            "more" => {
                self.max.set(self.max.get() + 50);
                self.refresh()?;
            }
            "file" => {
                if let Some(path) = FileDialog::new().pick_file() {
                    let name = path
                        .file_name()
                        .context("Нет имени файла")?
                        .to_string_lossy()
                        .to_string();
                    let file = fs::File::open(&path)?;
                    let size = file.metadata()?.len();
                    ensure!(size <= MAX_FILE, "Максимальный размер вложения — 32 МБ");
                    let cc = c.clone();
                    tokio::task::spawn_blocking(move || {
                        let res = cc.db().attach(&id, name, false, size, file);
                        if let Err(e) = res {
                            cc.notice(e.to_string())
                        } else {
                            cc.changed();
                            cc.wake(&id)
                        }
                    });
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
                ensure!(text.len() <= MAX_TEXT, "Сообщение длиннее 8192 байт");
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
                        .context("Сообщение не найдено")?
                        .body;
                    ensure!(!b.deleted, "Уже удалено");
                    b.rev += 1;
                    b
                };
                b.text = text;
                c.db().record(&id, &b, true, "")?;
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
            _ => bail!("Команда недоступна"),
        }
        Ok(())
    }
}
fn run() -> Result<()> {
    let root = base()?;
    let db = Db::load(&profile_dir(&root)?)?;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(3)
        .enable_all()
        .build()?;
    let _guard = rt.enter();
    let u = Main::new()?;
    let weak = u.as_weak();
    let core = Core::new(db, move |event| {
        let _ = weak.upgrade_in_event_loop(move |u| match event {
            Event::Refresh => u.invoke_refresh(),
            Event::Error(s) => note(&u, s),
            Event::Alert(s) => u.invoke_alert(s.into()),
            Event::Video(b) => {
                if u.get_video() && u.get_stage() == 3 {
                    u.set_remote_frame(pixels(&b, video::W, video::H))
                }
            }
            Event::Network(s) => {
                u.set_running(
                    !s.contains("Ошибка") && !s.contains("недоступен") && !s.contains("Поиск"),
                );
                u.set_network(s.into());
            }
        });
    });
    let app = Rc::new(Ui {
        weak: u.as_weak(),
        core: core.clone(),
        selected: Default::default(),
        edit: Default::default(),
        quote: Default::default(),
        picked: Default::default(),
        max: Cell::new(50),
        last_type: Default::default(),
        my_pic: Default::default(),
        root,
        last_line: Default::default(),
        pending_read: Timer::default(),
        toast: Toast::new()?,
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
        a.max.set(50);
        a.report(a.refresh())
    });
    let a = app.clone();
    u.on_act(move |key| a.report(a.act(key.as_str())));
    let a = app.clone();
    u.on_select(move |id| a.report(a.select(id.to_string())));
    let a = app.clone();
    u.on_alert(move |text| a.alert(text));
    let a = app.clone();
    u.on_item(move |uid, mine, action| a.report(a.item(uid.as_str(), mine, action.as_str())));
    let a = app.clone();
    u.on_type(move || {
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
    tray.show()?;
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
        if !c.db().profile.tray {
            let _ = slint::quit_event_loop();
        }
        slint::CloseRequestResponse::HideWindow
    });
    let cc = core.clone();
    let endpoint = rt.spawn(async move {
        match net::start(cc.clone()).await {
            Ok(ep) => Some(ep),
            Err(e) => {
                cc.state("Ошибка сети");
                cc.notice(e.to_string());
                None
            }
        }
    });
    u.show()?;
    app.refresh()?;

    slint::run_event_loop_until_quit()?;
    core.sound.end(&core);
    core.sound.stop(false);
    rt.block_on(async {
        if let Ok(Ok(Some(ep))) = tokio::time::timeout(Duration::from_secs(2), endpoint).await {
            let _ = tokio::time::timeout(Duration::from_secs(2), ep.close()).await;
        }
    });
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        message(&format!("Не удалось запустить PeerTalk.\n{e}"));
    }
}

#[cfg(test)]
mod tests;
