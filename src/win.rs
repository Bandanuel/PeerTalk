use anyhow::{Result, ensure};
use std::{
    ffi::OsStr,
    os::windows::ffi::OsStrExt,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{System::Registry::*, UI::WindowsAndMessaging::*};
fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain([0]).collect()
}
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub fn active() -> bool {
    unsafe {
        let mut id = 0;
        let hwnd = GetForegroundWindow();
        GetWindowThreadProcessId(hwnd, &mut id);
        if id != std::process::id() {
            return false;
        }
        // A notification, file picker or confirmation dialog is not the active chat.
        let mut title = [0u16; 32];
        let count = GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32);
        count > 0
            && title[..count as usize]
                .iter()
                .copied()
                .eq("PeerTalk".encode_utf16())
    }
}
pub fn startup() -> bool {
    unsafe {
        let mut len = 0;
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(RUN).as_ptr(),
            wide("PeerTalk").as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            null_mut(),
            &mut len,
        ) == 0
    }
}
pub fn set_startup(enable: bool) -> Result<()> {
    if startup() == enable {
        return Ok(());
    }
    let data = wide(&format!("\"{}\"", std::env::current_exe()?.display()));
    let name = wide("PeerTalk");
    let mut key = null_mut();
    unsafe {
        ensure!(
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                wide(RUN).as_ptr(),
                0,
                null(),
                0,
                KEY_SET_VALUE,
                null(),
                &mut key,
                null_mut()
            ) == 0,
            "Нет доступа к автозапуску"
        );
        let status = if enable {
            RegSetValueExW(
                key,
                name.as_ptr(),
                0,
                REG_SZ,
                data.as_ptr().cast(),
                (data.len() * 2) as u32,
            )
        } else {
            RegDeleteValueW(key, name.as_ptr())
        };
        RegCloseKey(key);
        ensure!(status == 0, "Не удалось изменить автозапуск");
    }
    Ok(())
}
#[link(name = "user32")]
unsafe extern "system" {
    fn MessageBeep(t: u32) -> i32;
}
pub fn beep() {
    unsafe {
        MessageBeep(MB_ICONINFORMATION);
    }
}
