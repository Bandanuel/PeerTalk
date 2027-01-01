//! The root is stable across upgrades. Only an explicit action changes "current".
use super::{Db, Profile, valid_uid};
use crate::vault::{Backup, Keys, display, uid};
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

fn missing() -> &'static str {
    crate::i18n::t("profile_unavailable_check_keys_and_system")
}
fn valid(tag: &str) -> bool {
    tag == "default" || valid_uid(tag)
}
fn directory(root: &Path, tag: &str) -> Result<PathBuf> {
    ensure!(valid(tag), crate::i18n::t("invalid_profile_reference"));
    let dir = root.join(tag);
    ensure!(
        dir.symlink_metadata()
            .is_ok_and(|m| m.is_dir() && !m.is_symlink())
            && dir.join("keys.dpapi").is_file(),
        missing()
    );
    Ok(dir)
}
pub fn active(root: &Path) -> Result<PathBuf> {
    let marker = root.join("current");
    if marker.try_exists().context(missing())? {
        return directory(root, &fs::read_to_string(marker).context(missing())?);
    }
    let dir = root.join("default");
    if !dir.try_exists().context(missing())? && root.is_dir() {
        ensure!(
            !fs::read_dir(root)?
                .flatten()
                .any(|e| valid_uid(&e.file_name().to_string_lossy()) && e.path().is_dir()),
            missing()
        );
    }
    Ok(dir)
}
pub fn choices(root: &Path) -> Result<Vec<(String, String)>> {
    let mut items = vec![];
    for e in fs::read_dir(root)? {
        let tag = e?.file_name().to_string_lossy().into_owned();
        let Ok(dir) = directory(root, &tag) else {
            continue;
        };
        if !dir.join("peertalk.db").is_file() {
            continue;
        }
        // No side effects: enumerating a folder must never create a key.
        let Ok(k) = Keys::existing(&dir) else {
            continue;
        };
        let id = display(k.secret.public());
        let name = if tag == "default" {
            crate::i18n::t("first_profile")
        } else {
            crate::i18n::t("profile")
        };
        items.push((
            tag,
            format!("{name} · {}…{}", &id[..10], &id[id.len() - 7..]),
        ));
    }
    items.sort_by_key(|(t, _)| (t != "default", t.clone()));
    Ok(items)
}
pub(super) fn activate(root: &Path, tag: &str) -> Result<()> {
    let tmp = root.join(format!("next-{}", uid()));
    let mut f = fs::File::create_new(&tmp)?;
    f.write_all(tag.as_bytes())?;
    f.sync_all()?;
    drop(f);
    fs::rename(tmp, root.join("current")).context(crate::i18n::t("cannot_switch_profile"))?;
    Ok(())
}
pub fn switch(root: &Path, tag: &str) -> Result<()> {
    let dir = directory(root, tag)?;
    ensure!(dir.join("peertalk.db").is_file(), missing());
    // Check exclusive access and database/key pairing before committing the marker.
    let _db = Db::load(&dir)?;
    activate(root, tag)
}
pub fn create(root: &Path, backup: Option<&Backup>) -> Result<()> {
    fs::create_dir_all(root)?;
    let tag = uid();
    let dir = root.join(&tag);
    fs::create_dir(&dir)?;
    if let Some(b) = backup {
        Keys::create(&dir, &b.seed)?;
    }
    let mut db = Db::open_profile(&dir, backup.is_some())?;
    if let Some(b) = backup {
        db.configure(Profile {
            name: b.name.clone(),
            avatar: b.avatar.clone(),
            ..Default::default()
        })?;
    }
    activate(root, &tag)
}
