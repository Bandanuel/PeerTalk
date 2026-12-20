//! Local vault. A random data key and the Ed25519 seed are protected by user-scope DPAPI.
use anyhow::{Context, Result, bail, ensure};
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305,
    aead::{Aead, Payload},
};
use data_encoding::BASE32_NOPAD;
use iroh::{EndpointId, SecretKey};
use serde::{Deserialize, Serialize};
use std::{fs, path::Path, ptr};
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
        "Это сокращённый ID. Попросите собеседника нажать «Скопировать ID»."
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
        "После PT- нужно 56 символов без дефисов. Сейчас {}. Скопируйте ID целиком.",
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
pub fn fingerprint(id: EndpointId) -> String {
    data_encoding::HEXUPPER
        .encode(blake3::hash(id.as_bytes()).as_bytes())
        .as_bytes()
        .chunks(8)
        .map(|c| std::str::from_utf8(c).unwrap())
        .collect::<Vec<_>>()
        .join(" ")
}
fn dpapi(src: &[u8], protect: bool) -> Result<Zeroizing<Vec<u8>>> {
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
                !dir.join("peertalk.db").exists(),
                "Отсутствует ключ существующей базы"
            );
            Self::create(dir, &random())?;
        }
        let data = dpapi(&fs::read(path)?, false)?;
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
        fs::write(&tmp, dpapi(&b, true)?.as_slice())?;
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
