//! Secret Service adapter. Only the random item identifier is passed on argv.
use super::*;
use std::{
    io::Write,
    process::{Command, Stdio},
};
pub(super) fn wrap(src: &[u8], create: bool) -> Result<Zeroizing<Vec<u8>>> {
    let err = crate::i18n::t("cannot_open_secret_service_install_secret");
    let id = if create {
        random::<16>()
    } else {
        ensure!(
            src.len() == 120,
            crate::i18n::t("check_the_key_format_transfer_requires")
        );
        src[..16].try_into()?
    };
    let label = BASE32_NOPAD.encode(&id);
    let attrs = ["application", "org.peertalk.PeerTalk", "profile", &label];
    let key = if create {
        let key = Zeroizing::new(random::<32>());
        let mut child = Command::new("secret-tool")
            .args(["store", "--label=PeerTalk"])
            .args(attrs)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .context(err)?;
        let value = Zeroizing::new(BASE32_NOPAD.encode(&*key));
        let written = child.stdin.take().context(err)?.write_all(value.as_bytes());
        ensure!(child.wait()?.success(), err);
        written?;
        key
    } else {
        let out = Command::new("secret-tool")
            .arg("lookup")
            .args(attrs)
            .output()
            .context(err)?;
        let raw = Zeroizing::new(out.stdout);
        ensure!(out.status.success(), err);
        let bytes = Zeroizing::new(BASE32_NOPAD.decode(raw.trim_ascii()).context(err)?);
        Zeroizing::new(<[u8; 32]>::try_from(bytes.as_slice()).context(err)?)
    };
    if create {
        let mut b = id.to_vec();
        b.extend(seal(&key, &label, src)?);
        Ok(Zeroizing::new(b))
    } else {
        Ok(Zeroizing::new(open(&key, &label, &src[16..])?))
    }
}
