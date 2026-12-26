//! Register seven explicit chords. Only the assigned PTT key is polled on release.
use crate::{
    net::{Event, Shared},
    sound::Options,
};
use anyhow::{Result, bail, ensure};
use std::{
    ptr::null_mut,
    sync::{Arc, Mutex, atomic::Ordering::Relaxed},
};
use windows_sys::Win32::{
    System::Threading::GetCurrentThreadId,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
fn parse(key: &str) -> Result<(u32, u32)> {
    let upper = key.to_ascii_uppercase();
    let mut fields = upper.split('+').map(str::trim).collect::<Vec<_>>();
    let k = fields.pop().unwrap_or("");
    let mut mods = 0;
    for part in fields {
        mods |= match part {
            "CTRL" => MOD_CONTROL,
            "ALT" => MOD_ALT,
            "SHIFT" => MOD_SHIFT,
            _ => bail!(crate::i18n::t("use_ctrl_shift_or_alt")),
        }
    }
    let vk = if k.len() == 1 && k.as_bytes()[0].is_ascii_alphanumeric() && mods != 0 {
        k.as_bytes()[0] as u32
    } else if let Some(i) = k
        .strip_prefix('F')
        .and_then(|x| x.parse::<u32>().ok())
        .filter(|v| (1..=11).contains(v))
    {
        111 + i
    } else {
        bail!(crate::i18n::t("use_f1_f11_or_a_letter"))
    };
    ensure!(
        !(vk == 115 && mods == MOD_ALT),
        crate::i18n::t("windows_uses_alt_f4")
    );
    Ok((mods | MOD_NOREPEAT, vk))
}
type Map = Vec<(u32, u32)>;
pub fn validate(o: &Options) -> Result<Map> {
    let mut v = Vec::new();
    for key in &o.keys {
        let item = parse(key)?;
        ensure!(
            !v.contains(&item),
            crate::i18n::t("shortcuts_must_be_unique")
        );
        v.push(item);
    }
    Ok(v)
}
pub struct Keys {
    tid: u32,
    map: Arc<Mutex<Map>>,
    last: Map,
}
impl Keys {
    pub fn start(c: Shared) -> Result<Self> {
        let (tx, rx) = std::sync::mpsc::channel();
        let map = Arc::new(Mutex::new(Map::new()));
        let m = map.clone();
        std::thread::Builder::new()
            .name("hotkeys".into())
            .spawn(move || unsafe {
                let mut msg = std::mem::zeroed();
                PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE);
                let _ = tx.send(GetCurrentThreadId());
                let mut bound = Map::new();
                while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                    if msg.message == WM_APP {
                        for i in 0..bound.len() {
                            UnregisterHotKey(null_mut(), 100 + i as i32);
                        }
                        c.sound.ptt.store(false, Relaxed);
                        bound = m.lock().unwrap().clone();
                        for (i, (mods, vk)) in bound.iter().enumerate() {
                            if *vk != 0
                                && RegisterHotKey(null_mut(), 100 + i as i32, *mods, *vk) == 0
                            {
                                let key = c.db().profile.audio.keys[i].clone();
                                c.notice(tf!("another_app_uses_key", key));
                            }
                        }
                    } else if msg.message == WM_HOTKEY && (100..107).contains(&msg.wParam) {
                        let i = msg.wParam - 100;
                        if i == 2 {
                            if c.sound.info().is_some_and(|v| v.1 == 3) {
                                c.sound.ptt.store(true, Relaxed);
                            }
                        } else {
                            (c.emit)(Event::Shortcut(i));
                        }
                    }
                }
            })?;
        Ok(Self {
            tid: rx.recv()?,
            map,
            last: vec![],
        })
    }
    pub fn tick(&mut self, c: &Shared, o: &Options, stage: i32) {
        let mut process = 0;
        unsafe {
            GetWindowThreadProcessId(GetForegroundWindow(), &mut process);
        }
        let mut v = if o.global || process == std::process::id() {
            validate(o).unwrap_or_default()
        } else {
            vec![]
        };
        for (i, (_, vk)) in v.iter_mut().enumerate() {
            let used = match i {
                2 => stage == 3 && o.push,
                3 => stage == 2,
                4 => stage != 0,
                5 => true,
                6 => c.sound.sharing.load(Relaxed),
                _ => stage == 3,
            };
            if !used {
                *vk = 0
            }
        }
        if v != self.last {
            self.last = v.clone();
            *self.map.lock().unwrap() = v;
            unsafe {
                PostThreadMessageW(self.tid, WM_APP, 0, 0);
            }
        }
        if c.sound.ptt.load(Relaxed) {
            let held = self.last.get(2).is_some_and(|(mods, key)| unsafe {
                *key != 0
                    && GetAsyncKeyState(*key as i32) < 0
                    && [
                        (MOD_CONTROL, VK_CONTROL),
                        (MOD_SHIFT, VK_SHIFT),
                        (MOD_ALT, VK_MENU),
                    ]
                    .iter()
                    .all(|(m, k)| *mods & m == 0 || GetAsyncKeyState(*k as i32) < 0)
            });
            if !held {
                c.sound.ptt.store(false, Relaxed);
            }
        }
    }
}
impl Drop for Keys {
    fn drop(&mut self) {
        unsafe {
            PostThreadMessageW(self.tid, WM_QUIT, 0, 0);
        }
    }
}
#[test]
fn conflicts() {
    let mut o = Options::default();
    assert!(validate(&o).is_ok());
    o.keys[2] = o.keys[1].clone();
    assert!(validate(&o).is_err());
    assert!(parse("X").is_err());
}
