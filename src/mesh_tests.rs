use crate::{db::*, net::*, vault::*};
use anyhow::{Result, ensure};
use std::{
    sync::atomic::Ordering::Relaxed,
    time::{Duration, Instant},
};
async fn until(label: &str, f: impl Fn() -> bool) -> Result<()> {
    let start = Instant::now();
    while !f() {
        ensure!(
            start.elapsed() < Duration::from_secs(24),
            "Deadline {label}"
        );
        tokio::time::sleep(Duration::from_millis(45)).await;
    }
    println!("OK {label}");
    Ok(())
}
#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
async fn conference() -> Result<()> {
    let path = std::env::temp_dir().join(format!("mesh-{}", uid()));
    let mut peers = Vec::new();
    let mut ids = Vec::new();
    let mut eps = Vec::new();
    for i in 0..8 {
        let mut db = Db::load(&path.join(i.to_string()))?;
        let mut p = db.profile.clone();
        p.lan_only = true;
        p.lan = false;
        p.name = if i == 0 {
            "Мой профиль".into()
        } else {
            format!("test {i}")
        };
        db.configure(p)?;
        let c = Core::new(db, |_| {});
        c.sound.synthetic.store(true, Relaxed);
        ids.push(display(c.db().id()));
        eps.push(start(c.clone()).await?);
        peers.push(c);
    }
    for (i, c) in peers.iter().enumerate() {
        for (j, id) in ids.iter().enumerate() {
            if i != j {
                c.routes.lock().unwrap().insert(id.clone(), eps[j].addr());
                let mut db = c.db();
                db.add(id)?;
                db.change(id, Status::Friend)?;
            }
        }
    }
    for p in &peers {
        p.retry();
    }
    until("8 authenticated endpoints, 28 bidirectional paths", || {
        peers
            .iter()
            .enumerate()
            .all(|(i, p)| ids.iter().enumerate().all(|(j, id)| i == j || p.mesh(id)))
    })
    .await?;
    let a = &peers[0];
    let b = &peers[1];
    let group = a
        .db()
        .new_room("friends".into(), String::new(), ids[1..4].to_vec())?;
    a.wake(&group);
    until("owner invitations", || {
        peers[1..4]
            .iter()
            .all(|p| p.db().rooms.contains_key(&group))
    })
    .await?;
    for p in &peers[1..4] {
        p.db().room_action(&group, "join", "")?;
        p.wake(&group);
    }
    until("mutual opt-in", || {
        peers[..4]
            .iter()
            .all(|p| p.db().rooms[&group].joined.len() == 4)
    })
    .await?;
    let mut msg = Body::new("room message".into());
    a.db().record(&group, &msg, true, "")?;
    a.wake(&group);
    until("group fanout and ACK", || {
        a.db().count(&group, true, 0).unwrap() == 0
    })
    .await?;
    for p in &peers[1..4] {
        assert_eq!(p.db().history(&group, 10, "room")?.len(), 1);
    }
    // Reading a message while a group is focused must preserve all other links.
    assert_eq!(b.db().read(&group)?, 1);
    b.wake(&group);
    for id in &ids[2..] {
        assert!(b.db().next(id)?.is_none());
    }
    println!("OK group read isolated from all private queues");
    msg.rev = 1;
    msg.text = "edited".into();
    a.db().record(&group, &msg, true, "")?;
    a.wake(&group);
    until("group edit", || {
        b.db().history(&group, 10, "edited").unwrap().len() == 1
    })
    .await?;
    b.db()
        .attach(&group, "hello.bin".into(), false, 5, &b"hello"[..])?;
    b.wake(&group);
    until("group attachment", || {
        a.db().history(&group, 10, "hello.bin").unwrap().len() == 1
    })
    .await?;
    let mut payload = vec![];
    let file = a.db().history(&group, 10, "hello.bin")?.pop().unwrap();
    a.db().extract(&file, &mut payload)?;
    assert_eq!(&payload, b"hello");
    until("group attachment delivered", || {
        b.db().count(&group, true, 0).unwrap() == 0
    })
    .await?;
    peers[3].db().room_action(&group, "leave", "")?;
    peers[3].wake(&group);
    until("leave propagated", || {
        peers[..3]
            .iter()
            .all(|p| p.db().rooms[&group].left.contains(&ids[3]))
    })
    .await?;
    a.db()
        .record(&group, &Body::new("after leave".into()), true, "")?;
    a.wake(&group);
    until("remaining members", || {
        a.db().count(&group, true, 0).unwrap() == 0
    })
    .await?;
    assert!(peers[3].db().history(&group, 10, "after leave")?.is_empty());
    assert!(!peers[4].db().rooms.contains_key(&group));
    use crate::mobile;
    let targets = a.sound.targets(a, &group, false)?;
    ensure!(!targets.contains(&ids[0]) && !targets.contains(&ids[3]) && targets.len() == 2);
    mobile::call(a, "check-call", &ids[1], "")?;
    let outgoing = mobile::call(a, "call", &ids[1], "")?;
    ensure!(outgoing["callId"] == ids[1]);
    let old = outgoing["ticket"].as_str().unwrap();
    until("call before cancellation", || {
        mobile::service(b)["stage"] == 2
    })
    .await?;
    mobile::call(a, "end", "", old)?;
    until("cancel before answer", || mobile::service(b)["stage"] == 0).await?;
    mobile::call(a, "call", &ids[1], "")?;
    until("ring before timeout", || mobile::service(b)["stage"] == 2).await?;
    a.sound.simulate_no_answer();
    until("no answer releases both clients", || {
        [a, b]
            .iter()
            .all(|client| mobile::service(client)["stage"] == 0)
    })
    .await?;
    for n in [2, 3, 4, 6, 8] {
        for p in &peers[..n] {
            p.sound.received.store(0, Relaxed);
        }
        let start = Instant::now();
        if n == 2 {
            mobile::call(a, "call", &ids[1], "")?;
            mobile::call(a, "end", "", old)?;
        } else {
            a.sound
                .start(a, ids[1].clone(), ids[1..n].to_vec(), false)?;
        }
        until("ringing", || {
            peers[1..n]
                .iter()
                .all(|p| p.sound.info().is_some_and(|v| v.1 == 2))
        })
        .await?;
        if n == 2 {
            let input = mobile::state(b, &ids[2], 0, 1)?;
            let ticket = input["ticket"].as_str().unwrap();
            ensure!(
                input["callId"] == ids[0]
                    && input["call"].as_str().unwrap().contains(&brief(&ids[0]))
                    && !input["call"].as_str().unwrap().contains("Мой профиль")
            );
            ensure!(mobile::call(b, "answer", &ids[2], ticket).is_err());
            ensure!(mobile::call(b, "answer", &ids[0], old).is_err());
            mobile::call(b, "check-answer", &ids[0], ticket)?;
            ensure!(mobile::service(b)["stage"] == 2);
            mobile::call(b, "answer", &ids[0], ticket)?;
        } else {
            for p in &peers[1..n] {
                p.sound.answer(p);
            }
        }
        until("every participant receives", || {
            peers[..n].iter().all(|p| {
                p.sound.peers().values().filter(|x| x.joined).count() == n - 1
                    && p.sound.received.load(Relaxed) > 500
            })
        })
        .await?;
        println!("mesh {} ready {:?} synthetic PCM", n, start.elapsed());
        tokio::time::sleep(Duration::from_millis(600)).await;
        if n == 2 {
            until("decoded PCM", || {
                b.sound.first_mixed.lock().unwrap().is_some()
            })
            .await?;
            let delta = b
                .sound
                .first_mixed
                .lock()
                .unwrap()
                .unwrap()
                .saturating_duration_since(a.sound.first_encoded.lock().unwrap().unwrap());
            println!(
                "first local voice frame capture-buffer to receiver mixer {:?}",
                delta
            );
            let (nonce, _) = a.sound.destinations().unwrap();
            let mut forged = vec![23];
            forged.extend(nonce);
            forged.extend([0; 12]);
            let before = a.sound.received.load(Relaxed);
            a.sound
                .packet(a, &ids[7], &a.online(&ids[7]).unwrap().conn, &forged);
            assert!(!a.sound.peers().contains_key(&ids[7]));
            assert!(a.sound.received.load(Relaxed) >= before);
            let link = a.sound.media_connection(a, &ids[1], nonce).unwrap();
            let mut truncated = link.open_uni().await?;
            truncated.write_all(&nonce[..3]).await?;
            truncated.finish()?;
            let count = b.sound.received.load(Relaxed);
            until("incomplete video header does not interrupt voice", || {
                b.sound.received.load(Relaxed) > count + 1500
            })
            .await?;
            assert_eq!(
                link.stable_id(),
                a.online(&ids[1]).unwrap().conn.stable_id()
            );
            a.drop_peer(&ids[1]);
            assert!(a.sound.media_connection(a, &ids[1], nonce).is_none());
            a.retry();
            b.retry();
            let before = b.sound.received.load(Relaxed);
            until("call recovered after QUIC drop", || {
                b.sound.received.load(Relaxed) > before + 1200 && a.mesh(&ids[1])
            })
            .await?;
        }
        if n == 8 {
            let secs = std::env::var("PT_SOAK_SECONDS")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(3u64)
                .min(72 * 3600);
            let before = a.sound.received.load(Relaxed);
            let mut previous = before;
            let mut remaining = secs;
            while remaining > 0 {
                let step = remaining.min(30);
                tokio::time::sleep(Duration::from_secs(step)).await;
                let now = a.sound.received.load(Relaxed);
                ensure!(
                    now > previous && ids.iter().skip(1).all(|id| a.mesh(id)),
                    "8-way media interrupted"
                );
                previous = now;
                remaining -= step;
                if remaining.is_multiple_of(600) {
                    println!("soak remaining_s={remaining} received={}", now - before);
                }
            }
            println!(
                "8-way received {} payload bytes over {} seconds",
                a.sound.received.load(Relaxed) - before,
                secs
            );
        }
        a.sound.end(a);
        if n == 2 {
            until("finished before immediate redial", || {
                mobile::service(b)["stage"] == 0
            })
            .await?;
            mobile::call(a, "call", &ids[1], "")?;
            until("immediate redial", || mobile::service(b)["stage"] == 2).await?;
            a.sound.end(a);
        }
        if n >= 3 {
            until("creator left", || {
                peers[1..n].iter().all(|p| p.sound.peers().len() == n - 2)
            })
            .await?;
            let last = b.sound.received.load(Relaxed);
            until("media continues without creator", || {
                b.sound.received.load(Relaxed) > last + 500
            })
            .await?;
        }
        for p in &peers[1..n] {
            p.sound.end(p);
        }
        tokio::time::sleep(Duration::from_millis(2200)).await;
        assert!(peers.iter().all(|p| p.sound.info().is_none()));
    }
    // Crossed calls must converge without answering an unrelated invitation.
    let _ = a.sound.dial(a, &ids[1], false);
    let _ = b.sound.dial(b, &ids[0], false);
    until("simultaneous call converged", || {
        [a, b]
            .iter()
            .any(|c| c.sound.info().is_some_and(|v| v.1 == 2))
    })
    .await?;
    a.sound.answer(a);
    b.sound.answer(b);
    until("crossed call answered", || {
        [a, b]
            .iter()
            .all(|c| c.sound.info().is_some_and(|v| v.1 == 3))
    })
    .await?;
    let guest = &peers[2];
    a.sound.invite(a, ids[2].clone())?;
    until("add during conversation", || {
        guest.sound.info().is_some_and(|v| v.1 == 2)
    })
    .await?;
    guest.sound.answer(guest);
    until("guest joined all peers", || {
        peers[..3]
            .iter()
            .all(|c| c.sound.peers().values().filter(|p| p.joined).count() == 2)
    })
    .await?;
    guest.sound.end(guest);
    until("guest left, original pair retained", || {
        [a, b].iter().all(|c| c.sound.peers().len() == 1)
    })
    .await?;
    a.sound.invite(a, ids[3].clone())?;
    until("ring for decline", || {
        peers[3].sound.info().is_some_and(|v| v.1 == 2)
    })
    .await?;
    peers[3].sound.end(&peers[3]);
    until("decline propagated", || a.sound.peers().len() == 1).await?;
    a.update(&ids[1], Status::Blocked)?;
    assert!(a.sound.info().is_none());
    println!("OK blocking the last participant ends the local call");
    b.sound.end(b);
    for ep in eps {
        ep.close().await;
    }
    drop(peers);
    tokio::time::sleep(Duration::from_millis(400)).await;
    let _ = std::fs::remove_dir_all(path);
    Ok(())
}

