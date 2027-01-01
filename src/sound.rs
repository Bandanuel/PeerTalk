//! Voice notes remain readable at 16 kHz. Calls use 48 kHz mono at 20 ms. Neither calls nor voice notes need a temporary WAV.
use crate::{
    net::{Event, Shared},
    vault::random,
};
use anyhow::{Context, Result, bail, ensure};
use cpal::{
    Device, SampleFormat, Stream,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use iroh::endpoint::Connection;
#[path = "opus.rs"]
mod opus;
use opus::{Application, OpusDecoder, OpusEncoder};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, SyncSender},
    },
    time::{Duration, Instant},
};
fn enc() -> Result<OpusEncoder> {
    let mut e = OpusEncoder::new(16000, 1, Application::Voip)
        .map_err(|_| anyhow::anyhow!(crate::i18n::t("opus_codec")))?;
    e.bitrate_bps = 22000;
    Ok(e)
}
fn dec() -> Result<OpusDecoder> {
    OpusDecoder::new(16000, 1).map_err(|_| anyhow::anyhow!(crate::i18n::t("opus_decoder")))
}
fn encode(e: &mut OpusEncoder, raw: &[f32]) -> Result<Vec<u8>> {
    let mut buf = [0; 512];
    let n = e
        .encode(raw, 320, &mut buf)
        .map_err(|_| anyhow::anyhow!(crate::i18n::t("opus_recording_error")))?;
    Ok(buf[..n].to_vec())
}
fn decode(d: &mut OpusDecoder, b: &[u8]) -> Result<Vec<f32>> {
    ensure!(
        (1..=512).contains(&b.len()),
        crate::i18n::t("invalid_frame_size")
    );
    let mut pcm = vec![0.; 320];
    let n = d
        .decode(b, 320, &mut pcm)
        .map_err(|_| anyhow::anyhow!(crate::i18n::t("invalid_opus_frame")))?;
    ensure!(n == 320, crate::i18n::t("opus_sample_rate"));
    Ok(pcm)
}

