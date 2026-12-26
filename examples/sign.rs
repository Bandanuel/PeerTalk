//! Release engineering tool, never compiled into the app.
//! sign init KEY_DIR or sign publish KEY_DIR DISTRIBUTION_DIR
#![allow(dead_code)]
#[macro_use]
#[path = "../src/i18n.rs"]
mod i18n;
#[path = "../src/vault.rs"]
mod vault;
use anyhow::{Result, ensure};
use std::{fs, path::PathBuf};
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().collect();
    let dir = PathBuf::from(&args[2]);
    if args[1] == "init" {
        fs::create_dir(&dir)?;
    }
    ensure!(
        args[1] == "init" || dir.join("keys.dpapi").is_file(),
        "Missing signing key"
    );
    let secret = vault::Keys::load(&dir)?.secret;
    let pk = vault::display(secret.public());
    let pin = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/release.pub");
    if args[1] == "init" {
        ensure!(!pin.exists(), "Existing public key");
        fs::write(pin, pk)?;
        return Ok(());
    }
    ensure!(
        args[1] == "publish" && fs::read_to_string(pin)?.trim() == pk,
        "Unexpected signing key"
    );
    let out = PathBuf::from(&args[3]);
    let mut names = vec!["PeerTalk.exe", "PeerTalk-Setup.exe", "PeerTalk-Source.zip"];
    for extra in [
        "PeerTalk-x86_64.AppImage",
        "peertalk_0.5.0~beta.1_amd64.deb",
        "PeerTalk-ARM64-test.apk",
    ] {
        if out.join(extra).is_file() {
            names.push(extra)
        }
    }
    for name in names {
        let digest = blake3::hash(&fs::read(out.join(name))?);
        let payload = format!(
            "PeerTalk/release/1\n{}\n{name}\n{digest}\n",
            env!("CARGO_PKG_VERSION")
        );
        let sig = secret.sign(payload.as_bytes());
        secret.public().verify(payload.as_bytes(), &sig)?;
        fs::write(
            out.join(format!("{name}.sig")),
            format!(
                "{}{}",
                payload,
                data_encoding::BASE64.encode(&sig.to_bytes())
            ),
        )?;
    }
    Ok(())
}
