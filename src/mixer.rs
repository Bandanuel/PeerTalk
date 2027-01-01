//! One capture, one encoder and one playback stream per conference.
use super::*;
#[path = "acoustic.rs"]
mod acoustic;
use crossbeam_queue::ArrayQueue;
type Blocks = Arc<ArrayQueue<Frame>>;
const N: usize = 960;
type Frame = [f32; N];
fn devices(input: bool) -> Vec<Device> {
    let h = cpal::default_host();
    (if input {
        h.input_devices().map(|v| v.collect())
    } else {
        h.output_devices().map(|v| v.collect())
    })
    .unwrap_or_default()
}
pub fn device_names(input: bool) -> Vec<String> {
    devices(input)
        .into_iter()
        .filter_map(|v| v.name().ok())
        .collect()
}
pub(super) fn device(input: bool, name: &str) -> Result<Device> {
    let h = cpal::default_host();
    if name.is_empty() {
        if input {
            h.default_input_device()
        } else {
            h.default_output_device()
        }
    } else {
        devices(input)
            .into_iter()
            .find(|x| x.name().is_ok_and(|s| s == name))
    }
    .context(crate::i18n::t("device_unavailable_check_voice_settings"))
}
pub(super) struct Input {
    _s: Stream,
    rx: Blocks,
    bad: Arc<AtomicBool>,
    name: String,
}
impl Input {
    pub(super) fn wait(&self, d: Duration) -> Result<Frame> {
        let end = Instant::now() + d;
        while !self.bad.load(Relaxed) && Instant::now() < end {
            if let Some(b) = self.rx.pop() {
                return Ok(b);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        bail!(crate::i18n::t("microphone_unresponsive"))
    }
}
pub(super) fn input(dev: Device, system: bool) -> Result<Input> {
    let name = dev.name()?;
    let cfg = if system {
        dev.default_output_config()?
    } else {
        dev.default_input_config()?
    };
    let fmt = cfg.sample_format();
    let cfg: cpal::StreamConfig = cfg.into();
    let rate = cfg.sample_rate.0;
    let channels = cfg.channels as usize;
    ensure!(
        (8000..=384000).contains(&rate) && channels > 0,
        crate::i18n::t("input_format")
    );
    let rx = Arc::new(ArrayQueue::new(5));
    let tx = rx.clone();
    let mut converter = if rate == 48000 {
        None
    } else {
        Some(acoustic::Resampler::new(rate)?)
    };
    let mut chunk = [0.; N];
    let mut used = 0;
    let mut batch = [0.; 128];
    let mut converted = [0.; N];
    let mut pos = 0;
    let mut emit = move |x: f32| {
        chunk[used] = x;
        used += 1;
        if used == N {
            tx.force_push(chunk);
            used = 0;
        }
    };
    let mut sample = move |x: f32| {
        let x = if x.is_finite() { x } else { 0. };
        if let Some(r) = converter.as_mut() {
            batch[pos] = x;
            pos += 1;
            if pos == 128 {
                pos = 0;
                let n = r.process(&batch, &mut converted);
                for &v in &converted[..n] {
                    emit(v)
                }
            }
        } else {
            emit(x)
        }
    };
    let bad = Arc::new(AtomicBool::new(false));
    let flag = bad.clone();
    let err = move |_| flag.store(true, Relaxed);
    macro_rules! build {
        ($t:ty) => {
            dev.build_input_stream(
                &cfg,
                move |data: &[$t], _| {
                    use cpal::Sample;
                    for f in data.chunks_exact(channels) {
                        sample(if system && channels > 1 {
                            (f[0].to_sample::<f32>() + f[1].to_sample::<f32>()) * 0.5
                        } else {
                            f[0].to_sample::<f32>()
                        })
                    }
                },
                err,
                None,
            )?
        };
    }
    let s = match fmt {
        SampleFormat::F32 => build!(f32),
        SampleFormat::I16 => build!(i16),
        SampleFormat::I32 => build!(i32),
        _ => bail!(crate::i18n::t("input_format")),
    };
    s.play()?;
    Ok(Input {
        _s: s,
        rx,
        bad,
        name,
    })
}
pub(super) struct Output {
    _s: Stream,
    pub(super) pcm: Blocks,
    reference: Blocks,
    muted: Arc<AtomicBool>,
    underruns: Arc<AtomicUsize>,
    bad: Arc<AtomicBool>,
    name: String,
}
pub(super) fn output(dev: Device) -> Result<Output> {
    let name = dev.name()?;
    let cfg = dev.default_output_config()?;
    let fmt = cfg.sample_format();
    let cfg: cpal::StreamConfig = cfg.into();
    let rate = cfg.sample_rate.0;
    let channels = cfg.channels as usize;
    ensure!(channels > 0 && rate > 0, crate::i18n::t("output_format"));
    let pcm: Blocks = Arc::new(ArrayQueue::new(6));
    let reference: Blocks = Arc::new(ArrayQueue::new(4));
    let render = reference.clone();
    let muted = Arc::new(AtomicBool::new(false));
    let quiet = muted.clone();
    let underruns = Arc::new(AtomicUsize::new(0));
    let gaps = underruns.clone();
    let mut block = [0.; N];
    let mut pos = N;
    let mut started = false;
    let mut step = 48000u32;
    let mut tap = [0.; N];
    let mut at = 0;
    let data = pcm.clone();
    let mut phase = rate;
    let mut y = 0.;
    let mut z = 0.;
    let bad = Arc::new(AtomicBool::new(false));
    let flag = bad.clone();
    let err = move |_| flag.store(true, Relaxed);
    macro_rules! build {
        ($t:ty) => {
            dev.build_output_stream(
                &cfg,
                move |b: &mut [$t], _| {
                    use cpal::Sample;
                    let off = quiet.load(Relaxed);
                    for f in b.chunks_exact_mut(channels) {
                        while phase >= rate {
                            phase -= rate;
                            y = z;
                            if pos == N {
                                let depth = data.len();
                                step = drift_step(depth);
                                if started || depth >= 2 {
                                    if let Some(b) = data.pop() {
                                        block = b;
                                        started = true;
                                    } else {
                                        started = false;
                                        gaps.fetch_add(1, Relaxed);
                                        block.fill(0.);
                                    }
                                } else {
                                    block.fill(0.)
                                }
                                pos = 0;
                            }
                            z = if off { 0. } else { block[pos] };
                            pos += 1;
                            tap[at] = z;
                            at += 1;
                            if at == N {
                                render.force_push(tap);
                                at = 0;
                            }
                        }
                        let x: f32 = y + (z - y) * phase as f32 / rate as f32;
                        phase += step;
                        f.fill(x.clamp(-1., 1.).to_sample::<$t>());
                    }
                },
                err,
                None,
            )?
        };
    }
    let s = match fmt {
        SampleFormat::F32 => build!(f32),
        SampleFormat::I16 => build!(i16),
        SampleFormat::I32 => build!(i32),
        _ => bail!(crate::i18n::t("output_format")),
    };
    s.play()?;
    Ok(Output {
        _s: s,
        pcm,
        reference,
        muted,
        underruns,
        bad,
        name,
    })
}
// Adjust by at most 0.2% to track independent hardware clocks.
fn drift_step(depth: usize) -> u32 {
    (48000 + ((depth.min(6) as i32 - 2) * 32).clamp(-96, 96)) as u32
}
pub fn tone(opts: Options, ring: bool) {
    worker(move || {
        let gain =
            (if ring { opts.ring } else { opts.notice }) as f32 * opts.master as f32 / 10000.;
        if gain <= 0. {
            return;
        }
        if let Ok(out) = device(false, &opts.output).and_then(output) {
            for k in 0..if ring { 16 } else { 6 } {
                out.pcm.force_push(std::array::from_fn(|i| {
                    let x = (k * N + i) as f32;
                    let hz = if k < 4 { 660. } else { 880. };
                    (x * hz * std::f32::consts::TAU / 48000.).sin()
                        * gain
                        * 0.15
                        * (1. - k as f32 / 16.)
                }));
                std::thread::sleep(Duration::from_millis(20))
            }
            std::thread::sleep(Duration::from_millis(75));
        }
    })
}
fn rms(frame: &Frame) -> f32 {
    (frame.iter().map(|v| v * v).sum::<f32>() / N as f32).sqrt()
}
#[derive(Default)]
pub(super) struct Dsp {
    dc: f32,
    low: [f32; 4],
    noise: [f32; 5],
    band_gain: [f32; 5],
    gain: f32,
    hang: u8,
    floor: f32,
    agc_gain: f32,
}
impl Dsp {
    pub(super) fn process(&mut self, frame: &mut Frame, o: &Options, open: bool) -> usize {
        let music = o.quality == 3;
        if !music {
            for x in frame.iter_mut() {
                self.dc += 0.009 * (*x - self.dc);
                *x -= self.dc;
            }
        }
        let level = rms(frame);
        self.floor = if self.floor == 0. {
            0.003
        } else {
            (self.floor * 0.96 + level.min(self.floor * 1.08) * 0.04).clamp(0.0004, 0.02)
        };
        // Four inexpensive crossover filters. Estimate the floor per band and
        // attenuate stationary noise, retaining a floor to avoid hard switching.
        if !music && o.suppress && o.noise > 0 {
            let mut bands = [[0.; N]; 5];
            let mut power = [0.; 5];
            for (i, &x) in frame.iter().enumerate() {
                let mut lower = 0.;
                for (j, a) in [0.032, 0.095, 0.24, 0.55].into_iter().enumerate() {
                    self.low[j] += a * (x - self.low[j]);
                    bands[j][i] = self.low[j] - lower;
                    lower = self.low[j];
                }
                bands[4][i] = x - lower;
                for j in 0..5 {
                    power[j] += bands[j][i] * bands[j][i];
                }
            }
            frame.fill(0.);
            for j in 0..5 {
                let l = (power[j] / N as f32).sqrt();
                let floor = &mut self.noise[j];
                if *floor == 0. {
                    *floor = l.clamp(0.0001, 0.003);
                }
                *floor += if l < *floor { 0.18 } else { 0.006 } * (l - *floor);
                let (strength, min) = if o.noise == 1 {
                    (0.55, 0.54)
                } else {
                    (0.9, 0.36)
                };
                let g = (1. - strength * *floor / (l + 0.00001)).clamp(min, 1.);
                let old = self.band_gain[j];
                self.band_gain[j] = g;
                for i in 0..N {
                    frame[i] += bands[j][i] * (old + (g - old) * (i + 1) as f32 / N as f32);
                }
            }
        }
        let threshold = if o.auto {
            (self.floor * 1.7).clamp(0.0008, 0.005)
        } else {
            o.threshold as f32 / 1000.
        };
        if level > threshold {
            self.hang = 17
        } else {
            self.hang = self.hang.saturating_sub(1)
        }
        let agc = if o.agc && !music {
            if self.agc_gain == 0. {
                self.agc_gain = 1.;
            }
            if level > threshold.max(0.005) {
                let wanted = (0.105 / level).clamp(0.45, 3.);
                self.agc_gain +=
                    (wanted - self.agc_gain) * if wanted < self.agc_gain { 0.4 } else { 0.045 };
            }
            self.agc_gain
        } else {
            1.
        };
        let target = if open && (music || o.push || self.hang > 0) {
            o.gain as f32 / 100. * agc
        } else {
            0.
        };
        let old = self.gain;
        self.gain = if music {
            target
        } else if target == 0. {
            0.
        } else {
            if old == 0. {
                target
            } else {
                old * 0.6 + target * 0.4
            }
        };
        for (i, x) in frame.iter_mut().enumerate() {
            *x = if !open {
                0.
            } else {
                {
                    let y = *x
                        * if music {
                            target
                        } else {
                            old + (self.gain - old) * (i + 1) as f32 / N as f32
                        };
                    if y.abs() < 0.85 {
                        y
                    } else {
                        y.signum() * (0.85 + 0.13 * ((y.abs() - 0.85) / 0.13).tanh())
                    }
                }
            };
        }
        (rms(frame) * 500.).min(100.) as usize
    }
}
#[cfg(test)]
fn encoder() -> Result<OpusEncoder> {
    make_encoder(false)
}
fn make_encoder(music: bool) -> Result<OpusEncoder> {
    let mut e = OpusEncoder::new(
        48000,
        1,
        if music {
            Application::Audio
        } else {
            Application::Voip
        },
    )
    .map_err(|_| anyhow::anyhow!(crate::i18n::t("opus_error")))?;
    e.complexity = 5;
    e.set_dtx(!music);
    Ok(e)
}
fn compress(e: &mut OpusEncoder, x: &Frame, quality: u8, loss: u8) -> Result<Vec<u8>> {
    let (lo, hi) = match quality {
        0 => (24000, 32000),
        2 => (64000, 80000),
        3 => (128000, 160000),
        _ => (40000, 48000),
    };
    e.bitrate_bps = if loss > 3 { lo } else { hi };
    e.use_inband_fec = quality != 3 && loss > 2;
    e.packet_loss_perc = loss.min(25) as i32;
    let mut b = [0; 512];
    let n = e
        .encode(x, N, &mut b)
        .map_err(|_| anyhow::anyhow!(crate::i18n::t("audio_compression_error")))?;
    Ok(b[..n].to_vec())
}
// Ten queued 20 ms packets, plus one scheduling margin. A suspended
// renderer must not play the previous talk spurt on resume.
const MAX_PLAYOUT_AGE: Duration = Duration::from_millis(240);
struct Track {
    arrival: Option<(u32, Instant)>,
    jitter: f32,
    decoder: OpusDecoder,
    queue: BTreeMap<u32, Vec<u8>>,
    seq: Option<u32>,
    wait: u8,
    delay: u8,
    miss: u8,
    gain: f32,
    loss: f32,
    age: u16,
    stable: u16,
}
impl Track {
    fn new() -> Result<Self> {
        Ok(Self {
            decoder: OpusDecoder::new(48000, 1)
                .map_err(|_| anyhow::anyhow!(crate::i18n::t("decoder")))?,
            queue: BTreeMap::new(),
            arrival: None,
            jitter: 0.,
            seq: None,
            wait: 0,
            delay: 2,
            miss: 0,
            gain: 0.,
            loss: 0.,
            age: 0,
            stable: 0,
        })
    }
    #[cfg(test)]
    fn push(&mut self, n: u32, data: Vec<u8>) {
        self.push_at(n, data, Instant::now())
    }
    fn push_at(&mut self, n: u32, data: Vec<u8>, at: Instant) {
        self.expire(at);
        if self.queue.contains_key(&n) {
            return;
        }
        if let Some(s) = self.seq {
            if n < s {
                return;
            }
            if n > s.saturating_add(12) {
                self.queue.clear();
                self.seq = None;
                self.wait = 0;
            }
        }
        if let Some((last, time)) = self.arrival
            && n > last
            && n - last <= 10
        {
            let delta =
                at.saturating_duration_since(time).as_secs_f32() * 1000. - (n - last) as f32 * 20.;
            self.jitter += (delta.abs() - self.jitter) / 16.;
        }
        if self.arrival.is_none_or(|(last, _)| n > last) {
            self.arrival = Some((n, at));
        }
        if self.queue.len() >= 10 {
            self.queue.pop_first();
            self.seq = self.queue.keys().next().copied()
        }
        self.queue.entry(n).or_insert(data);
        self.age = 0;
    }
    fn expire(&mut self, now: Instant) {
        if self
            .arrival
            .is_some_and(|(_, last)| now.saturating_duration_since(last) > MAX_PLAYOUT_AGE)
        {
            self.queue.clear();
            self.arrival = None;
            self.seq = None;
            self.wait = 0;
            self.miss = 0;
            self.stable = 0;
        }
    }
    fn mix(&mut self, out: &mut Frame, target: f32) {
        self.expire(Instant::now());
        self.age = self.age.saturating_add(1);
        if self.seq.is_none() {
            if self.queue.is_empty() {
                return;
            }
            self.wait += 1;
            if self.wait < self.delay {
                return;
            }
            self.seq = self.queue.keys().next().copied();
        }
        let n = self.seq.unwrap();
        self.seq = Some(n.wrapping_add(1));
        let mut pcm = [0.; N];
        let b = self.queue.remove(&n);
        self.loss *= 0.98;
        let result = if let Some(data) = b {
            self.miss = 0;
            self.stable += 1;
            if self.stable >= 250 {
                self.delay = self.delay.saturating_sub(1).max(2);
                self.stable = 0;
            }
            self.decoder.decode(&data, N, &mut pcm)
        } else {
            self.loss += 2.;
            self.miss += 1;
            self.stable = 0;
            if self.miss > 3 {
                self.seq = None;
                self.wait = 0;
                self.delay = (self.delay + 1).min(5);
                self.miss = 0;
                return;
            }
            if let Some(next) = self.queue.get(&n.wrapping_add(1)) {
                self.decoder.decode_fec(next, N, &mut pcm)
            } else {
                self.decoder.decode(&[], N, &mut pcm)
            }
        };
        if let Ok(N) = result {
            let delta = (target - self.gain) / N as f32;
            for i in 0..N {
                out[i] += pcm[i] * (self.gain + delta * (i + 1) as f32);
            }
            self.gain = target;
        }
    }
}
fn limit(mix: &mut Frame, master: f32, previous: &mut f32) {
    let peak = mix.iter().fold(0f32, |m, x| m.max(x.abs()));
    let k = master.min(0.96 / peak.max(0.01));
    let k = k.min(*previous + 0.08);
    *previous = k;
    for x in mix {
        *x = (*x * k).clamp(-0.98, 0.98)
    }
}

impl Audio {
    pub fn test_mic(&self, c: Shared) -> Result<()> {
        if self.test.swap(false, Relaxed) {
            return Ok(());
        }
        ensure!(
            self.info().is_none() && !self.recording(),
            crate::i18n::t("microphone_busy")
        );
        self.test.store(true, Relaxed);
        worker(move || {
            let test = (|| -> Result<()> {
                let opts = c.db().profile.audio.clone();
                let mic = input(device(true, &opts.input)?, false)?;
                let out = output(device(false, &opts.output)?)?;
                let mut dsp = Dsp::default();
                let start = Instant::now();
                while c.sound.test.load(Relaxed) && start.elapsed().as_secs() < 30 {
                    let mut frame = mic.wait(Duration::from_secs(1))?;
                    let l = dsp.process(&mut frame, &opts, true);
                    c.sound.level.store(l, Relaxed);
                    out.pcm
                        .force_push(frame.map(|x| x * opts.master as f32 / 100.));
                }
                Ok(())
            })();
            c.sound.level.store(0, Relaxed);
            c.sound.test.store(false, Relaxed);
            if let Err(e) = test {
                c.notice(e.to_string())
            }
            c.changed();
        });
        Ok(())
    }
}
pub(super) fn run(c: &Shared, nonce: [u8; 8], rx: Receiver<Chunk>) -> Result<()> {
    let audio = &c.sound;
    while audio.pulse(c, nonce)? != 3 {
        std::thread::sleep(Duration::from_millis(250))
    }
    let mut mic: Option<Input> = None;
    let mut speaker: Option<Output> = None;
    let mut system: Option<SystemInput> = None;
    let mut sys_encoder = None;
    let mut opts = c.db().profile.audio.clone();
    let mut music = opts.quality == 3;
    let mut e = make_encoder(music)?;
    let mut echo: Option<acoustic::Echo> = None;
    let mut encoded = 0usize;
    let mut report_start = Instant::now();
    let mut remote_loss = 0u8;
    let mut slow = false;
    let mut active_tail = 0u8;
    let mut dsp = Dsp::default();
    let mut tracks = HashMap::<(String, bool), Track>::new();
    let mut gains = HashMap::new();
    let mut seq = 0u32;
    let mut deadline = Instant::now();
    let mut limiter = 1.;
    let mut camera = None;
    let mut warned = false;
    let mut destinations = vec![];
    #[cfg(any(test, feature = "ui-audit"))]
    let synthetic = audio.synthetic.load(Relaxed);
    #[cfg(not(any(test, feature = "ui-audit")))]
    let synthetic = false;
    loop {
        if !audio.matches(nonce) {
            return Ok(());
        }
        if seq.is_multiple_of(12) {
            audio.pulse(c, nonce)?;
        }
        if seq.is_multiple_of(5) {
            destinations.clear();
            let Some((n, peers)) = audio.destinations() else {
                return Ok(());
            };
            if n != nonce {
                return Ok(());
            }
            let db = c.db();
            let next = &db.profile.audio;
            let change = next.input != opts.input || next.output != opts.output;
            if music != (next.quality == 3) {
                music = next.quality == 3;
                e = make_encoder(music)?;
                dsp = Dsp::default();
            }
            opts = next.clone();
            for id in &peers {
                if audio.supports(id, 2)
                    && let Some(conn) = audio.media_connection(c, id, nonce)
                {
                    destinations.push((id.clone(), conn))
                }
                gains.insert(
                    id.clone(),
                    db.profile
                        .prefs
                        .get(id)
                        .and_then(|p| p.volume)
                        .unwrap_or(100)
                        .min(200) as f32
                        / 100.,
                );
            }
            drop(db);
            remote_loss = audio.peers().values().map(|p| p.loss).max().unwrap_or(0);
            slow = destinations.iter().any(|(_, conn)| {
                conn.paths()
                    .iter()
                    .any(|p| p.is_selected() && p.rtt() > Duration::from_millis(350))
            });
            tracks.retain(|(k, _), v| peers.contains(k) && v.age < 250);
            if !synthetic && (seq.is_multiple_of(100) || change) {
                let old = warned;
                let i = device(true, &opts.input);
                let o = device(false, &opts.output);
                if change
                    || mic.as_ref().is_none_or(|m| {
                        m.bad.load(Relaxed)
                            || i.as_ref().ok().and_then(|x| x.name().ok()).as_ref() != Some(&m.name)
                    })
                {
                    echo = None;
                    mic = i.and_then(|d| input(d, false)).ok();
                }
                if change
                    || speaker.as_ref().is_none_or(|m| {
                        m.bad.load(Relaxed)
                            || o.as_ref().ok().and_then(|x| x.name().ok()).as_ref() != Some(&m.name)
                    })
                {
                    echo = None;
                    speaker = o.and_then(output).ok();
                }
                warned = mic.is_none() || speaker.is_none();
                if cfg!(target_os = "android") && warned {
                    bail!(crate::i18n::t("cannot_open_microphone_or_speaker_check"));
                }
                if !old && warned {
                    c.notice(crate::i18n::t(
                        "microphone_or_headphones_unavailable_check_voice",
                    ));
                }
            }
            let use_echo = speaker
                .as_ref()
                .is_some_and(|s| acoustic::enabled(opts.echo, &s.name, music));
            if !use_echo {
                echo = None
            } else if echo.is_none() {
                echo = Some(acoustic::Echo::new()?);
            }
            audio.aec.store(echo.is_some(), Relaxed);
            if let Some((id, conn)) = destinations.first() {
                if audio.camera.load(Relaxed) && audio.video_allowed(id, &nonce) {
                    if camera != Some(conn.stable_id()) {
                        camera = Some(conn.stable_id());
                        crate::video::camera(
                            c.clone(),
                            id.clone(),
                            nonce,
                            conn.clone(),
                            tokio::runtime::Handle::current(),
                        )
                    }
                } else {
                    camera = None;
                }
            }
        }
        let mut mix = [0.; N];
        for item in rx.try_iter().take(64) {
            if item.at.elapsed() > MAX_PLAYOUT_AGE
                || !destinations.iter().any(|(k, _)| *k == item.peer)
            {
                continue;
            }
            let key = (item.peer, item.system);
            if !tracks.contains_key(&key) {
                tracks.insert(key.clone(), Track::new()?);
            }
            tracks
                .get_mut(&key)
                .unwrap()
                .push_at(item.seq, item.data, item.at);
        }
        let mut loss = 0u8;
        for ((key, _), v) in &mut tracks {
            v.mix(&mut mix, gains.get(key).copied().unwrap_or(1.));
            loss = loss.max(v.loss as u8);
        }
        #[cfg(test)]
        if rms(&mix) > 0.002 {
            audio
                .first_mixed
                .lock()
                .unwrap()
                .get_or_insert_with(Instant::now);
        }
        audio.loss.store(loss as usize, Relaxed);
        audio.jitter_ms.store(
            tracks
                .values()
                .map(|v| v.jitter.round() as usize)
                .max()
                .unwrap_or(0),
            Relaxed,
        );
        audio.buffer_ms.store(
            tracks
                .values()
                .map(|v| v.delay as usize * 20)
                .max()
                .unwrap_or(0),
            Relaxed,
        );
        let loss = remote_loss.max(loss).max(if slow { 4 } else { 0 });
        let remaining = audio.chime.load(Relaxed);
        if remaining > 0 {
            for (i, x) in mix.iter_mut().enumerate() {
                let phase = ((6 - remaining.min(6)) * N + i) as f32;
                *x += (phase * std::f32::consts::TAU * 660. / 48000.).sin()
                    * 0.001
                    * opts.notice as f32
                    * remaining as f32
                    / 6.;
            }
            let _ = audio
                .chime
                .compare_exchange(remaining, remaining - 1, Relaxed, Relaxed);
        }
        limit(&mut mix, opts.master as f32 / 100., &mut limiter);
        if let Some(out) = &speaker {
            out.muted.store(audio.deaf.load(Relaxed), Relaxed);
            out.pcm.force_push(mix);
            audio.underruns.store(out.underruns.load(Relaxed), Relaxed);
        }
        let transmit = |kind: u8, data: Vec<u8>| {
            if data.len() < 2 {
                return;
            }
            let mut b = frame(kind, nonce, &seq.to_be_bytes());
            b.extend(data);
            for (_, conn) in &destinations {
                if conn.send_datagram(b.clone().into()).is_ok() {
                    audio.sent.fetch_add(b.len(), Relaxed);
                }
            }
        };
        if !audio.loopback.load(Relaxed) || !audio.sharing.load(Relaxed) {
            system = None;
            sys_encoder = None
        } else if system.is_none() && !synthetic {
            match system_input() {
                Ok(v) => {
                    system = Some(v);
                    sys_encoder = Some(make_encoder(true)?);
                }
                Err(_) => {
                    audio.loopback.store(false, Relaxed);
                    c.notice(crate::i18n::t(
                        "system_audio_unavailable_screen_sharing_continues",
                    ));
                }
            }
        }
        if let (Some(sys), Some(encoder)) = (&system, &mut sys_encoder) {
            if sys.bad.load(Relaxed) {
                audio.loopback.store(false, Relaxed);
                c.notice(crate::i18n::t("system_audio_device_disconnected"));
            }
            if let Some(x) = sys.rx.pop() {
                transmit(24, compress(encoder, &x, 3, loss)?);
            }
        }
        let mut samples = mic.as_ref().and_then(|m| m.rx.pop());
        if synthetic {
            let wave = std::array::from_fn(|i| {
                let t = (seq as usize * N + i) as f32;
                ((t * (0.027 + 0.008 * (t * 0.00007).sin())).sin() + 0.3 * (t * 0.13).sin())
                    * (0.12 + 0.095 * (t * 0.0004).sin())
            });
            if audio.loopback.load(Relaxed) && audio.sharing.load(Relaxed) {
                if sys_encoder.is_none() {
                    sys_encoder = Some(make_encoder(true)?);
                }
                transmit(24, compress(sys_encoder.as_mut().unwrap(), &wave, 3, loss)?);
            }
            samples = Some(wave);
        }
        let open = !audio.muted.load(Relaxed) && (!opts.push || audio.ptt.load(Relaxed));
        if let Some(mut x) = samples {
            if let Some(out) = &speaker {
                if let Some(aec) = echo.as_mut() {
                    let reference = out.reference.pop().unwrap_or([0.; N]);
                    if rms(&reference) > 0.0002 {
                        active_tail = 14
                    }
                    if active_tail > 0 {
                        aec.apply(&mut x, &reference);
                        active_tail -= 1;
                    }
                } else {
                    while out.reference.pop().is_some() {}
                }
            }
            let level = dsp.process(&mut x, &opts, open);
            audio.level.store(level, Relaxed);
            #[cfg(test)]
            if open && !destinations.is_empty() {
                audio
                    .first_encoded
                    .lock()
                    .unwrap()
                    .get_or_insert_with(Instant::now);
            }
            if open {
                let packet = compress(&mut e, &x, opts.quality, loss)?;
                encoded += packet.len();
                transmit(23, packet);
            }
        } else {
            audio.level.store(0, Relaxed)
        }
        if report_start.elapsed() >= Duration::from_secs(1) {
            audio.bitrate.store(
                encoded * 8 / report_start.elapsed().as_millis().max(1) as usize,
                Relaxed,
            );
            encoded = 0;
            report_start = Instant::now();
        }
        seq = seq.wrapping_add(1);
        deadline += Duration::from_millis(20);
        if deadline < Instant::now() {
            deadline = Instant::now()
        } else {
            std::thread::sleep(deadline.saturating_duration_since(Instant::now()))
        }
    }
}
#[cfg(test)]
mod checks {
    use super::*;
    #[test]
    fn suspended_playout_discards_previous_burst() {
        let mut track = Track::new().unwrap();
        let now = Instant::now();
        let old = now - Duration::from_secs(2);
        track.push_at(8, vec![1], old);
        track.mix(&mut [0.; N], 1.);
        assert!(track.queue.is_empty() && track.seq.is_none());
        track.push_at(9, vec![1], old);
        track.push_at(10, vec![2], now);
        assert_eq!(track.queue.keys().copied().collect::<Vec<_>>(), vec![10]);
        assert_eq!(track.jitter, 0.);
    }
    #[test]
    fn dsp_and_loss() {
        std::thread::Builder::new()
            .stack_size(8 << 20)
            .spawn(|| {
                let mut o = Options {
                    push: true,
                    agc: false,
                    ..Default::default()
                };
                let mut d = Dsp::default();
                let mut e = encoder().unwrap();
                let mut t = Track::new().unwrap();
                let mut muted = [0.25; N];
                assert_eq!(d.process(&mut muted, &o, false), 0);
                assert!(muted.iter().all(|x| *x == 0.));
                let x = std::array::from_fn(|i| (i as f32 * 0.08).sin() * 0.24);
                let mut sum = 0.;
                for s in 0..100 {
                    let b = compress(&mut e, &x, (s % 3) as u8, 8).unwrap();
                    if s % 9 != 2 {
                        t.push(s, b.clone());
                        t.push(s, b);
                    }
                    let mut out = [0.; N];
                    t.mix(&mut out, 2.);
                    sum += rms(&out);
                    assert!(t.queue.len() <= 10);
                }
                assert!(sum > 1.);
                let mut opposed = [0.0; N];
                let mut test = Track::new().unwrap();
                test.delay = 1;
                for i in 0..6 {
                    let b = compress(&mut e, &x, 1, 0).unwrap();
                    test.push(i, b);
                    test.mix(&mut opposed, 0.0);
                }
                assert_eq!(rms(&opposed), 0.);
                let mut loud = [3.; N];
                limit(&mut loud, 2., &mut 1.);
                assert!(rms(&loud) < 1.);
                for on in [false, true] {
                    o.suppress = on;
                    let begin = Instant::now();
                    for _ in 0..3000 {
                        let mut f = x;
                        std::hint::black_box(d.process(&mut f, &o, true));
                        std::hint::black_box(f);
                    }
                    println!(
                        "noise {}: 60s PCM in {:?}, state {} B",
                        on,
                        begin.elapsed(),
                        std::mem::size_of::<Dsp>()
                    );
                }
            })
            .unwrap()
            .join()
            .unwrap();
    }
}

#[cfg(test)]
#[path = "acoustic_tests.rs"]
mod acoustic_tests;

#[cfg(windows)]
type SystemInput = Input;
#[cfg(windows)]
fn system_input() -> Result<Input> {
    device(false, "").and_then(|d| input(d, true))
}
#[cfg(not(windows))]
struct SystemInput {
    rx: Blocks,
    bad: Arc<AtomicBool>,
    #[cfg(target_os = "linux")]
    child: std::process::Child,
}
#[cfg(target_os = "linux")]
impl Drop for SystemInput {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
#[cfg(target_os = "linux")]
fn system_input() -> Result<SystemInput> {
    use std::{
        io::Read,
        process::{Command, Stdio},
    };
    let mut child = Command::new("parec")
        .args([
            "--device=@DEFAULT_MONITOR@",
            "--raw",
            "--format=float32le",
            "--rate=48000",
            "--channels=1",
            "--latency-msec=40",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut pipe = child.stdout.take().context("Monitor")?;
    let stream = SystemInput {
        child,
        rx: Arc::new(ArrayQueue::new(4)),
        bad: Arc::new(AtomicBool::new(false)),
    };
    let tx = stream.rx.clone();
    let flag = stream.bad.clone();
    std::thread::Builder::new()
        .name("monitor".into())
        .spawn(move || {
            let mut raw = [0; 4 * N];
            while pipe.read_exact(&mut raw).is_ok() {
                tx.force_push(std::array::from_fn(|i| {
                    f32::from_le_bytes(raw[i * 4..i * 4 + 4].try_into().unwrap())
                }));
            }
            flag.store(true, Relaxed);
        })?;
    Ok(stream)
}
#[cfg(target_os = "android")]
fn system_input() -> Result<SystemInput> {
    Ok(SystemInput {
        rx: crate::android::system_audio(),
        bad: Arc::new(AtomicBool::new(false)),
    })
}
