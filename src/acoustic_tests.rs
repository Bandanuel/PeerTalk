use super::*;

#[test]
fn echo_tail_and_latency() {
    let mut aec = acoustic::Echo::new().unwrap();
    let mut state = 42u32;
    let mut last = [0.; N];
    let mut before = 0.;
    let mut after = 0.;
    let start = Instant::now();
    for k in 0..550 {
        let r = std::array::from_fn(|_| {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            (state as i32 as f32) / i32::MAX as f32 * 0.28
        });
        let mut mic = last.map(|s| s * 0.46);
        last = r;
        if k >= 300 {
            before += rms(&mic).powi(2)
        }
        aec.apply(&mut mic, &r);
        if k >= 300 {
            after += rms(&mic).powi(2)
        }
    }
    let erle = 10. * (before / after.max(1e-12)).log10();
    println!(
        "AEC 11s elapsed {:?}, simulated delayed echo reduction {:.2} dB",
        start.elapsed(),
        erle
    );
    assert!(erle > 8.);
}
#[test]
fn headset_and_music() {
    assert!(!acoustic::enabled(1, "Наушники", false));
    assert!(acoustic::enabled(2, "Headset", false));
    assert!(!acoustic::enabled(1, "Speaker", true));
    assert!(!acoustic::enabled(0, "Speaker", false));
    let o = Options {
        quality: 3,
        ..Default::default()
    };
    let mut d = Dsp::default();
    let mut x = [0.0001; N];
    d.process(&mut x, &o, true);
    assert_eq!(x, [0.0001; N]);
    d.process(&mut x, &o, false);
    assert_eq!(x, [0.; N]);
}
#[test]
fn resample_and_drift() {
    for rate in [8000, 16000, 44100, 96000, 192000, 384000] {
        let mut r = acoustic::Resampler::new(rate).unwrap();
        let mut pcm = [0.; N];
        let total: usize = (0..1000).map(|_| r.process(&[0.12; 128], &mut pcm)).sum();
        assert!(total.abs_diff(128000 * 48000usize / rate as usize) <= 1);
        assert!((pcm[0] - 0.12).abs() < 0.001);
    }
    for ppm in [-500., -200., 200., 500.] {
        let mut fill = 2.;
        for _ in 0..30000 {
            fill += 1. + ppm / 1e6 - drift_step(fill as usize) as f64 / 48000.;
            assert!((0.8..4.1).contains(&fill));
        }
    }
}
#[test]
fn reordered_packets_and_short_bursts() {
    let mut t = Track::new().unwrap();
    t.delay = 3;
    let mut e = encoder().unwrap();
    let mut peaks = 0f32;
    let mut voiced = 0;
    for i in 0..120 {
        let f = std::array::from_fn(|j| 0.2 * ((i as usize * N + j) as f32 * 0.09).sin());
        let b = compress(&mut e, &f, 1, 7).unwrap();
        if !(40..43).contains(&i) && i % 19 != 7 {
            t.push(i ^ 1, b)
        }
        let mut out = [0.; N];
        t.mix(&mut out, 1.);
        let r = rms(&out);
        if r > 0.001 {
            voiced += 1
        }
        peaks = peaks.max(r);
    }
    assert!(voiced > 80 && peaks < 1.);
}
#[test]
fn legacy_settings() {
    let old: Options = serde_json::from_str(r#"{"suppress":false,"master":57}"#).unwrap();
    assert!(!old.suppress && old.master == 57 && old.echo == 1);
}
#[test]
#[ignore = "requires PT_RECORDINGS"]
fn recorded_speech() {
    let dir = std::env::var_os("PT_RECORDINGS").expect("PT_RECORDINGS");
    let path = std::path::PathBuf::from(dir);
    for name in ["female", "male", "music"] {
        let bytes = std::fs::read(path.join(format!("{name}.f32"))).unwrap();
        for scenario in ["clean", "loss", "noise", "echo"] {
            let mut a = acoustic::Echo::new().unwrap();
            let mut e = make_encoder(name == "music").unwrap();
            let mut t = Track::new().unwrap();
            let mut d = Dsp::default();
            let o = Options {
                quality: if name == "music" { 3 } else { 1 },
                ..Default::default()
            };
            let mut pcm = vec![];
            let mut ref1 = [0.; N];
            let mut ref2 = [0.; N];
            let mut state = 0u32;
            let mut clip = 0;
            let mut total = 0;
            for (i, block) in bytes.as_chunks::<{ 4 * N }>().0.iter().enumerate() {
                let mut x = std::array::from_fn(|j| {
                    f32::from_le_bytes(block[4 * j..4 * j + 4].try_into().unwrap())
                });
                if scenario == "noise" {
                    for z in &mut x {
                        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                        *z += state as i32 as f32 / i32::MAX as f32 * 0.016;
                    }
                }
                if scenario == "echo" {
                    let r = std::array::from_fn(|j| {
                        f32::from_le_bytes(
                            bytes[4 * ((i * N + j + 96000) % (bytes.len() / 4))..][..4]
                                .try_into()
                                .unwrap(),
                        )
                    });
                    for j in 0..N {
                        x[j] += 0.45 * ref2[j]
                    }
                    a.apply(&mut x, &r);
                    ref2 = ref1;
                    ref1 = r;
                }
                d.process(&mut x, &o, true);
                let packet = compress(
                    &mut e,
                    &x,
                    o.quality,
                    if scenario == "loss" { 5 } else { 0 },
                )
                .unwrap();
                total += packet.len();
                if scenario != "loss" || i % 20 != 7 {
                    t.push(i as u32, packet);
                }
                let mut y = [0.; N];
                t.mix(&mut y, 1.);
                limit(&mut y, 1., &mut 1.);
                for z in y {
                    clip += usize::from(z.abs() >= 1.);
                    pcm.extend(z.to_le_bytes());
                }
            }
            println!("recorded {name}/{scenario} encoded bytes {total} clips {clip}");
            std::fs::write(path.join(format!("{name}-{scenario}.f32")), pcm).unwrap();
        }
    }
}

#[test]
fn both_directions_with_legacy_opus() {
    std::thread::Builder::new()
        .stack_size(12 << 20)
        .spawn(|| {
            for rate in [16000, 48000] {
                let mut old_e =
                    opus_rs::OpusEncoder::new(rate, 1, opus_rs::Application::Voip).unwrap();
                let mut old_d = opus_rs::OpusDecoder::new(rate, 1).unwrap();
                let mut new_e = OpusEncoder::new(rate, 1, Application::Voip).unwrap();
                let mut new_d = OpusDecoder::new(rate, 1).unwrap();
                let n = rate as usize / 50;
                let mut b = [0u8; 512];
                let mut y = vec![0.; n];
                for i in 0..24 {
                    let x = (0..n)
                        .map(|k| ((i * n + k) as f32 * 0.073).sin() * 0.23)
                        .collect::<Vec<_>>();
                    let len = old_e.encode(&x, n, &mut b).unwrap();
                    assert_eq!(new_d.decode(&b[..len], n, &mut y).unwrap(), n);
                    let len = new_e.encode(&x, n, &mut b).unwrap();
                    assert_eq!(old_d.decode(&b[..len], n, &mut y).unwrap(), n);
                    assert!(y.iter().all(|v| v.is_finite()));
                }
            }
        })
        .unwrap()
        .join()
        .unwrap()
}

#[test]
fn duplicate_does_not_evict_pending_audio() {
    let mut track = Track::new().unwrap();
    for i in 0..10 {
        track.push(i, vec![1]);
    }
    track.push(9, vec![2]);
    assert_eq!(track.queue.len(), 10);
    assert_eq!(track.queue[&0], vec![1]);
    assert_eq!(track.queue[&9], vec![1]);
    assert!(track.seq.is_none());
}

#[test]
fn impaired_playout() {
    // A virtual clock avoids counting CPU scheduling as link jitter.
    let start = Instant::now();
    let mut e = encoder().unwrap();
    let mut data = vec![];
    for i in 0..300 {
        let x = std::array::from_fn(|j| ((i * N + j) as f32 * 0.05).sin() * 0.19);
        data.push(compress(&mut e, &x, 1, 5).unwrap());
    }
    for rtt in [20u64, 50, 100, 200, 400] {
        for (spread, loss) in [(0u64, 0u64), (20, 3), (60, 10)] {
            let mut track = Track::new().unwrap();
            let mut arrivals = Vec::new();
            let mut random = 12345u64;
            for n in 0..300u64 {
                random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
                if (n * 37) % 100 < loss {
                    continue;
                }
                let due = n * 20 + rtt / 2 + (random >> 32) % (spread + 1);
                arrivals.push((due, n));
            }
            arrivals.sort();
            let mut it = arrivals.into_iter().peekable();
            let mut first = None;
            let mut active = 0;
            let mut peak = 0;
            for tick in (0..6500u64).step_by(20) {
                while let Some(&(t, n)) = it.peek()
                    && t <= tick
                {
                    track.push_at(
                        n as u32,
                        data[n as usize].clone(),
                        start + Duration::from_millis(t),
                    );
                    it.next();
                }
                peak = peak.max(track.queue.len());
                let mut out = [0.; N];
                track.mix(&mut out, 1.);
                assert!(out.iter().all(|x| x.is_finite()));
                if rms(&out) > 0.008 {
                    first.get_or_insert(tick);
                    active += 1;
                }
            }
            println!(
                "playout rtt={rtt} spread={spread} loss={loss} first_ms={} active={active} peak={peak}",
                first.unwrap()
            );
            assert!(peak <= 10 && active > 225);
        }
    }
}