#[derive(Default)]
pub struct Audio {
    record: Mutex<Option<SyncSender<bool>>>,
    call: Mutex<Option<Call>>,
    invites: Mutex<VecDeque<Instant>>,
    pub level: AtomicUsize,
    pub underruns: AtomicUsize,
    pub loss: AtomicUsize,
    pub buffer_ms: AtomicUsize,
    pub jitter_ms: AtomicUsize,
    pub bitrate: AtomicUsize,
    pub aec: AtomicBool,
    pub test: AtomicBool,
    pub ptt: AtomicBool,
    pub latest: Mutex<Option<(Vec<u8>, u32, u32)>>,
    pub preview: AtomicUsize,
    #[cfg(windows)]
    pub capture_stop: tokio::sync::Notify,
    pub sharing: AtomicBool,
    pub loopback: AtomicBool,
    pub camera: AtomicBool,
    pub muted: AtomicBool,
    pub deaf: AtomicBool,
    pub received: AtomicUsize,
    pub sent: AtomicUsize,
    #[cfg(any(test, feature = "ui-audit"))]
    pub synthetic: AtomicBool,
    #[cfg(test)]
    pub first_encoded: Mutex<Option<Instant>>,
    #[cfg(test)]
    pub first_mixed: Mutex<Option<Instant>>,
    pub system_received: AtomicUsize,
    recent: Mutex<VecDeque<([u8; 8], Instant)>>,
    playing: AtomicBool,
    pub chime: AtomicUsize,
}
fn frame(kind: u8, nonce: [u8; 8], bytes: &[u8]) -> Vec<u8> {
    let mut b = vec![kind];
    b.extend(nonce);
    b.extend(bytes);
    b
}
fn worker(f: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(f);
}
impl Audio {
    pub fn recording(&self) -> bool {
        self.record.lock().unwrap().is_some()
    }
    pub fn stop(&self, send: bool) {
        if let Some(tx) = self.record.lock().unwrap().as_ref() {
            let _ = tx.try_send(send);
        }
    }
    pub fn record(&self, c: Shared, id: String) -> Result<()> {
        let (tx, cmd) = mpsc::sync_channel(1);
        {
            let mut slot = self.record.lock().unwrap();
            ensure!(
                slot.is_none() && self.info().is_none() && !self.test.load(Relaxed),
                crate::i18n::t("microphone_busy_2")
            );
            *slot = Some(tx);
        }
        worker(move || {
            let result = (|| -> Result<()> {
                let opts = c.db().profile.audio.clone();
                let mic = mixer::input(mixer::device(true, &opts.input)?, false)?;
                let mut filter = mixer::Dsp::default();
                let mut enc = enc()?;
                let mut bytes = Vec::new();
                for _ in 0..6000 {
                    if let Ok(send) = cmd.try_recv() {
                        if send { break } else { return Ok(()) }
                    }
                    let mut samples = mic
                        .wait(Duration::from_secs(2))
                        .context(crate::i18n::t("microphone_unresponsive"))?;
                    let level = filter.process(&mut samples, &opts, true);
                    c.sound.level.store(level, Relaxed);
                    let b: [f32; 320] = std::array::from_fn(|i| {
                        (samples[i * 3] + samples[i * 3 + 1] + samples[i * 3 + 2]) / 3.
                    });
                    let pkt = encode(&mut enc, &b)?;
                    bytes.extend((pkt.len() as u16).to_be_bytes());
                    bytes.extend(pkt);
                }
                ensure!(!bytes.is_empty(), crate::i18n::t("no_sound"));
                c.db().attach(
                    &id,
                    "voice.ptv".into(),
                    true,
                    bytes.len() as u64,
                    &bytes[..],
                )?;
                c.wake(&id);
                Ok(())
            })();

            if let Err(e) = result {
                c.notice(e.to_string())
            }
            c.sound.level.store(0, Relaxed);
            c.sound.record.lock().unwrap().take();
            c.changed()
        });
        Ok(())
    }
    pub fn play(&self, c: Shared, data: Vec<u8>) {
        if self.info().is_some() || self.test.load(Relaxed) {
            c.notice(crate::i18n::t("listen_after_ending_the_call_or"));
            return;
        }
        if self.playing.swap(true, Relaxed) {
            return;
        }
        worker(move || {
            let result = (|| -> Result<()> {
                let opts = c.db().profile.audio.clone();
                let out = mixer::output(mixer::device(false, &opts.output)?)?;
                let buf = &out.pcm;
                let mut d = dec()?;
                let mut b = data.as_slice();
                let deadline = Instant::now() + Duration::from_secs(126);
                for _ in 0..6000 {
                    if b.is_empty() {
                        break;
                    }
                    ensure!(b.len() > 2, crate::i18n::t("damaged_recording"));
                    let n = u16::from_be_bytes([b[0], b[1]]) as usize;
                    ensure!(n + 2 <= b.len(), crate::i18n::t("short_frame"));
                    while buf.len() >= 5 {
                        ensure!(
                            std::time::Instant::now() < deadline,
                            crate::i18n::t("no_audio_output")
                        );
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    if c.sound.info().is_some() || c.sound.test.load(Relaxed) {
                        break;
                    }
                    let data = decode(&mut d, &b[2..2 + n])?;
                    let gain = opts.master as f32 / 100.;
                    let mut q = [0.; 960];
                    for (i, &x) in data.iter().enumerate() {
                        let delta = (data.get(i + 1).copied().unwrap_or(x) - x) / 3.;
                        q[i * 3..i * 3 + 3].copy_from_slice(&[
                            x * gain,
                            (x + delta) * gain,
                            (x + delta * 2.) * gain,
                        ]);
                    }
                    buf.force_push(q);
                    b = &b[2 + n..];
                }
                buf.force_push([0.; 960]);
                let end = Instant::now() + Duration::from_secs(2);
                while !buf.is_empty() && Instant::now() < end {
                    std::thread::sleep(Duration::from_millis(60))
                }
                Ok(())
            })();
            c.sound.playing.store(false, Relaxed);
            if let Err(e) = result {
                c.notice(e.to_string())
            }
        })
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn opus_roundtrip() {
        std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                use super::*;
                let mut e = enc().unwrap();
                let mut d = dec().unwrap();
                let mut max = 0f32;
                for k in 0..50 {
                    let x: Vec<_> = (0..320)
                        .map(|i| (((i + k * 320) as f32) * 0.17).sin() * 0.4)
                        .collect();
                    let p = encode(&mut e, &x).unwrap();
                    let y = decode(&mut d, &p).unwrap();
                    for a in y {
                        max = max.max(a.abs())
                    }
                }
                assert!(max > 0.05)
            })
            .unwrap()
            .join()
            .unwrap();
    }
}

