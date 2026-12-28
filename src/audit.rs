//! Test driver compiled only with ui-audit. Uses a fresh test profile.
use super::*;
use serde_json::{Value, json};
use slint::{
    LogicalPosition, LogicalSize, Model,
    platform::PointerEventButton as Button,
    platform::{Key, WindowEvent as E},
};
use std::io::Read;
#[cfg(windows)]
fn own_window(v: &crate::screen::Target) -> bool {
    if v.monitor || v.name != "PeerTalk" {
        return false;
    }
    let mut pid = 0;
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(
            v.handle as _,
            &mut pid,
        );
    }
    pid == std::process::id()
}
fn run_action(a: &Ui, dir: &Path, cmd: &Value) -> Result<Value> {
    let u = a.window();
    let w = u.window();
    let op = cmd[0].as_str().unwrap_or_default();
    let s = cmd[1].as_str().unwrap_or_default();
    let i = |x: usize| cmd[x].as_f64().unwrap_or(0.) as f32;
    let pos = LogicalPosition::new(i(1), i(2));
    let event = |e| w.dispatch_event(e);
    let key = |txt: SharedString| {
        event(E::KeyPressed { text: txt.clone() });
        event(E::KeyReleased { text: txt });
    };
    match op {
        "click" | "right" | "drag" => {
            let button = if op == "right" {
                Button::Right
            } else {
                Button::Left
            };
            event(E::PointerMoved { position: pos });
            event(E::PointerPressed {
                position: pos,
                button,
            });
            let mut end = pos;
            if op == "drag" {
                end = LogicalPosition::new(i(3), i(4));
                event(E::PointerMoved { position: end });
            }
            event(E::PointerReleased {
                position: end,
                button,
            });
        }
        "wheel" => event(E::PointerScrolled {
            position: pos,
            delta_x: 0.,
            delta_y: i(3),
        }),
        "key" => {
            let ctrl = cmd[2].as_str().unwrap_or("").contains("ctrl");
            let shift = cmd[2].as_str().unwrap_or("").contains("shift");
            if ctrl {
                event(E::KeyPressed {
                    text: Key::Control.into(),
                })
            }
            if shift {
                event(E::KeyPressed {
                    text: Key::Shift.into(),
                })
            }
            key(match s {
                "enter" => Key::Return.into(),
                "home" => Key::Home.into(),
                "end" => Key::End.into(),
                "left" => Key::LeftArrow.into(),
                "right" => Key::RightArrow.into(),
                "esc" => Key::Escape.into(),
                "tab" => Key::Tab.into(),
                "back" => Key::Backspace.into(),
                "del" => Key::Delete.into(),
                _ => s.into(),
            });
            if shift {
                event(E::KeyReleased {
                    text: Key::Shift.into(),
                })
            }
            if ctrl {
                event(E::KeyReleased {
                    text: Key::Control.into(),
                })
            }
        }
        "type" => key(s.into()),
        "put" => copy(s)?,
        "image" => arboard::Clipboard::new()?.set_image(arboard::ImageData {
            width: 16,
            height: 16,
            bytes: std::borrow::Cow::Owned([154u8, 181, 120, 255].repeat(256)),
        })?,
        "min" => w.set_minimized(i(1) > 0.),
        "test-link" => return Ok(json!({"text":invite::link(a.core.db().id())})),
        "test-nearby" => return Ok(json!({"text":u.get_nearby_code().as_str()})),
        "test-id" => return Ok(json!({"text":u.get_my_id().as_str()})),
        "test-network-link" => return Ok(json!({"text":a.core.route_link()?})),
        "test-invite" => return Ok(json!({"text":a.core.invite()?})),
        "clip" => return Ok(json!({"text":arboard::Clipboard::new()?.get_text()?})),
        "decorated" => {
            let t = u
                .get_my_id()
                .to_lowercase()
                .replace("-", " \u{2011}\u{200b}\r\n");
            copy(&format!("\u{feff}\u{00a0}{t} \t"))?;
        }
        "act" => u.invoke_act(s.into()),
        "select" => {
            let id = { a.core.db().contacts.keys().next().cloned() };
            if let Some(id) = id {
                a.select(id)?
            }
        }
        "msg" => {
            let lines = u.get_lines();
            let e = lines.row_data(i(2) as usize).context("no entry")?;
            u.invoke_item(e.uid, e.mine, s.into());
        }
        "size" => w.set_size(LogicalSize::new(i(1), i(2))),
        "max" => w.set_maximized(i(1) > 0.),
        "dpi" => event(E::ScaleFactorChanged { scale_factor: i(1) }),
        "resize" => event(E::Resized {
            size: LogicalSize::new(i(1), i(2)),
        }),
        "snap" | "talk-snap" => {
            ensure!(
                s.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-'),
                "invalid"
            );
            let b = if op == "talk-snap" {
                a.talk
                    .borrow()
                    .as_ref()
                    .context("no window")?
                    .window()
                    .take_snapshot()?
            } else {
                w.take_snapshot()?
            };
            image::save_buffer(
                dir.join(format!("{s}.png")),
                b.as_bytes(),
                b.width(),
                b.height(),
                image::ColorType::Rgba8,
            )?;
        }
        "restore" => restore(&u),
        "close" => event(E::CloseRequested),
        "quit" => slint::quit_event_loop()?,
        "large" => {
            let size = MAX_FILE;
            a.attach(
                a.id(),
                "test.bin".into(),
                size,
                std::io::repeat(0u8).take(size),
            );
        }
        "synthetic" => {
            a.core
                .sound
                .synthetic
                .store(true, std::sync::atomic::Ordering::Relaxed);
            let mut db = a.core.db();
            let mut p = db.profile.clone();
            p.sound = false;
            p.name = s.into();
            db.configure(p)?;
        }
        "room-name" => u.set_room_name(s.into()),
        "route" => {
            let id = a.core.db().add(s)?;
            a.core.wake(&id);
        }
        "pick-all" => {
            let ids = u
                .get_choices()
                .iter()
                .map(|b| b.id.to_string())
                .collect::<Vec<_>>();
            for id in ids {
                a.act(&format!("pick/{id}"))?;
            }
        }
        "ptt" => {
            let mut db = a.core.db();
            let mut p = db.profile.clone();
            p.audio.push = s != "off";
            db.configure(p)?;
            a.core
                .sound
                .ptt
                .store(s == "talk", std::sync::atomic::Ordering::Relaxed);
        }
        "pick-first" => {
            let first = u.get_choices().row_data(0).context("no peer")?;
            a.act(&format!("pick/{}", first.id))?;
        }
        "select-room" => {
            let id = a
                .core
                .db()
                .rooms
                .keys()
                .next()
                .cloned()
                .context("no group")?;
            a.select(id)?;
        }
        "presence" => {
            u.set_presence(i(1) as i32);
        }
        "talk-size" => {
            let guard = a.talk.borrow();
            let t = guard.as_ref().context("no window")?;
            t.window().set_size(LogicalSize::new(i(1), i(2)));
        }
        "talk" => {
            let guard = a.talk.borrow();
            let t = guard.as_ref().context("no window")?;
            if s == "preview-own" {
                #[cfg(not(windows))]
                anyhow::bail!("preview-own requires Windows Graphics Capture");
                #[cfg(windows)]
                {
                    let list = a.sources.borrow();
                    let pos = list
                        .iter()
                        .position(own_window)
                        .context("QA window not found")?;
                    drop(list);
                    t.set_target(pos as i32);
                    t.set_loopback(false);
                    a.control(t, "preview", "", 0)?;
                }
            } else if s == "volume" {
                let id = a.core.sound.peers().keys().next().context("peer")?.clone();
                a.control(t, s, &id, i(2) as i32)?;
            } else {
                a.control(t, s, "", 0)?
            }
        }
        "state" => (),
        _ => bail!("unknown test action"),
    }
    let peer = u.get_peer();
    let db = a.core.db();
    let n = db.contacts.len();
    let mut v = json!({"panel":u.get_panel().as_str(),"idlen":u.get_code().len(),"valid":parse(u.get_code().as_str()).is_ok(),"same":parse(u.get_code().as_str()).ok()==Some(db.id()),"mine":fingerprint(db.id())[..8].to_string(),"parsed":parse(u.get_code().as_str()).ok().map(|k|fingerprint(k)[..8].to_string()),"online":peer.online,"status":peer.status,"peers":n,"shown":u.get_people().row_count(),"messages":u.get_lines().row_count(),"draft":u.get_draft().as_str(),"network":u.get_network().as_str(),"note":u.get_note().as_str(),"lookup":u.get_lookup().as_str(),"nick":u.get_nick().as_str(),"needle":u.get_needle().as_str(),"visible":w.is_visible(),"size":[w.size().width,w.size().height,w.scale_factor()]});
    v["mesh"] = json!(db.contacts.keys().filter(|k| a.core.mesh(k)).count());
    v["sent"] = json!(a.core.sound.sent.load(std::sync::atomic::Ordering::Relaxed));
    v["rooms"] = json!(db.rooms.len());
    v["members"] = json!(
        db.rooms
            .values()
            .next()
            .map(|x| x.joined.len())
            .unwrap_or(0)
    );
    v["received"] = json!(
        a.core
            .sound
            .received
            .load(std::sync::atomic::Ordering::Relaxed)
    );
    v["system"] = json!(
        a.core
            .sound
            .system_received
            .load(std::sync::atomic::Ordering::Relaxed)
    );
    #[cfg(windows)]
    {
        v["capture_pid"] = json!(crate::screen::PID.load(std::sync::atomic::Ordering::Relaxed));
    }
    v["capture_workers"] = json!(crate::screen::WORKERS.load(std::sync::atomic::Ordering::Relaxed));
    v["held_frames"] = json!(a.core.sound.latest.lock().unwrap().is_some() as u8);
    v["cards"] = json!(0);
    if let Some(t) = a.talk.borrow().as_ref() {
        v["cards"] = json!(t.get_cards().row_count());
        v["gain"] = json!(t.get_cards().row_data(1).map(|x| x.gain));
        v["surface"] = json!(t.get_surface().size().width);
        v["talkmsg"] = json!(t.get_message().as_str());
    }
    v["stage"] = json!(u.get_stage());
    v["active"] = json!(win::active());
    v["transfer"] = json!(u.get_transfer().as_str());
    v["notified"] = json!(a.toast.window().is_visible());
    v["verified"] = json!(u.get_verified());
    v["relay"] = json!(u.get_relay().as_str());
    v["discovery"] = json!(u.get_discovery().as_str());
    v["problem"] = json!(u.get_problem().as_str());
    v["preview"] = json!(u.get_preview_id().as_str());
    v["pinned"] = json!(u.get_pinned());
    v["y"] = json!(u.get_scroll_pos());
    v["max"] = json!(u.get_scroll_max());
    v["status_text"] = json!(peer.sub.as_str());
    v["beep"] = json!(u.get_beep());
    v["local"] = json!(u.get_local());
    v["name"] = json!(u.get_me().as_str());
    v["badge"] = json!(peer.badge.as_str());
    v["diag"] = json!(u.get_diagnostic().as_str());
    if let Some(last) = db.history(&a.id(), 1, "")?.last() {
        v["last"] = json!([
            last.body.summary(),
            last.own,
            last.state,
            last.body.rev,
            last.body.quote
        ]);
    }
    Ok(v)
}
pub(super) fn driver(dir: PathBuf, a: Rc<Ui>) -> Timer {
    let timer = Timer::default();
    let q = dir.join("cmd.json");
    let res = dir.join("state.json");
    let tmp = dir.join("tmp.json");
    timer.start(TimerMode::Repeated, Duration::from_millis(40), move || {
        if let Ok(b) = fs::read(&q) {
            let Ok(cmd) = serde_json::from_slice::<Value>(&b) else {
                return;
            };
            let _ = fs::remove_file(&q);
            let result =
                run_action(&a, &dir, &cmd).unwrap_or_else(|e| json!({"failed":e.to_string()}));
            let _ = fs::write(&tmp, result.to_string());
            let _ = fs::rename(&tmp, &res);
        }
    });
    timer
}
