//! Printable aliases never replace the public key on disk or on the wire.
use super::*;
use data_encoding::BASE64URL_NOPAD as B64;
use std::net::{IpAddr, SocketAddr};

const ADD: &str = "peertalk://add/";
const JOIN: &str = "peertalk://join/";
const CONTEXT: &[u8] = b"PeerTalk/routes/1\0";

pub fn link(id: EndpointId) -> String {
    let mut value = id.as_bytes().to_vec();
    value.extend_from_slice(&blake3::hash(id.as_bytes()).as_bytes()[..3]);
    format!("{ADD}{}", B64.encode(&value))
}
// 80-bit locator in a small LAN discovery set. It is never accepted as an identity.
pub fn nearby_code(id: EndpointId) -> String {
    let digest = blake3::derive_key("PeerTalk nearby locator v1", id.as_bytes());
    let code = BASE32_NOPAD.encode(&digest[..10]);
    format!(
        "{}-{}-{}-{}",
        &code[..4],
        &code[4..8],
        &code[8..12],
        &code[12..]
    )
}
pub fn as_code(s: &str) -> Option<String> {
    if s.len() > 64 || !s.is_ascii() {
        return None;
    }
    let raw: String = s
        .bytes()
        .filter(|c| *c != b'-' && !c.is_ascii_whitespace())
        .map(|x| x.to_ascii_uppercase() as char)
        .collect();
    if raw.len() != 16 || BASE32_NOPAD.decode(raw.as_bytes()).is_err() {
        return None;
    }
    Some(format!(
        "{}-{}-{}-{}",
        &raw[..4],
        &raw[4..8],
        &raw[8..12],
        &raw[12..]
    ))
}

// QR contains only the public ID. Four modules of quiet zone on each edge.
pub fn qr(id: EndpointId) -> Result<(usize, Vec<u8>)> {
    use qrcodegen::{QrCode, QrCodeEcc};
    let q = QrCode::encode_text(&link(id), QrCodeEcc::Medium)
        .map_err(|_| anyhow::anyhow!(crate::i18n::t("id_unavailable")))?;
    let side = q.size() + 8;
    let mut pixels = Vec::with_capacity((side * side) as usize);
    for y in -4..side - 4 {
        for x in -4..side - 4 {
            pixels.push(if q.get_module(x, y) { 0 } else { 255 });
        }
    }
    Ok((side as usize, pixels))
}

// Only built-in relay destinations, never a URL supplied by an invitation.
pub fn relay(code: u8) -> Option<iroh::RelayUrl> {
    use iroh::defaults::prod::*;
    Some(match code {
        1 => default_eu_relay().url,
        2 => default_na_east_relay().url,
        3 => default_na_west_relay().url,
        4 => default_ap_relay().url,
        _ => return None,
    })
}
pub fn relay_code(url: &iroh::RelayUrl) -> u8 {
    (1..=4)
        .find(|i| relay(*i).as_ref() == Some(url))
        .unwrap_or(0)
}

// Versioned signed ticket: domain, full key, expiry, relay, UDP and TCP vectors.
// Address families are explicit; no DNS names or unbounded lengths.
pub fn route_link(key: &SecretKey, r: &Routes, via: u8) -> Result<String> {
    ensure!(
        (via == 0 || relay(via).is_some()) && (via != 0 || !r.udp.is_empty() || !r.tcp.is_empty()),
        crate::i18n::t("no_routes_yet_try_again_in")
    );
    let mut raw = CONTEXT.to_vec();
    raw.extend_from_slice(key.public().as_bytes());
    raw.extend_from_slice(&r.until.to_be_bytes());
    raw.push(via);
    for entries in [&r.udp, &r.tcp] {
        ensure!(
            entries.len() <= 8 && entries.iter().all(Routes::allowed),
            crate::i18n::t("invalid_invitation")
        );
        raw.push(entries.len() as u8);
        for a in entries {
            match a.ip() {
                IpAddr::V4(v) => {
                    raw.push(4);
                    raw.extend(v.octets());
                }
                IpAddr::V6(v) => {
                    raw.push(6);
                    raw.extend(v.octets());
                }
            }
            raw.extend(a.port().to_be_bytes());
        }
    }
    let sig = key.sign(&raw);
    raw.extend_from_slice(&sig.to_bytes());
    Ok(format!("{JOIN}{}", B64.encode(&raw[CONTEXT.len()..])))
}

fn take<const N: usize>(input: &mut &[u8]) -> Result<[u8; N]> {
    let (value, tail) = input
        .split_first_chunk::<N>()
        .context(crate::i18n::t("invalid_invitation"))?;
    *input = tail;
    Ok(*value)
}
fn read_sockets(input: &mut &[u8]) -> Result<Vec<SocketAddr>> {
    let err = crate::i18n::t("invalid_invitation");
    let [n] = take(input)?;
    ensure!(n <= 8, err);
    let mut list = Vec::with_capacity(n as usize);
    for _ in 0..n {
        let ip = match take::<1>(input)?[0] {
            4 => IpAddr::from(take::<4>(input)?),
            6 => IpAddr::from(take::<16>(input)?),
            _ => bail!(err),
        };
        let a = SocketAddr::new(ip, u16::from_be_bytes(take(input)?));
        ensure!(Routes::allowed(&a) && !list.contains(&a), err);
        list.push(a);
    }
    Ok(list)
}
pub fn decode(text: &str) -> Result<(EndpointId, Option<Routes>, u8)> {
    ensure!(
        text.len() <= 4096,
        crate::i18n::t("too_much_text_copy_only_the_2")
    );
    let err = crate::i18n::t("invalid_invitation");
    let text = text.trim();
    if let Some(data) = text.strip_prefix(ADD) {
        let raw = B64.decode(data.as_bytes()).context(err)?;
        ensure!(
            raw.len() == 35 && blake3::hash(&raw[..32]).as_bytes()[..3] == raw[32..],
            err
        );
        return Ok((
            EndpointId::from_bytes(raw[..32].try_into()?).context(err)?,
            None,
            0,
        ));
    }
    let Some(data) = text.strip_prefix(JOIN) else {
        let (key, hints) = decode_target(text)?;
        return Ok((key, hints, 0));
    };
    let bytes = B64.decode(data.as_bytes()).context(err)?;
    ensure!((107..=411).contains(&bytes.len()), err);
    let (body, sig) = bytes.split_at(bytes.len() - 64);
    let mut input = body;
    let key = EndpointId::from_bytes(&take(&mut input)?).context(err)?;
    key.verify(
        &[CONTEXT, body].concat(),
        &iroh::Signature::from_bytes(sig.try_into()?),
    )
    .context(crate::i18n::t("invalid_invitation_signature_request_a_new"))?;
    let until = i64::from_be_bytes(take(&mut input)?);
    let now = chrono::Utc::now().timestamp();
    ensure!(
        until > now && until <= now + 3900,
        crate::i18n::t("invitation_expired_check_the_clock_or")
    );
    let [via] = take(&mut input)?;
    let udp = read_sockets(&mut input)?;
    let tcp = read_sockets(&mut input)?;
    ensure!(
        input.is_empty() && via <= 4 && (via != 0 || !udp.is_empty() || !tcp.is_empty()),
        err
    );
    Ok((key, Some(Routes { until, udp, tcp }), via))
}