use crate::vault::{display, parse};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
};
#[path = "mixer.rs"]
mod mixer;
#[allow(unused_imports)] // The CLI network harness does not expose the UI.
pub use mixer::{device_names, tone};
#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(default)]
pub struct Options {
    pub input: String,
    pub output: String,
    pub gain: u16,
    pub master: u16,
    pub notice: u16,
    pub ring: u16,
    pub threshold: u16,
    pub auto: bool,
    pub agc: bool,
    pub suppress: bool,
    pub noise: u8,
    pub echo: u8,
    pub push: bool,
    pub quality: u8,
    pub global: bool,
    pub keys: [String; 7],
}
impl Default for Options {
    fn default() -> Self {
        Self {
            input: String::new(),
            output: String::new(),
            gain: 100,
            master: 100,
            notice: 40,
            ring: 60,
            threshold: 2,
            auto: true,
            agc: true,
            suppress: true,
            noise: 2,
            echo: 1,
            push: false,
            quality: 1,
            global: false,
            keys: [
                "Ctrl+Shift+M",
                "Ctrl+Shift+D",
                "F8",
                "Ctrl+Shift+A",
                "Ctrl+Shift+E",
                "Ctrl+Shift+O",
                "Ctrl+Shift+S",
            ]
            .map(str::to_string),
        }
    }
}
#[derive(Clone)]
pub struct Peer {
    pub joined: bool,
    pub loss: u8,
    pub caps: u8,
    pub muted: bool,
    pub deaf: bool,
    pub speaking: bool,
    pub sharing: bool,
    pub seen: Instant,
    media_link: Option<usize>,
    invite: bool,
}
impl Peer {
    fn new(invite: bool) -> Self {
        Self {
            joined: false,
            loss: 0,
            caps: 0,
            muted: false,
            deaf: false,
            speaking: false,
            sharing: false,
            seen: Instant::now(),
            invite,
            media_link: None,
        }
    }
}
#[derive(Serialize, Deserialize)]
// ALPN /3 implies baseline Opus mono, JPEG screen and datagram control.
// New peers announce control streams (1), Opus (2), JPEG (4), camera TX (8).
// An absent bitmap (0) identifies an older /3 implementation.
struct Pulse {
    #[serde(default)]
    loss: u8,
    #[serde(default)]
    caps: u8,
    roster: Vec<String>,
    muted: bool,
    deaf: bool,
    speaking: bool,
    share: bool,
    video: bool,
}
struct Call {
    peer: String,
    nonce: [u8; 8],
    stage: u8,
    video: bool,
    peers: BTreeMap<String, Peer>,
    rx: SyncSender<Chunk>,
    started: Instant,
    control: Option<(u8, bool, bool, bool, usize)>,
    departed: HashSet<String>,
}
pub(super) struct Chunk {
    at: Instant,
    peer: String,
    seq: u32,
    system: bool,
    data: Vec<u8>,
}
// Control copies travel on independent, higher-priority QUIC streams.
// A v3 reader discards the unknown nonce. Datagrams preserve compatibility.
pub const CONTROL: &[u8; 8] = b"PTCALL04";
fn confirm(c: &crate::net::Core, id: &str, kind: u8, nonce: [u8; 8], data: &[u8]) {
    let Some(link) = c
        .online(id)
        .filter(|l| crate::net::supports_mesh(l.conn.alpn()))
    else {
        return;
    };
    let Ok(rt) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let b = frame(kind, nonce, data);
    rt.spawn(async move {
        let send = async {
            let mut s = link.conn.open_uni().await?;
            s.set_priority(6)?;
            s.write_all(CONTROL).await?;
            s.write_all(&b).await?;
            s.finish()?;
            let _ = s.stopped().await;
            Ok::<(), anyhow::Error>(())
        };
        let _ = tokio::time::timeout(Duration::from_secs(3), send).await;
    });
}
fn signal(c: &crate::net::Core, id: &str, kind: u8, nonce: [u8; 8], packet: &[u8]) {
    if let Some(l) = c
        .online(id)
        .filter(|l| crate::net::supports_mesh(l.conn.alpn()))
    {
        let _ = l.conn.send_datagram(frame(kind, nonce, packet).into());
    }
}
pub fn text_only() -> &'static str {
    crate::i18n::t("chat_available_calls_unavailable")
}
impl Audio {
    pub fn diagnostics(&self, c: &crate::net::Core) -> String {
        let peers = self.peers();
        let link = peers
            .keys()
            .find_map(|id| c.online(id).map(|l| (id, l.conn)));
        let Some((id, conn)) = link else {
            return crate::i18n::t("reconnecting_3").into();
        };
        let rtt = conn
            .paths()
            .iter()
            .find(|p| p.is_selected())
            .map(|p| p.rtt().as_millis());
        let Some(ms) = rtt else {
            return crate::i18n::t("finding_route").into();
        };
        tf!(
            "rtt_ms_loss_kbps_buffer_ms",
            c.route(id),
            ms,
            self.loss.load(Relaxed),
            self.bitrate.load(Relaxed),
            self.buffer_ms.load(Relaxed),
            self.jitter_ms.load(Relaxed),
            if self.aec.load(Relaxed) {
                crate::i18n::t("on_2")
            } else {
                crate::i18n::t("off")
            },
            self.underruns.load(Relaxed)
        )
    }
    pub fn info(&self) -> Option<(String, u8, bool)> {
        self.call
            .lock()
            .unwrap()
            .as_ref()
            .map(|v| (v.peer.clone(), v.stage, v.video))
    }
    pub fn peers(&self) -> BTreeMap<String, Peer> {
        self.call
            .lock()
            .unwrap()
            .as_ref()
            .map(|v| v.peers.clone())
            .unwrap_or_default()
    }
    pub fn video_allowed(&self, id: &str, n: &[u8; 8]) -> bool {
        self.call.lock().unwrap().as_ref().is_some_and(|v| {
            v.stage == 3
                && v.video
                && v.peers.len() == 1
                && v.peers.contains_key(id)
                && v.nonce == *n
        })
    }
    pub fn share_owner(&self) -> Option<String> {
        let v = self.call.lock().unwrap();
        v.as_ref()?
            .peers
            .iter()
            .find(|(_, p)| p.joined && p.sharing && p.seen.elapsed().as_secs() < 4)
            .map(|(k, _)| k.clone())
    }
    pub fn incoming_screen(&self, id: &str, n: &[u8; 8]) -> bool {
        self.receive_screen(id, n, None)
    }
    pub fn receive_screen(
        &self,
        id: &str,
        n: &[u8; 8],
        frame: Option<(Vec<u8>, u32, u32)>,
    ) -> bool {
        // Verify ownership and publish under the same call guard as a stop pulse.
        let guard = self.call.lock().unwrap();
        let Some(v) = guard.as_ref().filter(|v| v.stage == 3 && v.nonce == *n) else {
            return false;
        };
        if self.sharing.load(Relaxed)
            || !v
                .peers
                .iter()
                .find(|(_, p)| p.joined && p.sharing && p.seen.elapsed().as_secs() < 4)
                .is_some_and(|(k, _)| k == id)
        {
            return false;
        }
        if let Some(pixels) = frame {
            *self.latest.lock().unwrap() = Some(pixels);
        }
        true
    }
    pub fn destinations(&self) -> Option<([u8; 8], Vec<String>)> {
        let guard = self.call.lock().unwrap();
        let v = guard.as_ref().filter(|x| x.stage == 3)?;
        Some((
            v.nonce,
            v.peers
                .iter()
                .filter(|(_, p)| {
                    p.joined && p.media_link.is_some() && p.seen.elapsed().as_secs() < 4
                })
                .map(|(k, _)| k.clone())
                .collect(),
        ))
    }
    // A replacement transport must first receive a pulse for this call.
    pub fn supports(&self, id: &str, cap: u8) -> bool {
        let guard = self.call.lock().unwrap();
        guard
            .as_ref()
            .and_then(|v| v.peers.get(id))
            .is_some_and(|p| p.caps == 0 || p.caps & cap != 0)
    }
    pub fn media_connection(&self, c: &Shared, id: &str, nonce: [u8; 8]) -> Option<Connection> {
        let link = c.online(id)?;
        let guard = self.call.lock().unwrap();
        let call = guard
            .as_ref()
            .filter(|v| v.nonce == nonce && v.stage == 3)?;
        let peer = call.peers.get(id)?;
        (peer.joined
            && peer.media_link == Some(link.conn.stable_id())
            && peer.seen.elapsed().as_secs() < 4)
            .then_some(link.conn)
    }
    pub fn revoke(&self, c: &crate::net::Core, id: &str) {
        let mut slot = self.call.lock().unwrap();
        let Some(v) = slot.as_mut() else { return };
        if v.peers.remove(id).is_none() {
            return;
        }
        v.departed.insert(id.to_owned());
        let close = v.peers.is_empty() || v.stage == 2 && v.peer == id;
        let nonce = v.nonce;
        drop(slot);
        if close {
            self.end_if(c, Some(&data_encoding::HEXLOWER.encode(&nonce)))
        }
    }
    pub fn stop_share(&self) {
        self.sharing.store(false, Relaxed);
        self.loopback.store(false, Relaxed);
        self.preview.fetch_add(1, Relaxed);
        #[cfg(windows)]
        self.capture_stop.notify_waiters();
        self.latest.lock().unwrap().take();
    }
    pub fn disconnected(&self, id: &str) {
        if let Some(p) = self
            .call
            .lock()
            .unwrap()
            .as_mut()
            .and_then(|v| v.peers.get_mut(id))
        {
            p.media_link = None;
            p.speaking = false;
            if p.sharing && !self.sharing.load(Relaxed) {
                self.latest.lock().unwrap().take();
            }
            p.sharing = false;
        }
    }
    pub fn end(&self, c: &crate::net::Core) {
        self.end_if(c, None)
    }
    fn remember_end(&self, nonce: [u8; 8]) {
        let mut recent = self.recent.lock().unwrap();
        if !recent.iter().any(|(n, _)| *n == nonce) {
            recent.push_back((nonce, Instant::now()));
            if recent.len() > 32 {
                recent.pop_front();
            }
        }
    }
    pub fn end_if(&self, c: &crate::net::Core, ticket: Option<&str>) {
        let old = {
            let mut slot = self.call.lock().unwrap();
            if ticket.is_some_and(|t| {
                slot.as_ref()
                    .is_none_or(|v| data_encoding::HEXLOWER.encode(&v.nonce) != t)
            }) {
                return;
            }
            if let Some(v) = slot.as_ref() {
                self.remember_end(v.nonce);
            }
            slot.take()
        };
        if let Some(v) = old {
            self.camera.store(false, Relaxed);
            self.chime.store(0, Relaxed);
            self.stop_share();
            self.level.store(0, Relaxed);
            for id in v.peers.keys() {
                confirm(c, id, 22, v.nonce, &[]);
                for _ in 0..3 {
                    signal(c, id, 22, v.nonce, &[]);
                }
            }
            c.changed()
        }
    }
    fn validate_peer(c: &Shared, id: &str) -> Result<()> {
        let db = c.db();
        db.remote(id)?;
        ensure!(
            db.status(id) == Some(crate::db::Status::Friend),
            crate::i18n::t("contact_unavailable_check_contact_approval")
        );
        drop(db);
        ensure!(
            c.voice_path(id),
            if c.connected(id) {
                text_only()
            } else {
                crate::i18n::t("peer_unavailable_check_connection")
            }
        );
        Ok(())
    }
    pub fn targets(&self, c: &Shared, id: &str, video: bool) -> Result<Vec<String>> {
        ensure!(self.info().is_none(), crate::i18n::t("already_in_a_call"));
        if !id.starts_with("g-") {
            Self::validate_peer(c, id)?;
            return Ok(vec![id.to_owned()]);
        }
        ensure!(
            !video,
            crate::i18n::t("camera_available_for_private_calls_only")
        );
        let db = c.db();
        let room = db
            .rooms
            .get(id)
            .context(crate::i18n::t("group_unavailable"))?;
        let mut peers = Vec::new();
        let mut text = false;
        for k in &room.members {
            if db.room_access(id, k) && db.remote(k).is_ok() {
                text |= c.connected(k);
                if c.voice_path(k) {
                    peers.push(k.clone())
                }
            }
        }
        ensure!(
            !peers.is_empty(),
            if text {
                text_only()
            } else {
                crate::i18n::t("no_participants_available_to_call")
            }
        );
        Ok(peers)
    }
    pub fn dial(&self, c: &Shared, id: &str, video: bool) -> Result<()> {
        let peers = self.targets(c, id, video)?;
        self.start(c, id.into(), peers, video)
    }
    pub fn start(&self, c: &Shared, label: String, ids: Vec<String>, video: bool) -> Result<()> {
        ensure!(
            !ids.is_empty() && ids.len() <= 7 && (!video || ids.len() == 1),
            crate::i18n::t("check_participants")
        );
        for (i, k) in ids.iter().enumerate() {
            Self::validate_peer(c, k)?;
            ensure!(
                !ids[..i].contains(k),
                crate::i18n::t("participant_already_selected")
            );
            if label.starts_with("g-") {
                ensure!(
                    c.db().room_access(&label, k),
                    crate::i18n::t("member_left_the_group")
                )
            }
        }
        ensure!(
            label.starts_with("g-") || ids.contains(&label),
            crate::i18n::t("check_the_call_recipient")
        );
        self.begin(c, label, ids, random(), 1, video)
    }
    pub fn invite(&self, c: &Shared, id: String) -> Result<()> {
        Self::validate_peer(c, &id)?;
        let mut guard = self.call.lock().unwrap();
        let v = guard.as_mut().context(crate::i18n::t("no_active_call"))?;
        ensure!(
            v.stage != 2 && !v.video && v.peers.len() < 7 && !v.peers.contains_key(&id),
            crate::i18n::t("invitation_unavailable")
        );
        v.departed.remove(&id);
        v.peers.insert(id, Peer::new(true));
        drop(guard);
        c.changed();
        Ok(())
    }
    fn begin(
        &self,
        c: &Shared,
        label: String,
        ids: Vec<String>,
        nonce: [u8; 8],
        stage: u8,
        video: bool,
    ) -> Result<()> {
        ensure!(
            !self.recording() && !self.test.load(Relaxed),
            crate::i18n::t("stop_testing_or_recording_first")
        );
        let (tx, rx) = mpsc::sync_channel(80);
        {
            let mut slot = self.call.lock().unwrap();
            ensure!(slot.is_none(), crate::i18n::t("already_in_a_call"));
            if stage == 2 {
                ensure!(
                    !self
                        .recent
                        .lock()
                        .unwrap()
                        .iter()
                        .any(|(k, t)| *k == nonce && t.elapsed().as_secs() < 60),
                    crate::i18n::t("call_ended")
                );
            }
            self.underruns.store(0, Relaxed);
            self.bitrate.store(0, Relaxed);
            self.loss.store(0, Relaxed);
            self.buffer_ms.store(0, Relaxed);
            self.jitter_ms.store(0, Relaxed);
            self.aec.store(false, Relaxed);
            self.ptt.store(false, Relaxed);
            self.muted.store(false, Relaxed);
            self.deaf.store(false, Relaxed);
            self.camera.store(stage == 1 && video, Relaxed);
            *slot = Some(Call {
                peer: label,
                nonce,
                stage,
                video,
                rx: tx,
                started: Instant::now(),
                control: None,
                peers: ids
                    .into_iter()
                    .map(|id| (id, Peer::new(stage == 1)))
                    .collect(),
                departed: Default::default(),
            });
        }
        if stage == 2 {
            (c.emit)(Event::Alert(crate::i18n::t("incoming_call_2")))
        }
        c.changed();
        let c = c.clone();
        let handle = tokio::runtime::Handle::current();
        worker(move || {
            let _guard = handle.enter();
            let result = mixer::run(&c, nonce, rx);
            if c.sound.matches(nonce) {
                if let Err(e) = result {
                    c.notice(e.to_string());
                }
                c.sound
                    .end_if(&c, Some(&data_encoding::HEXLOWER.encode(&nonce)));
            }
        });
        Ok(())
    }
    fn matches(&self, n: [u8; 8]) -> bool {
        self.call
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|v| v.nonce == n)
    }
    #[cfg(any(test, target_os = "android"))]
    pub fn identity(&self) -> Option<(String, u8, String)> {
        self.call.lock().unwrap().as_ref().map(|v| {
            (
                v.peer.clone(),
                v.stage,
                data_encoding::HEXLOWER.encode(&v.nonce),
            )
        })
    }
    pub fn answer_exact(&self, c: &Shared, id: &str, ticket: &str, accept: bool) -> Result<()> {
        Self::validate_peer(c, id)?;
        let mut slot = self.call.lock().unwrap();
        let v = slot
            .as_mut()
            .filter(|v| {
                v.stage == 2 && v.peer == id && data_encoding::HEXLOWER.encode(&v.nonce) == ticket
            })
            .context(crate::i18n::t("incoming_call_already_ended"))?;
        if accept {
            v.stage = 3;
            v.started = Instant::now();
            self.camera.store(v.video, Relaxed);
            drop(slot);
            c.changed()
        }
        Ok(())
    }
    pub fn answer(&self, c: &Shared) {
        let target = self
            .call
            .lock()
            .unwrap()
            .as_ref()
            .filter(|v| v.stage == 2)
            .map(|v| (v.peer.clone(), data_encoding::HEXLOWER.encode(&v.nonce)));
        if let Some((id, ticket)) = target
            && let Err(err) = self.answer_exact(c, &id, &ticket, true)
        {
            self.end_if(c, Some(&ticket));
            c.notice(err.to_string());
        }
    }
    pub fn packet(&self, c: &Shared, id: &str, conn: &Connection, b: &[u8]) {
        if !(9..=1000).contains(&b.len()) || !crate::net::supports_mesh(conn.alpn()) {
            return;
        }
        let n: [u8; 8] = b[1..9].try_into().unwrap();
        if matches!(b[0], 23 | 24) {
            if !(15..=525).contains(&b.len()) || self.deaf.load(Relaxed) {
                return;
            }
            let slot = self.call.lock().unwrap();
            let Some(v) = slot.as_ref().filter(|v| v.stage == 3 && v.nonce == n) else {
                return;
            };
            if !v.peers.get(id).is_some_and(|p| {
                p.joined && p.media_link == Some(conn.stable_id()) && (b[0] != 24 || p.sharing)
            }) {
                return;
            }
            self.received.fetch_add(b.len(), Relaxed);
            if b[0] == 24 {
                self.system_received.fetch_add(b.len(), Relaxed);
            }
            let _ = v.rx.try_send(Chunk {
                at: Instant::now(),
                peer: id.into(),
                seq: u32::from_be_bytes(b[9..13].try_into().unwrap()),
                system: b[0] == 24,
                data: b[13..].to_vec(),
            });
            return;
        }
        if b[0] == 22 {
            let mut slot = self.call.lock().unwrap();
            if let Some(v) = slot.as_mut().filter(|v| v.nonce == n)
                && v.peers.remove(id).is_some()
            {
                v.departed.insert(id.into());
                let empty = v.peers.is_empty() || v.stage == 2 && id == v.peer;
                drop(slot);
                if empty {
                    self.end_if(c, Some(&data_encoding::HEXLOWER.encode(&n)))
                } else {
                    c.changed();
                    c.notice(crate::i18n::t("participant_left_the_call"))
                }
            } else if slot.as_ref().is_none_or(|v| v.nonce != n) {
                // Reliable control and datagrams can arrive out of order.
                self.remember_end(n);
            }
            return;
        }
        if !matches!(b[0], 20 | 21) {
            return;
        }
        let Ok(msg) = serde_json::from_slice::<Pulse>(&b[9..]) else {
            return;
        };
        if msg.roster.len() > 7
            || msg.roster.iter().any(|s| parse(s).is_err())
            || msg.video && msg.roster.len() > 1
        {
            return;
        }
        let (me, allowed, dnd) = {
            let db = c.db();
            let me = display(db.id());
            if db.remote(id).is_err() || db.status(id) != Some(crate::db::Status::Friend) {
                return;
            }
            let allowed = msg
                .roster
                .iter()
                .filter(|p| db.remote(p).is_ok() && db.status(p) == Some(crate::db::Status::Friend))
                .cloned()
                .collect::<Vec<_>>();
            (me, allowed, db.quiet(id))
        };
        if !msg.roster.contains(&me) {
            return;
        }
        let mut slot = self.call.lock().unwrap();
        if b[0] == 20 {
            if let Some(v) = slot.as_ref() {
                if v.nonce == n && v.peers.contains_key(id) {
                    return;
                }
                // Crossed private calls converge on one nonce. Never convert an
                // outgoing voice request into consent to a camera or conference.
                if v.stage == 1
                    && v.peers.len() == 1
                    && v.peers.contains_key(id)
                    && msg.roster.len() == 1
                    && v.video == msg.video
                    && n < v.nonce
                {
                    let old = data_encoding::HEXLOWER.encode(&v.nonce);
                    drop(slot);
                    self.end_if(c, Some(&old));
                } else {
                    signal(c, id, 22, n, &[]);
                    return;
                }
            } else {
                drop(slot);
            }
            if dnd
                || self
                    .recent
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(k, t)| *k == n && t.elapsed().as_secs() < 60)
            {
                signal(c, id, 22, n, &[]);
                return;
            }
            // A new call can follow a hang-up immediately. Replays are rejected
            // by nonce above. Bound bursts independently of the last call.
            let mut invites = self.invites.lock().unwrap();
            invites.retain(|t| t.elapsed() < Duration::from_secs(10));
            if invites.len() >= 8 {
                signal(c, id, 22, n, &[]);
                return;
            }
            invites.push_back(Instant::now());
            drop(invites);
            let mut ids = vec![id.to_string()];
            ids.extend(allowed.into_iter().filter(|p| p != id));
            if self.begin(c, id.to_string(), ids, n, 2, msg.video).is_err() {
                signal(c, id, 22, n, &[])
            }
            return;
        }
        let Some(v) = slot.as_mut().filter(|v| {
            v.nonce == n && v.stage != 2 && v.peers.contains_key(id) && v.video == msg.video
        }) else {
            return;
        };
        let p = v.peers.get_mut(id).unwrap();
        let joined = !p.joined;
        p.joined = true;
        p.loss = msg.loss.min(30);
        p.caps = msg.caps;
        p.media_link = Some(conn.stable_id());
        p.invite = false;
        p.muted = msg.muted;
        p.deaf = msg.deaf;
        p.speaking = msg.speaking;
        p.seen = Instant::now();
        if p.sharing && !msg.share && !self.sharing.load(Relaxed) {
            self.latest.lock().unwrap().take();
        }
        p.sharing = msg.share;
        v.stage = 3;
        if !v.video {
            for who in allowed {
                if v.peers.len() < 7 && !v.departed.contains(&who) {
                    v.peers.entry(who).or_insert_with(|| Peer::new(false));
                }
            }
        }
        drop(slot);
        if msg.share && self.sharing.load(Relaxed) && id < me.as_str() {
            self.stop_share();
            c.notice(crate::i18n::t("another_participant_started_sharing"));
        }
        if joined {
            c.changed();
            if self.peers().len() > 1 {
                c.notice(crate::i18n::t("participant_joined"))
            }
        }
    }
    #[cfg(test)]
    pub fn simulate_no_answer(&self) {
        let mut slot = self.call.lock().unwrap();
        let v = slot.as_mut().unwrap();
        assert_eq!(v.stage, 1);
        for peer in v.peers.values_mut() {
            peer.seen = Instant::now() - Duration::from_secs(36);
        }
    }
    fn pulse(&self, c: &Shared, n: [u8; 8]) -> Result<u8> {
        let mut slot = self.call.lock().unwrap();
        let v = slot
            .as_mut()
            .filter(|v| v.nonce == n)
            .context(crate::i18n::t("call_ended"))?;
        // Keep the last recipient until end_if can send the cancellation.
        let now = Instant::now();
        let active = |p: &Peer| {
            now.saturating_duration_since(p.seen).as_secs() < if p.joined { 55 } else { 35 }
        };
        ensure!(
            v.peers.values().any(active),
            crate::i18n::t("no_reply_from_participants")
        );
        v.peers.retain(|_, p| active(p));
        let stage = v.stage;
        if v.peers.keys().all(|k| !c.voice_path(k)) && v.peers.keys().any(|k| c.connected(k)) {
            bail!(text_only())
        }
        if stage == 2 {
            return Ok(stage);
        }
        let pulse = Pulse {
            caps: if cfg!(windows) { 15 } else { 7 },
            loss: self.loss.load(Relaxed).min(30) as u8,
            roster: v.peers.keys().cloned().collect(),
            muted: self.muted.load(Relaxed),
            deaf: self.deaf.load(Relaxed),
            speaking: self.level.load(Relaxed) > 1,
            share: self.sharing.load(Relaxed),
            video: v.video,
        };
        let bytes = serde_json::to_vec(&pulse)?;
        let state = (stage, pulse.muted, pulse.deaf, pulse.share, v.peers.len());
        let changed = v.control.replace(state) != Some(state);
        for (k, p) in &v.peers {
            let kind = if p.invite { 20 } else { 21 };
            if changed && (p.caps == 0 || p.caps & 1 != 0) {
                confirm(c, k, kind, n, &bytes)
            }
            signal(c, k, kind, n, &bytes)
        }
        Ok(stage)
    }
}
