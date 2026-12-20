//! Test driver compiled only with ui-audit. Uses a fresh test profile.
use super::*;
use serde_json::{Value, json};
use slint::{
    LogicalPosition, LogicalSize, Model,
    platform::PointerEventButton as Button,
    platform::{Key, WindowEvent as E},
};
use std::io::Read;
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
        "snap" => {
            ensure!(
                s.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-'),
                "invalid"
            );
            let b = w.take_snapshot()?;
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
        "state" => (),
        _ => bail!("unknown test action"),
    }
    let peer = u.get_peer();
    let db = a.core.db();
    let n = db.contacts.len();
    let mut v = json!({"panel":u.get_panel().as_str(),"idlen":u.get_code().len(),"valid":parse(u.get_code().as_str()).is_ok(),"same":parse(u.get_code().as_str()).ok()==Some(db.id()),"mine":fingerprint(db.id())[..8].to_string(),"parsed":parse(u.get_code().as_str()).ok().map(|k|fingerprint(k)[..8].to_string()),"online":peer.online,"status":peer.status,"peers":n,"shown":u.get_people().row_count(),"messages":u.get_lines().row_count(),"draft":u.get_draft().as_str(),"network":u.get_network().as_str(),"note":u.get_note().as_str(),"lookup":u.get_lookup().as_str(),"nick":u.get_nick().as_str(),"needle":u.get_needle().as_str(),"visible":w.is_visible(),"size":[w.size().width,w.size().height,w.scale_factor()]});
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
