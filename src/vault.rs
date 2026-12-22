//! Local vault. A random data key and the Ed25519 seed are protected by the native credential store.
use anyhow::{Context, Result, bail, ensure};
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305,
    aead::{Aead, Payload},
};
use data_encoding::BASE32_NOPAD;
use iroh::{EndpointId, SecretKey};
use serde::{Deserialize, Serialize};
#[cfg(windows)]
use std::ptr;
use std::{fs, path::Path};
#[cfg(target_os = "linux")]
#[path = "platform/secret.rs"]
mod secret;
#[cfg(target_os = "android")]
use crate::android::wrap;
#[cfg(target_os = "linux")]
use secret::wrap;
#[cfg(windows)]
use windows_sys::Win32::{Foundation::LocalFree, Security::Cryptography::*};
use zeroize::{Zeroize, Zeroizing};

pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0; N];
    getrandom::fill(&mut b).expect("Windows RNG");
    b
}
pub fn uid() -> String {
    data_encoding::HEXLOWER.encode(&random::<16>())
}
pub fn display(id: EndpointId) -> String {
    let mut b = id.as_bytes().to_vec();
    b.extend_from_slice(&blake3::hash(id.as_bytes()).as_bytes()[..3]);
    format!(
        "PT-{}",
        BASE32_NOPAD
            .encode(&b)
            .as_bytes()
            .chunks(7)
            .map(|c| std::str::from_utf8(c).unwrap())
            .collect::<Vec<_>>()
            .join("-")
    )
}
// Keep the wire identity unchanged. Remove only formatting characters used by
// messengers, never map confusable letters, guess missing digits or skip checks.
pub fn parse(s: &str) -> Result<EndpointId> {
    ensure!(
        s.len() <= 4096,
        "Вставлено слишком много текста. Скопируйте только ID."
    );
    let cleaned: String = s
        .chars()
        .filter(|ch| {
            !ch.is_whitespace()
                && !matches!(*ch,
        '\u{ad}'|'\u{061c}'|'\u{200b}'..='\u{200f}'|'\u{202a}'..='\u{202e}'|
        '\u{2060}'|'\u{2066}'..='\u{2069}'|'\u{feff}')
        })
        .map(|ch| match ch {
            '\u{2010}'..='\u{2015}' | '\u{2212}' | '\u{fe63}' | '\u{ff0d}' => '-',
            c => c.to_ascii_uppercase(),
        })
        .collect();
    ensure!(!cleaned.is_empty(), "Вставьте полный ID собеседника.");
    ensure!(
        !cleaned.contains('…') && !cleaned.contains("..."),
        "Нужен полный ID. Попросите друга выбрать «Скопировать мой ID»."
    );
    let body = cleaned
        .strip_prefix("PT-")
        .context("ID должен начинаться с PT- латинскими буквами.")?;
    let code = body.replace('-', "");
    for (i, c) in code.chars().enumerate() {
        if !(c.is_ascii_uppercase() || ('2'..='7').contains(&c)) {
            let pos = i + 1;
            if matches!(c, '0' | '1' | '8' | '9') {
                bail!("Цифра {c} на позиции {pos} недопустима. В ID используются только цифры 2–7.")
            }
            if ('\u{0400}'..='\u{052f}').contains(&c) {
                bail!("Кириллица в позиции {pos}. Скопируйте ID с латинскими буквами.")
            }
            bail!("Недопустимый символ в позиции {pos} после PT-. Нужны A–Z и 2–7.");
        }
    }
    ensure!(
        code.len() == 56,
        "Нужен полный ID. После PT- нужно 56 символов без дефисов. Сейчас {}. Скопируйте ID целиком.",
        code.len()
    );
    let b = BASE32_NOPAD
        .decode(code.as_bytes())
        .context("Не удалось прочитать ID. Проверьте буквы и цифры.")?;
    ensure!(
        b.len() == 35 && blake3::hash(&b[..32]).as_bytes()[..3] == b[32..],
        "Контрольная сумма не совпала. Попросите собеседника скопировать ID заново."
    );
    EndpointId::from_bytes(b[..32].try_into()?)
        .map_err(|_| anyhow::anyhow!("Некорректный публичный ключ. Запросите новый ID."))
}
pub fn brief(id: &str) -> String {
    if id.starts_with("PT-") && id.len() == 66 && id.is_ascii() {
        format!("{}…{}", &id[..9], &id[62..])
    } else {
        String::new()
    }
}
pub fn fingerprint(id: EndpointId) -> String {
    data_encoding::HEXUPPER
        .encode(blake3::hash(id.as_bytes()).as_bytes())
        .as_bytes()
        .chunks(8)
        .map(|c| std::str::from_utf8(c).unwrap())
        .collect::<Vec<_>>()
        .join(" ")
}
#[cfg(windows)]
fn wrap(src: &[u8], protect: bool) -> Result<Zeroizing<Vec<u8>>> {
    let src = CRYPT_INTEGER_BLOB {
        cbData: src.len().try_into()?,
        pbData: src.as_ptr().cast_mut(),
    };
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    // Both API calls allocate the returned DATA_BLOB using LocalAlloc.
    unsafe {
        let ok = if protect {
            CryptProtectData(
                &src,
                ptr::null(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &src,
                ptr::null_mut(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            bail!("Windows не смогла открыть или защитить ключ профиля (DPAPI)")
        }
        let bytes = std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
        let value = Zeroizing::new(bytes.to_vec());
        bytes.zeroize();
        LocalFree(out.pbData.cast());
        Ok(value)
    }
}
pub struct Keys {
    pub secret: SecretKey,
    pub key: Zeroizing<[u8; 32]>,
}
impl Keys {
    pub fn load(dir: &Path) -> Result<Self> {
        let path = dir.join("keys.dpapi");
        if !path.try_exists()? {
            ensure!(
                !dir.join("peertalk.db").try_exists()?
                    && !dir.join("keys.new").try_exists()?
                    && path.symlink_metadata().is_err(),
                "Отсутствует ключ существующей базы. Верните исходный ключ и папку данных или восстановите ID из .ptbackup в отдельном профиле."
            );
            Self::create(dir, &random())?;
        }
        Self::existing(dir)
    }
    pub fn existing(dir: &Path) -> Result<Self> {
        let raw=fs::read(dir.join("keys.dpapi")).context("Не удалось прочитать ключ. Проверьте права доступа или восстановите профиль из .ptbackup.")?;
        #[cfg(target_os = "linux")]
        let hint = "Не удалось открыть ключ. Проверьте secret-tool, разблокируйте связку ключей или восстановите ID из .ptbackup.";
        #[cfg(not(target_os = "linux"))]
        let hint = "Не удалось открыть ключ. Проверьте системное хранилище и учётную запись или восстановите ID из .ptbackup.";
        let data = wrap(&raw, false).context(hint)?;
        ensure!(data.len() == 64, "Повреждён ключ профиля");
        Ok(Self {
            secret: SecretKey::from_bytes(data[..32].try_into()?),
            key: Zeroizing::new(data[32..].try_into()?),
        })
    }
    pub fn create(dir: &Path, seed: &[u8; 32]) -> Result<()> {
        let mut b = Zeroizing::new(seed.to_vec());
        b.extend_from_slice(&random::<32>());
        let tmp = dir.join("keys.new");
        ensure!(
            !dir.join("keys.dpapi").try_exists()? && !dir.join("peertalk.db").try_exists()?,
            "Нельзя заменить ключ профиля"
        );
        let data = wrap(&b, true)?;
        use std::io::Write;
        let mut f = fs::File::create_new(&tmp)?;
        f.write_all(&data)?;
        f.sync_all()?;
        drop(f);
        fs::rename(tmp, dir.join("keys.dpapi"))?;
        Ok(())
    }
}
pub fn seal(key: &[u8; 32], aad: &str, data: &[u8]) -> Result<Vec<u8>> {
    let n = random::<24>();
    let mut v = n.to_vec();
    v.extend(
        XChaCha20Poly1305::new(key.into())
            .encrypt(
                (&n).into(),
                Payload {
                    msg: data,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| anyhow::anyhow!("Ошибка шифрования"))?,
    );
    Ok(v)
}
pub fn open(key: &[u8; 32], aad: &str, data: &[u8]) -> Result<Vec<u8>> {
    ensure!(data.len() >= 40, "Повреждённая запись");
    XChaCha20Poly1305::new(key.into())
        .decrypt(
            data[..24].into(),
            Payload {
                msg: &data[24..],
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| anyhow::anyhow!("Неверный пароль или данные повреждены"))
}
#[derive(Serialize, Deserialize)]
pub struct Backup {
    pub seed: [u8; 32],
    pub name: String,
    pub avatar: String,
}
impl Drop for Backup {
    fn drop(&mut self) {
        self.seed.zeroize()
    }
}
fn derive(pass: &str, salt: &[u8]) -> Result<Zeroizing<[u8; 32]>> {
    ensure!(
        pass.chars().count() >= 12,
        "Для копии нужно не менее 12 символов"
    );
    let mut key = Zeroizing::new([0u8; 32]);
    let params = argon2::Params::new(65536, 3, 1, None).unwrap();
    argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
        .hash_password_into(pass.as_bytes(), salt, &mut key[..])
        .map_err(|_| anyhow::anyhow!("Ошибка Argon2id"))?;
    Ok(key)
}
impl Backup {
    pub fn export(&self, pass: &str) -> Result<Vec<u8>> {
        let salt = random::<16>();
        let mut b = b"PTBK01".to_vec();
        b.extend(salt);
        b.extend(seal(
            &*derive(pass, &salt)?,
            "PTBK01",
            &Zeroizing::new(serde_json::to_vec(self)?),
        )?);
        Ok(b)
    }
    pub fn import(data: &[u8], pass: &str) -> Result<Self> {
        ensure!(
            (62..=100000).contains(&data.len()) && data.starts_with(b"PTBK01"),
            "Неверный формат копии"
        );
        let raw = Zeroizing::new(open(&*derive(pass, &data[6..22])?, "PTBK01", &data[22..])?);
        Ok(serde_json::from_slice(&raw)?)
    }
}

// Invitations are short-lived route hints. The authenticated transport still pins the ID.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Routes {
    pub until: i64,
    pub udp: Vec<std::net::SocketAddr>,
    pub tcp: Vec<std::net::SocketAddr>,
}
impl Routes {
    pub fn fresh(&self) -> bool {
        self.until > chrono::Utc::now().timestamp()
    }
    pub fn allowed(a: &std::net::SocketAddr) -> bool {
        !a.ip().is_unspecified()
            && !a.ip().is_multicast()
            && !a.ip().is_loopback()
            && a.port() >= 1024
            && match a {
                std::net::SocketAddr::V4(v) => !v.ip().is_broadcast() && !v.ip().is_link_local(),
                std::net::SocketAddr::V6(v) => {
                    !v.ip().is_unicast_link_local()
                        && v.scope_id() == 0
                        && v.ip().to_ipv4_mapped().is_none()
                }
            }
    }
}
pub fn invitation(key: &SecretKey, r: Routes) -> Result<String> {
    ensure!(
        !r.udp.is_empty() || !r.tcp.is_empty(),
        "Маршруты ещё не найдены. Попробуйте через несколько секунд."
    );
    let raw = serde_json::to_vec(&("PeerTalk/invite/2", display(key.public()), r))?;
    let b64 = &data_encoding::BASE64URL_NOPAD;
    Ok(format!(
        "PTI2.{}.{}",
        b64.encode(&raw),
        b64.encode(&key.sign(&raw).to_bytes())
    ))
}
pub fn decode_target(text: &str) -> Result<(EndpointId, Option<Routes>)> {
    ensure!(
        text.len() <= 4096,
        "Вставлено слишком много текста. Скопируйте только ID или приглашение."
    );
    let compact: String = text
        .chars()
        .filter(|c| {
            !c.is_whitespace() && !matches!(c, '\u{200b}'..='\u{200f}' | '\u{feff}' | '\u{2060}')
        })
        .collect();
    let Some(body) = compact.strip_prefix("PTI2.") else {
        return Ok((parse(text)?, None));
    };
    let err = "Приглашение повреждено. Попросите новое.";
    let (data, sig) = body.split_once('.').context(err)?;
    let raw = data_encoding::BASE64URL_NOPAD
        .decode(data.as_bytes())
        .context(err)?;
    let sig = data_encoding::BASE64URL_NOPAD
        .decode(sig.as_bytes())
        .context(err)?;
    let (kind, id, r): (String, String, Routes) = serde_json::from_slice(&raw).context(err)?;
    let key = parse(&id)?;
    ensure!(
        kind == "PeerTalk/invite/2"
            && r.udp.len() <= 8
            && r.tcp.len() <= 8
            && r.udp.iter().chain(r.tcp.iter()).all(Routes::allowed)
            && !(r.udp.is_empty() && r.tcp.is_empty()),
        err
    );
    key.verify(
        &raw,
        &iroh::Signature::from_bytes(sig.as_slice().try_into().context(err)?),
    )
    .context("Подпись приглашения неверна. Запросите новое приглашение.")?;
    ensure!(
        r.fresh() && r.until <= chrono::Utc::now().timestamp() + 3900,
        "Приглашение просрочено. Проверьте часы или запросите новое."
    );
    Ok((key, Some(r)))
}