// No injected route at the receiver, no discovery, no relay. Every trial
// creates two independent real endpoints and stores. Only the invite is shared.
async fn wait_event(event: &tokio::sync::Notify, done: impl Fn() -> bool) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(8), async {
        while !done() {
            event.notified().await
        }
    })
    .await?;
    Ok(())
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "isolated local pairs, PT_CONTACT_CYCLES=1..1000"]
async fn friend_cycles() -> Result<()> {
    let mut times = [Vec::new(), Vec::new()];
    let mut reused = 0;
    let mut unique = std::collections::HashSet::new();
    let total = std::env::var("PT_CONTACT_CYCLES")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(100)
        .clamp(1, 1000);
    for i in 0..total {
        let path = std::env::temp_dir().join(format!("pt-cycle-{}", uid()));
        let signal = std::sync::Arc::new(tokio::sync::Notify::new());
        let mut peer = |name: &str| -> Result<Shared> {
            let mut db = Db::load(&path.join(name))?;
            let mut p = db.profile.clone();
            p.lan_only = true;
            p.lan = false;
            p.name = name.to_owned();
            db.configure(p)?;
            ensure!(unique.insert(db.id()));
            let event = signal.clone();
            Ok(Core::new(db, move |_| event.notify_one()))
        };
        let a = peer("Alice")?;
        let b = peer("Bob")?;
        let (ea, eb) = tokio::try_join!(start(a.clone()), start(b.clone()))?;
        let ia = display(a.db().id());
        let ib = display(b.db().id());
        let route = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(r) = b.route_link() {
                    break r;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await?;
        let utc = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let t = Instant::now();
        let mut receipt_ms = None;
        let mut accepted_ms = None;
        let mut chat_ms = None;
        ensure!(a.request(&route, "")? == ib);
        let receipt = wait_event(&signal, || {
            a.db().status(&ib) == Some(Status::Delivered)
                && b.db().status(&ia) == Some(Status::Incoming)
        })
        .await;
        if receipt.is_ok() {
            times[0].push(t.elapsed().as_micros());
            receipt_ms = Some(t.elapsed().as_millis());
            let accepting = Instant::now();
            b.update(&ia, Status::Friend)?;
            accepted_ms = Some(t.elapsed().as_millis());
            if wait_event(&signal, || {
                a.connected(&ib)
                    && b.connected(&ia)
                    && a.db().status(&ib) == Some(Status::Friend)
                    && b.db().status(&ia) == Some(Status::Friend)
            })
            .await
            .is_ok()
            {
                times[1].push(accepting.elapsed().as_micros());
                chat_ms = Some(t.elapsed().as_millis());
                if a.timeline(&ib).contains("CONTACT_CHANNEL_REUSED") {
                    reused += 1
                }
                ensure!(a.db().contacts.len() == 1 && b.db().contacts.len() == 1);
            }
        }
        if chat_ms.is_none() || std::env::var_os("PT_FIRST_CONTACT_JSON").is_some() {
            let transport = if a.online(&ib).is_some() {
                "quic-direct"
            } else if a.connected(&ib) {
                "tcp-tls"
            } else {
                "none"
            };
            let row = serde_json::json!({
                "phase":"cycles","mode":"known","index":i+1,"scope":"windows-single-host","utc":utc,
                "limit_ms":16000,"request_ms":0,"receipt_ms":receipt_ms,"accepted_ms":accepted_ms,"chat_ms":chat_ms,
                "transport":transport,"both_online_ms":null,"common_home_ms":null,"a_relay_ms":null,"b_relay_ms":null,
                "a":a.timeline(&ib).lines().collect::<Vec<_>>(),"b":b.timeline(&ia).lines().collect::<Vec<_>>()
            });
            println!("FIRST_CONTACT {row}");
        }
        if i % 10 == 9 {
            println!(
                "trials={} delivered={} accepted={} reused={}",
                i + 1,
                times[0].len(),
                times[1].len(),
                reused
            )
        }
        tokio::join!(ea.close(), eb.close());
        drop((a, b, ea, eb));
        // Wait for the database handles held by endpoint tasks to drain.
        for attempt in 0..500 {
            if attempt == 50 {
                println!("slow close at cycle {}", i + 1);
            }
            if std::fs::remove_dir_all(&path).is_ok() || !path.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        ensure!(!path.exists());
        if i == 2 && times[1].is_empty() {
            anyhow::bail!("local route unavailable")
        }
    }
    for (name, mut samples) in ["receipt", "accept"].into_iter().zip(times) {
        samples.sort_unstable();
        let n = samples.len();
        ensure!(n > 0);
        println!(
            "{name} {n}/{total} median_us={} p95_us={} max_us={}",
            (samples[(n - 1) / 2] + samples[n / 2]) / 2,
            samples[(95 * n).div_ceil(100) - 1],
            samples[n - 1]
        );
        ensure!(n == total);
    }
    Ok(())
}
