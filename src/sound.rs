//! Mono Opus, 16 kHz, 20 ms frames. Neither calls nor voice notes need a temporary WAV.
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
use opus_rs::{Application, OpusDecoder, OpusEncoder};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, SyncSender},
    },
    time::{Duration, Instant},
};
fn enc() -> Result<OpusEncoder> {
    let mut e =
        OpusEncoder::new(16000, 1, Application::Voip).map_err(|_| anyhow::anyhow!("Кодек Opus"))?;
    e.bitrate_bps = 22000;
    Ok(e)
}
fn dec() -> Result<OpusDecoder> {
    OpusDecoder::new(16000, 1).map_err(|_| anyhow::anyhow!("Декодер Opus"))
}
fn encode(e: &mut OpusEncoder, raw: &[f32]) -> Result<Vec<u8>> {
    let mut buf = [0; 512];
    let n = e
        .encode(raw, 320, &mut buf)
        .map_err(|_| anyhow::anyhow!("Ошибка записи Opus"))?;
    Ok(buf[..n].to_vec())
}
fn decode(d: &mut OpusDecoder, b: &[u8]) -> Result<Vec<f32>> {
    ensure!((1..=512).contains(&b.len()), "Некорректный размер кадра");
    let mut pcm = vec![0.; 320];
    let n = d
        .decode(b, 320, &mut pcm)
        .map_err(|_| anyhow::anyhow!("Некорректный кадр Opus"))?;
    ensure!(n == 320, "Частота Opus");
    Ok(pcm)
}
fn microphone() -> Result<(Stream, Receiver<Vec<f32>>)> {
    let dev = cpal::default_host()
        .default_input_device()
        .context("Микрофон недоступен")?;
    let config = dev.default_input_config()?;
    let format = config.sample_format();
    let config: cpal::StreamConfig = config.into();
    let (tx, rx) = mpsc::sync_channel(8);
    let fail = tx.clone();
    let ch = config.channels as usize;
    let mut phase = 0;
    let mut chunk = Vec::with_capacity(320);
    let rate = config.sample_rate.0;
    let mut sample = move |v: f32| {
        phase += 16000;
        while phase >= rate {
            phase -= rate;
            chunk.push(v);
            if chunk.len() == 320 {
                let _ = tx.try_send(std::mem::replace(&mut chunk, Vec::with_capacity(320)));
            }
        }
    };
    let err = move |_| {
        let _ = fail.try_send(vec![]);
    };
    let stream = match format {
        SampleFormat::F32 => dev.build_input_stream(
            &config,
            move |b: &[f32], _| {
                for f in b.chunks_exact(ch) {
                    sample(f[0])
                }
            },
            err,
            None,
        )?,
        SampleFormat::I16 => dev.build_input_stream(
            &config,
            move |b: &[i16], _| {
                for f in b.chunks_exact(ch) {
                    sample(f[0] as f32 / 32768.)
                }
            },
            err,
            None,
        )?,
        _ => bail!("Формат микрофона не поддерживается"),
    };
    stream.play()?;
    Ok((stream, rx))
}
type Buffer = Arc<Mutex<VecDeque<f32>>>;
fn speaker() -> Result<(Stream, Buffer)> {
    let dev: Device = cpal::default_host()
        .default_output_device()
        .context("Нет устройства вывода")?;
    let cfg = dev.default_output_config()?;
    let format = cfg.sample_format();
    let cfg: cpal::StreamConfig = cfg.into();
    let pcm: Buffer = Default::default();
    let data = pcm.clone();
    let ch = cfg.channels as usize;
    let rate = cfg.sample_rate.0;
    let mut phase = rate;
    let mut v = 0.;
    let mut sample = move |q: &mut VecDeque<f32>| {
        while phase >= rate {
            phase -= rate;
            v = q.pop_front().unwrap_or(0.0)
        }
        phase += 16000;
        v.clamp(-1.0, 1.0)
    };
    let stream = match format {
        SampleFormat::F32 => dev.build_output_stream(
            &cfg,
            move |b: &mut [f32], _| {
                let mut q = data.lock().unwrap();
                for f in b.chunks_exact_mut(ch) {
                    f.fill(sample(&mut q))
                }
            },
            |_| {},
            None,
        )?,
        SampleFormat::I16 => dev.build_output_stream(
            &cfg,
            move |b: &mut [i16], _| {
                let mut q = data.lock().unwrap();
                for f in b.chunks_exact_mut(ch) {
                    f.fill((sample(&mut q) * 32767.) as i16)
                }
            },
            |_| {},
            None,
        )?,
        _ => bail!("Формат динамиков не поддерживается"),
    };
    stream.play()?;
    Ok((stream, pcm))
}
#[derive(Default)]
pub struct Audio {
    record: Mutex<Option<SyncSender<bool>>>,
    call: Mutex<Option<Call>>,
    last_invite: Mutex<Option<Instant>>,
}
struct Call {
    peer: String,
    nonce: [u8; 8],
    stage: u8,
    rx: SyncSender<Vec<u8>>,
    last: Instant,
    video: bool,
}
fn frame(kind: u8, nonce: [u8; 8], bytes: &[u8]) -> Vec<u8> {
    let mut b = vec![kind];
    b.extend(nonce);
    b.extend(bytes);
    b
}
fn signal(conn: &Connection, kind: u8, nonce: [u8; 8]) {
    let _ = conn.send_datagram(frame(kind, nonce, &[]).into());
}
fn worker(f: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(f);
}
impl Audio {
    pub fn video_allowed(&self, id: &str, nonce: &[u8; 8]) -> bool {
        self.call
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|v| v.video && v.stage == 3 && v.peer == id && &v.nonce == nonce)
    }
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
            ensure!(slot.is_none() && self.info().is_none(), "Микрофон занят");
            *slot = Some(tx);
        }
        worker(move || {
            let result = (|| -> Result<()> {
                let (_stream, rx) = microphone()?;
                let mut enc = enc()?;
                let mut bytes = Vec::new();
                for _ in 0..6000 {
                    if let Ok(send) = cmd.try_recv() {
                        if send { break } else { return Ok(()) }
                    }
                    let b = rx
                        .recv_timeout(Duration::from_secs(2))
                        .context("Микрофон не отвечает")?;
                    ensure!(b.len() == 320, "Ошибка микрофона");
                    let pkt = encode(&mut enc, &b)?;
                    bytes.extend((pkt.len() as u16).to_be_bytes());
                    bytes.extend(pkt);
                }
                ensure!(!bytes.is_empty(), "Нет звука");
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
            c.sound.record.lock().unwrap().take();
            c.changed()
        });
        Ok(())
    }
    pub fn play(&self, c: Shared, data: Vec<u8>) {
        worker(move || {
            let result = (|| -> Result<()> {
                let (_stream, buf) = speaker()?;
                let mut d = dec()?;
                let mut b = data.as_slice();
                for _ in 0..6000 {
                    if b.is_empty() {
                        break;
                    }
                    ensure!(b.len() > 2, "Повреждение записи");
                    let n = u16::from_be_bytes([b[0], b[1]]) as usize;
                    ensure!(n + 2 <= b.len(), "Короткий кадр");
                    buf.lock().unwrap().extend(decode(&mut d, &b[2..2 + n])?);
                    b = &b[2 + n..];
                }
                let end = Instant::now() + Duration::from_secs(123);
                while !buf.lock().unwrap().is_empty() && Instant::now() < end {
                    std::thread::sleep(Duration::from_millis(60))
                }
                Ok(())
            })();
            if let Err(e) = result {
                c.notice(e.to_string())
            }
        })
    }
    pub fn info(&self) -> Option<(String, u8, bool)> {
        self.call
            .lock()
            .unwrap()
            .as_ref()
            .map(|v| (v.peer.clone(), v.stage, v.video))
    }
    pub fn disconnected(&self, id: &str) {
        let mut v = self.call.lock().unwrap();
        if v.as_ref().is_some_and(|v| v.peer == id) {
            v.take();
        }
    }
    pub fn end(&self, c: &Shared) {
        if let Some(v) = self.call.lock().unwrap().take() {
            if let Some(l) = c.online(&v.peer) {
                for _ in 0..3 {
                    signal(&l.conn, 4, v.nonce);
                }
            }
        }
        c.changed()
    }
    pub fn dial(&self, c: &Shared, id: &str, video: bool) -> Result<()> {
        ensure!(c.online(id).is_some(), "Собеседник не в сети");
        self.begin(c, id, random(), 1, video)
    }
    fn begin(&self, c: &Shared, id: &str, nonce: [u8; 8], stage: u8, video: bool) -> Result<()> {
        ensure!(!self.recording(), "Запись уже идёт");
        let (tx, rx) = mpsc::sync_channel(14);
        {
            let mut slot = self.call.lock().unwrap();
            ensure!(slot.is_none(), "Уже есть звонок");
            *slot = Some(Call {
                peer: id.into(),
                nonce,
                stage,
                rx: tx,
                last: Instant::now(),
                video,
            });
        }
        if stage == 2 {
            (c.emit)(Event::Alert("Входящий звонок"))
        }
        c.changed();
        let c = c.clone();
        let id = id.to_string();
        let handle = tokio::runtime::Handle::current();
        worker(move || {
            let outcome = run(&c, &id, nonce, rx, video, handle);
            let mut slot = c.sound.call.lock().unwrap();
            if slot.as_ref().is_some_and(|v| v.nonce == nonce) {
                slot.take();
                if let Some(l) = c.online(&id) {
                    signal(&l.conn, 4, nonce)
                }
                if let Err(e) = outcome {
                    c.notice(e.to_string())
                }
            }
            drop(slot);
            c.changed()
        });
        Ok(())
    }
    pub fn answer(&self, c: &Shared) {
        if let Some(v) = self.call.lock().unwrap().as_mut() {
            if v.stage == 2 {
                v.stage = 3;
                v.last = Instant::now();
                if let Some(l) = c.online(&v.peer) {
                    signal(&l.conn, 3, v.nonce)
                }
            }
        }
        c.changed()
    }
    pub fn packet(&self, c: &Shared, id: &str, conn: &Connection, b: &[u8]) {
        if b.len() < 9 || b.len() > 525 {
            return;
        }
        let nonce = b[1..9].try_into().unwrap();
        let mut slot = self.call.lock().unwrap();
        if matches!(b[0], 2 | 7) {
            if let Some(v) = slot.as_ref() {
                if v.nonce == nonce && v.peer == id {
                    if v.stage == 3 {
                        signal(conn, 3, nonce)
                    }
                    return;
                }
                signal(conn, 4, nonce);
                return;
            }
            drop(slot);
            let mut last = self.last_invite.lock().unwrap();
            if last.is_some_and(|t| t.elapsed() < Duration::from_secs(8)) {
                return;
            }
            *last = Some(Instant::now());
            drop(last);
            if self.begin(c, id, nonce, 2, b[0] == 7).is_err() {
                signal(conn, 4, nonce)
            }
            return;
        }
        let Some(v) = slot.as_mut() else { return };
        if v.peer != id || nonce != v.nonce {
            return;
        }
        match b[0] {
            3 if v.stage == 1 => {
                v.stage = 3;
                v.last = Instant::now();
                c.changed()
            }
            4 => {
                slot.take();
                c.changed()
            }
            5 if v.stage == 3 => {
                v.last = Instant::now();
                let _ = v.rx.try_send(b[9..].to_vec());
            }
            _ => (),
        }
    }
}
fn run(
    c: &Shared,
    id: &str,
    nonce: [u8; 8],
    rx: Receiver<Vec<u8>>,
    video: bool,
    handle: tokio::runtime::Handle,
) -> Result<()> {
    let conn = c.online(id).context("Связь потеряна")?.conn;
    loop {
        {
            let slot = c.sound.call.lock().unwrap();
            let Some(v) = slot.as_ref() else {
                return Ok(());
            };
            if nonce != v.nonce {
                return Ok(());
            }
            if v.stage == 3 {
                break;
            }
            ensure!(v.last.elapsed() < Duration::from_secs(35), "Нет ответа");
            if v.stage == 1 {
                signal(&conn, if video { 7 } else { 2 }, nonce)
            }
        }
        std::thread::sleep(Duration::from_millis(350))
    }
    let (_input, mic) = microphone()?;
    let (_output, pcm) = speaker()?;
    let mut enc = enc()?;
    let mut dec = dec()?;
    if video {
        crate::video::camera(c.clone(), id.to_owned(), nonce, conn.clone(), handle);
    }
    let mut seq = 0u32;
    let mut last = None;
    loop {
        let samples = mic.recv_timeout(Duration::from_secs(2))?;
        {
            let slot = c.sound.call.lock().unwrap();
            let Some(v) = slot.as_ref() else {
                return Ok(());
            };
            if nonce != v.nonce {
                return Ok(());
            }
            ensure!(
                v.last.elapsed() < Duration::from_secs(10),
                "Пропал звук собеседника"
            );
        }
        ensure!(samples.len() == 320, "Отключён микрофон");
        let mut pkt = frame(5, nonce, &seq.to_be_bytes());
        seq = seq.wrapping_add(1);
        pkt.extend(encode(&mut enc, &samples)?);
        conn.send_datagram(pkt.into())?;
        while let Ok(b) = rx.try_recv() {
            if b.len() <= 4 {
                continue;
            }
            let s = u32::from_be_bytes(b[..4].try_into()?);
            if last.is_some_and(|v| s <= v) {
                continue;
            }
            last = Some(s);
            if let Ok(samples) = decode(&mut dec, &b[4..]) {
                let mut q = pcm.lock().unwrap();
                if q.len() > 4800 {
                    q.clear()
                }
                q.extend(samples)
            }
        }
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
