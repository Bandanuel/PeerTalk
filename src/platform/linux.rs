use anyhow::{Context, Result, ensure};
use std::{
    env, fs,
    path::PathBuf,
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering::Relaxed},
};
pub static FOCUSED: AtomicBool = AtomicBool::new(false);
pub fn active() -> bool {
    FOCUSED.load(Relaxed)
}
fn xdg(name: &str, fallback: &str) -> Result<PathBuf> {
    if let Some(dir) = env::var_os(name)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        return Ok(dir);
    }
    Ok(PathBuf::from(env::var_os("HOME").context("HOME")?).join(fallback))
}
pub fn data() -> Result<PathBuf> {
    Ok(xdg("XDG_DATA_HOME", ".local/share")?.join("peertalk"))
}
fn desktop() -> Result<PathBuf> {
    Ok(xdg("XDG_CONFIG_HOME", ".config")?.join("autostart/org.peertalk.PeerTalk.desktop"))
}
pub fn startup() -> bool {
    desktop().is_ok_and(|p| p.exists())
}
pub fn set_startup(on: bool) -> Result<()> {
    let p = desktop()?;
    if !on {
        if p.exists() {
            fs::remove_file(p)?
        }
        return Ok(());
    }
    let exe = env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .unwrap_or(env::current_exe()?);
    let path = exe.to_str().context(crate::i18n::t("program_path"))?;
    ensure!(
        exe.is_absolute() && !path.contains(['\n', '\r', '"', '\\', '$', '\x60', '%']),
        crate::i18n::t("startup_path")
    );
    fs::create_dir_all(p.parent().unwrap())?;
    fs::write(
        p,
        format!(
            "[Desktop Entry]\nType=Application\nName=PeerTalk\nExec=\"{path}\"\nIcon=peertalk\n"
        ),
    )?;
    Ok(())
}
pub fn notify(text: &str) {
    let text = text.to_string();
    std::thread::spawn(move || {
        let _ = Command::new("notify-send")
            .args(["-a", "PeerTalk", "--", "PeerTalk", &text])
            .status();
    });
}
pub fn message(s: &str) {
    eprintln!("{s}");
    let _ = Command::new("zenity")
        .args(["--error", "--title=PeerTalk", "--no-markup", "--text", s])
        .status();
}
pub struct FileDialog(String);
impl FileDialog {
    pub fn new() -> Self {
        Self(String::new())
    }
    pub fn add_filter(self, _: &str, _: &[&str]) -> Self {
        self
    }
    pub fn set_file_name(mut self, n: impl AsRef<str>) -> Self {
        self.0 = std::path::Path::new(n.as_ref())
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        self
    }
    pub fn pick_file(self) -> Option<PathBuf> {
        self.show(false)
    }
    pub fn save_file(self) -> Option<PathBuf> {
        self.show(true)
    }
    fn show(self, save: bool) -> Option<PathBuf> {
        let mut d = Command::new("zenity");
        d.args(["--file-selection", "--title=PeerTalk"]);
        if save {
            d.arg("--save").arg(format!("--filename={}", self.0));
        }
        let out = d
            .stdin(Stdio::null())
            .output()
            .or_else(|_| {
                Command::new("kdialog")
                    .args([
                        if save {
                            "--getsavefilename"
                        } else {
                            "--getopenfilename"
                        },
                        &format!("./{}", self.0),
                    ])
                    .output()
            })
            .ok()?;
        let path = PathBuf::from(String::from_utf8(out.stdout).ok()?.trim_end_matches('\n'));
        (out.status.success() && path.is_absolute()).then_some(path)
    }
}
pub fn has_tray() -> bool {
    Command::new("gdbus")
        .args([
            "call",
            "--session",
            "--dest",
            "org.freedesktop.DBus",
            "--object-path",
            "/org/freedesktop/DBus",
            "--method",
            "org.freedesktop.DBus.NameHasOwner",
            "org.kde.StatusNotifierWatcher",
        ])
        .output()
        .is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).contains("true"))
}
