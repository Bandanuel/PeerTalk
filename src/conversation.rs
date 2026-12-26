use super::*;
use slint::Model;
use std::sync::atomic::Ordering::Relaxed;
fn strings(names: Vec<String>) -> ModelRc<SharedString> {
    model(names.into_iter().map(Into::into).collect())
}
fn devices(input: bool, selected: &str) -> (ModelRc<SharedString>, i32) {
    let mut names = sound::device_names(input);
    if !selected.is_empty() && !names.iter().any(|k| k == selected) {
        names.push(selected.into());
    }
    let index = names
        .iter()
        .position(|v| v == selected)
        .map(|v| v as i32 + 1)
        .unwrap_or(0);
    names.insert(0, crate::i18n::t("system_default").into());
    (strings(names), index)
}
impl Ui {
    pub(super) fn voice(&self) {
        let o = self.core.db().profile.audio.clone();
        let u = self.window();
        let (names, index) = devices(true, &o.input);
        u.set_devices_in(names);
        u.set_input_idx(index);
        let (names, index) = devices(false, &o.output);
        u.set_devices_out(names);
        u.set_output_idx(index);
        u.set_quality(o.quality.into());
        u.set_auto_vad(o.auto);
        u.set_agc(o.agc);
        u.set_noise(if o.suppress { o.noise as i32 } else { 0 });
        u.set_echo(o.echo as i32);
        u.set_push(o.push);
        u.set_master(o.master.into());
        u.set_gain(o.gain.into());
        u.set_threshold(o.threshold.into());
        u.set_notice_level(o.notice.into());
        u.set_ring(o.ring.into());
        self.panel("voice", crate::i18n::t("voice_and_video"));
    }
    pub(super) fn save_audio(&self, action: &str) -> Result<()> {
        let u = self.window();
        let mut db = self.core.db();
        let mut p = db.profile.clone();
        let o = &mut p.audio;
        let device = |items: ModelRc<SharedString>, i: i32| {
            if i <= 0 {
                String::new()
            } else {
                items.row_data(i as usize).unwrap_or_default().to_string()
            }
        };
        if action == "save-keys" {
            o.global = u.get_global_keys();
            o.keys = [
                u.get_key0(),
                u.get_key1(),
                u.get_key2(),
                u.get_key3(),
                u.get_key4(),
                u.get_key5(),
                u.get_key6(),
            ]
            .map(|k| k.trim().to_string());
            keys::validate(o)?;
        } else {
            o.input = device(u.get_devices_in(), u.get_input_idx());
            o.output = device(u.get_devices_out(), u.get_output_idx());
            o.quality = u.get_quality().clamp(0, 3) as u8;
            o.auto = u.get_auto_vad();
            o.agc = u.get_agc();
            o.echo = u.get_echo().clamp(0, 2) as u8;
            o.noise = u.get_noise().clamp(0, 2) as u8;
            o.suppress = o.noise > 0;
            o.push = u.get_push();
            o.master = u.get_master().round() as u16;
            o.gain = u.get_gain().round() as u16;
            o.threshold = u.get_threshold().round() as u16;
            o.notice = u.get_notice_level().round() as u16;
            o.ring = u.get_ring().round() as u16;
        }
        let o = o.clone();
        db.configure(p)?;
        drop(db);
        match action {
            "test-mic" => self.core.sound.test_mic(self.core.clone())?,
            "test-out" => sound::tone(sound::Options { notice: 60, ..o }, false),
            "shortcuts" => {
                self.core.sound.test.store(false, Relaxed);
                let mut k = o.keys.into_iter().map(SharedString::from);
                u.set_key0(k.next().unwrap());
                u.set_key1(k.next().unwrap());
                u.set_key2(k.next().unwrap());
                u.set_key3(k.next().unwrap());
                u.set_key4(k.next().unwrap());
                u.set_key5(k.next().unwrap());
                u.set_key6(k.next().unwrap());
                u.set_global_keys(o.global);
                self.panel("keys", crate::i18n::t("shortcuts"));
            }
            _ => {
                self.core.sound.test.store(false, Relaxed);
                u.set_panel("".into());
                note(&u, crate::i18n::t("settings_saved"));
            }
        }
        Ok(())
    }
    pub(super) fn choices(&self, key: &str) {
        let u = self.window();
        let c = &self.core;
        let db = c.db();
        let mut choices = vec![];
        let current = c.sound.peers();
        for (id, k) in &db.contacts {
            if k.status != Status::Friend {
                continue;
            }
            if matches!(key, "conference" | "call-invite")
                && (!c.voice_path(id) || current.contains_key(id))
            {
                continue;
            }
            if key == "room-invite"
                && db
                    .rooms
                    .get(&self.id())
                    .is_none_or(|r| r.members.contains(id))
            {
                continue;
            }
            choices.push(Buddy {
                id: id.into(),
                who: db.label(id).into(),
                ..Default::default()
            });
        }
        u.set_choices(model(choices));
        u.set_room_name("".into());
        self.my_pic.borrow_mut().clear();
        u.set_temporary(Image::default());
        self.panel(
            key,
            match key {
                "new-room" => crate::i18n::t("new_group"),
                "conference" => crate::i18n::t("group_call"),
                _ => crate::i18n::t("invite_friends"),
            },
        )
    }
    pub(super) fn group_apply(&self) -> Result<()> {
        let u = self.window();
        let c = &self.core;
        let ids = u
            .get_choices()
            .iter()
            .filter(|k| !k.badge.is_empty())
            .map(|b| b.id.to_string())
            .collect::<Vec<_>>();
        ensure!(!ids.is_empty(), crate::i18n::t("select_friends"));
        let mut id = self.id();
        match u.get_panel().as_str() {
            "new-room" => {
                id = c.db().new_room(
                    u.get_room_name().trim().into(),
                    self.my_pic.borrow().clone(),
                    ids,
                )?;
                self.select(id.clone())?;
            }
            "conference" => c.sound.start(c, ids[0].clone(), ids, false)?,
            "room-invite" => {
                let mut db = c.db();
                ensure!(
                    db.rooms
                        .get(&id)
                        .is_some_and(|v| v.members.len() + ids.len() <= 8),
                    crate::i18n::t("up_to_8_per_group")
                );
                for peer in ids {
                    db.room_action(&id, "invite", &peer)?;
                }
            }
            "call-invite" => {
                ensure!(
                    c.sound.peers().len() + ids.len() <= 7,
                    crate::i18n::t("up_to_8_people")
                );
                for peer in ids {
                    c.sound.invite(c, peer)?;
                }
            }
            _ => bail!(crate::i18n::t("close_the_dialog_and_try_again")),
        }
        u.set_panel("".into());
        if id.starts_with("g-") {
            c.wake(&id);
        }
        self.refresh()
    }
    pub(super) fn control(&self, t: &Talk, key: &str, id: &str, value: i32) -> Result<()> {
        let c = &self.core;
        let s = &c.sound;
        t.set_message("".into());
        match key {
            "volume" => {
                let mut db = c.db();
                ensure!(db.contacts.contains_key(id), crate::i18n::t("no_contact"));
                let mut p = db.profile.clone();
                p.prefs.entry(id.into()).or_default().volume = Some(value.clamp(0, 200) as u16);
                db.configure(p)?;
            }
            "mic" => {
                s.muted.fetch_xor(true, Relaxed);
            }
            "deaf" => {
                s.deaf.fetch_xor(true, Relaxed);
            }
            "camera" => {
                ensure!(t.get_video(), crate::i18n::t("no_video_call"));
                s.camera.fetch_xor(true, Relaxed);
            }
            "answer" => s.answer(c),
            "end" => s.end(c),
            "hide" => {
                if t.get_choosing() {
                    self.control(t, "stop", "", 0)?;
                }
                t.window().set_minimized(true);
            }
            "chat" | "profile" | "settings" | "invite" => {
                let u = self.window();
                restore(&u);
                t.window().set_minimized(true);
                match key {
                    "settings" => self.voice(),
                    "invite" => self.choices("call-invite"),
                    _ => {
                        let who = if id.is_empty() {
                            s.info().context(crate::i18n::t("call_ended"))?.0
                        } else {
                            id.into()
                        };
                        self.select(who)?;
                        if key == "profile" {
                            self.act("key")?;
                        }
                    }
                }
            }
            "screen" => {
                let choices = screen::targets();
                ensure!(!choices.is_empty(), crate::i18n::t("no_windows_available"));
                t.set_sources(strings(choices.iter().map(|x| x.name.clone()).collect()));
                *self.sources.borrow_mut() = choices;
                t.set_target(0);
                t.set_loopback(false);
                t.set_surface(Image::default());
                t.set_choosing(true);
            }
            "preview" => {
                if t.get_previewing() {
                    s.stop_share();
                    t.set_surface(Image::default());
                    t.set_previewing(false);
                } else {
                    let target = self
                        .sources
                        .borrow()
                        .get(t.get_target() as usize)
                        .context(crate::i18n::t("choose_source"))?
                        .clone();
                    screen::preview(c.clone(), target, t.get_quality())?;
                    self.preview_token.set(s.preview.load(Relaxed));
                    t.set_previewing(true);
                }
            }
            "broadcast" => {
                ensure!(
                    t.get_previewing()
                        && s.share_owner().is_none()
                        && self.preview_token.get() == s.preview.load(Relaxed),
                    crate::i18n::t("open_the_preview_first")
                );
                s.sharing.store(true, Relaxed);
                s.loopback.store(t.get_loopback(), Relaxed);
                t.set_previewing(false);
                t.set_choosing(false);
                self.sources.borrow_mut().clear();
            }
            "stop" => {
                s.stop_share();
                self.sources.borrow_mut().clear();
                t.set_previewing(false);
                t.set_choosing(false);
                t.set_surface(Image::default());
            }
            "full" => {
                t.set_full(!t.get_full());
                t.window().set_fullscreen(t.get_full());
            }
            _ => bail!(crate::i18n::t("command_unavailable")),
        }
        Ok(())
    }
    pub(super) fn shortcut(&self, i: usize) {
        let c = &self.core;
        match i {
            0 => {
                c.sound.muted.fetch_xor(true, Relaxed);
            }
            1 => {
                c.sound.deaf.fetch_xor(true, Relaxed);
            }
            3 => c.sound.answer(c),
            4 => c.sound.end(c),
            5 => restore(&self.window()),
            6 => c.sound.stop_share(),
            _ => (),
        }
    }
    pub(super) fn tick(self: &Rc<Self>) -> Result<()> {
        let c = &self.core;
        let s = &c.sound;
        let u = self.window();
        if u.get_panel() == "voice" {
            u.set_level(s.level.load(Relaxed) as i32);
            u.set_testing(s.test.load(Relaxed));
        }
        let Some((_, stage, video)) = s.info() else {
            if let Some(t) = self.talk.borrow_mut().take() {
                t.hide()?;
                self.sources.borrow_mut().clear();
            }
            return Ok(());
        };
        if self.talk.borrow().is_none() {
            let t = Talk::new()?;
            t.global::<crate::Language>().set_ru(crate::i18n::ru());
            #[cfg(target_os = "linux")]
            {
                use slint::winit_030::{EventResult, WinitWindowAccessor};
                let mut keys = keys::Keys::default();
                let core = c.clone();
                t.window().on_winit_window_event(move |_, event| {
                    if keys.handle(&core, event) {
                        EventResult::PreventDefault
                    } else {
                        EventResult::Propagate
                    }
                });
            }
            let weak = Rc::downgrade(self);
            let window = t.as_weak();
            t.on_action(move |key, id, v| {
                if let (Some(a), Some(t)) = (weak.upgrade(), window.upgrade())
                    && let Err(e) = a.control(&t, &key, &id, v)
                {
                    t.set_message(e.to_string().into())
                }
            });
            let weak = Rc::downgrade(self);
            let window = t.as_weak();
            t.window().on_close_requested(move || {
                if let (Some(a), Some(t)) = (weak.upgrade(), window.upgrade())
                    && t.get_choosing()
                {
                    let _ = a.control(&t, "stop", "", 0);
                }
                slint::CloseRequestResponse::HideWindow
            });
            t.show()?;
            self.talk.replace(Some(t));
        }
        let window = self.talk.borrow();
        let t = window.as_ref().unwrap();
        if !t.window().is_visible() || t.window().is_minimized() {
            if t.get_previewing() {
                self.control(t, "stop", "", 0)?;
            }
            return Ok(());
        }
        t.set_stage(stage as i32);
        t.set_video(video);
        t.set_camera(s.camera.load(Relaxed));
        t.set_muted(s.muted.load(Relaxed));
        t.set_deaf(s.deaf.load(Relaxed));
        let viewing = s.share_owner().is_some();
        let presenting = s.sharing.load(Relaxed);
        if t.get_previewing() && self.preview_token.get() != s.preview.load(Relaxed) {
            t.set_previewing(false);
        }
        if !viewing && !presenting && !t.get_previewing() {
            t.set_surface(Image::default());
            if t.get_full() && !video {
                t.set_full(false);
                t.window().set_fullscreen(false);
            }
        }
        t.set_viewing(viewing);
        t.set_presenting(presenting);
        if let Some((rgb, w, h)) = s.latest.lock().unwrap().take() {
            t.set_surface(pixels(&rgb, w, h));
        }
        if video {
            t.set_webcam(u.get_remote_frame());
        }
        if self
            .last_cards
            .get()
            .is_some_and(|v| v.elapsed() < Duration::from_millis(165))
        {
            return Ok(());
        }
        self.last_cards.set(Some(Instant::now()));
        if t.get_details() {
            t.set_metrics(s.diagnostics(c).into())
        }
        let peers = s.peers();
        let db = c.db();
        let me = display(db.id());
        let mut cards = vec![];
        for id in std::iter::once(&me).chain(peers.keys()) {
            let myself = *id == me;
            let mut name = db.label(id);
            if !myself && (crate::i18n::placeholder(&name) || name.trim().is_empty()) {
                name = tf!("contact", crate::vault::brief(id));
            }
            let vol = db
                .profile
                .prefs
                .get(id)
                .and_then(|p| p.volume)
                .unwrap_or(100);
            let photo = if myself {
                &db.profile.avatar
            } else {
                &db.contacts[id].avatar
            };
            let key = (
                id.clone(),
                blake3::hash(photo.as_bytes()).to_hex()[..12].to_owned(),
            );
            let mut cache = self.faces.borrow_mut();
            if cache.len() > 24 {
                cache.clear();
            }
            let pic = cache.entry(key).or_insert_with(|| avatar(photo)).clone();
            let (on, active, muted, deaf) = if myself {
                name.push_str(crate::i18n::t("you"));
                (true, s.level.load(Relaxed) > 1, t.get_muted(), t.get_deaf())
            } else {
                let p = &peers[id];
                (
                    p.joined && p.seen.elapsed().as_secs() < 3 && c.mesh(id),
                    p.speaking,
                    p.muted,
                    p.deaf,
                )
            };
            let mut sub = if !on {
                if peers[id].joined {
                    crate::i18n::t("reconnecting")
                } else {
                    crate::i18n::t("waiting")
                }
            } else if muted {
                crate::i18n::t("mic_muted")
            } else if active {
                crate::i18n::t("speaking")
            } else if myself && db.profile.audio.push {
                crate::i18n::t("push_to_talk_2")
            } else {
                crate::i18n::t("connected")
            }
            .to_owned();
            if deaf {
                sub.push_str(crate::i18n::t("muted"));
            }
            if !myself && vol != 100 {
                sub.push_str(&format!(" · {vol}%"));
            }
            let mut rgb = if myself {
                [226, 239, 205]
            } else {
                [255, 229, 231]
            };
            if let Ok(data) = BASE64.decode(photo.as_bytes())
                && data.len() == 12288
            {
                for (i, channel) in rgb.iter_mut().enumerate() {
                    *channel = 192
                        + (data
                            .iter()
                            .skip(i)
                            .step_by(3)
                            .map(|b| *b as usize)
                            .sum::<usize>()
                            / 16384) as u8;
                }
            }
            cards.push(Speaker {
                id: id.into(),
                initial: short(&name, 1).to_uppercase().into(),
                name: name.into(),
                pic,
                self_user: myself,
                gain: vol.into(),
                status: sub.into(),
                speaking: on && active && !muted,
                tint: slint::Color::from_rgb_u8(rgb[0], rgb[1], rgb[2]),
            });
        }
        t.set_heading(if cards.len() > 2 {
            format!(
                "{} · {} {}",
                if stage == 2 {
                    crate::i18n::t("incoming_call_2")
                } else {
                    crate::i18n::t("call_2")
                },
                cards.len(),
                if cards.len() < 5 {
                    crate::i18n::t("participants")
                } else {
                    crate::i18n::t("participants_2")
                }
            )
            .into()
        } else {
            u.get_calling()
        });
        if !t.get_cards().iter().eq(cards.iter().cloned()) {
            t.set_cards(model(cards));
        }
        Ok(())
    }
}
