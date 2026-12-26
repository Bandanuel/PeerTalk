use crate::{
    net::{Event, Shared},
    sound::Options,
};
use anyhow::{Result, ensure};
use slint::winit_030::winit::{
    event::WindowEvent,
    keyboard::{ModifiersState, PhysicalKey},
};
use std::sync::atomic::Ordering::Relaxed;
pub fn validate(o: &Options) -> Result<()> {
    ensure!(
        !o.global,
        crate::i18n::t("linux_shortcuts_work_while_the_window")
    );
    let mut keys = std::collections::HashSet::new();
    for s in &o.keys {
        let chord = s.to_uppercase();
        let mut parts = chord.split('+').collect::<Vec<_>>();
        let k = parts.pop().unwrap_or_default();
        ensure!(
            parts.iter().all(|m| matches!(*m, "CTRL" | "ALT" | "SHIFT"))
                && (k
                    .strip_prefix('F')
                    .and_then(|s| s.parse::<u8>().ok())
                    .is_some_and(|n| (1..=11).contains(&n))
                    || (!parts.is_empty()
                        && k.len() == 1
                        && k.as_bytes()[0].is_ascii_alphanumeric())),
            crate::i18n::t("use_f1_f11_or_a_letter_2")
        );
        ensure!(
            keys.insert(chord),
            crate::i18n::t("shortcuts_must_be_unique")
        );
    }
    Ok(())
}
#[derive(Default)]
pub struct Keys {
    mods: ModifiersState,
    held: Option<PhysicalKey>,
}
impl Keys {
    pub fn handle(&mut self, c: &Shared, event: &WindowEvent) -> bool {
        match event {
            WindowEvent::Focused(on) => {
                crate::win::FOCUSED.store(*on, Relaxed);
                if !on {
                    self.held = None;
                    c.sound.ptt.store(false, Relaxed);
                    self.mods = ModifiersState::default()
                }
            }
            WindowEvent::ModifiersChanged(m) => self.mods = m.state(),
            WindowEvent::KeyboardInput { event, .. } => {
                if !event.state.is_pressed() {
                    if self.held == Some(event.physical_key) {
                        self.held = None;
                        c.sound.ptt.store(false, Relaxed)
                    }
                    return false;
                }
                if event.repeat {
                    return false;
                }
                let PhysicalKey::Code(code) = event.physical_key else {
                    return false;
                };
                let key = format!("{code:?}");
                let mut chord = String::new();
                if self.mods.control_key() {
                    chord.push_str("CTRL+")
                }
                if self.mods.alt_key() {
                    chord.push_str("ALT+")
                }
                if self.mods.shift_key() {
                    chord.push_str("SHIFT+")
                }
                chord.push_str(key.trim_start_matches("Key").trim_start_matches("Digit"));
                let o = c.db().profile.audio.clone();
                if let Some(i) = o.keys.iter().position(|s| s.eq_ignore_ascii_case(&chord)) {
                    let stage = c.sound.info().map_or(0, |(_, n, _)| n);
                    if i == 2 && stage == 3 && o.push {
                        self.held = Some(event.physical_key);
                        c.sound.ptt.store(true, Relaxed);
                        return true;
                    }
                    if match i {
                        0 | 1 => stage == 3,
                        3 => stage == 2,
                        4 => stage != 0,
                        5 => true,
                        6 => c.sound.sharing.load(Relaxed),
                        _ => false,
                    } {
                        (c.emit)(Event::Shortcut(i));
                        return true;
                    }
                }
            }
            _ => (),
        }
        false
    }
}
