use crate::{db::*, vault::*};
use anyhow::{Context, Result, ensure};
use iroh::{Endpoint, EndpointAddr, endpoint::presets};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::UdpSocket, time::timeout};
#[test]
fn camera_codec() -> Result<()> {
    let gray = vec![127; (crate::video::W * crate::video::H * 3) as usize];
    let jpeg = crate::video::jpg(&gray)?;
    let frame = crate::video::read_jpg(&jpeg)?;
    assert_eq!(frame.len(), gray.len());
    assert!(crate::video::read_jpg(&jpeg[..40]).is_err());
    Ok(())
}
#[test]
fn remember_and_forget() -> Result<()> {
    let path = std::env::temp_dir().join(format!("PeerTalk-test-{}", uid()));
    let mut db = Db::load(&path)?;
    let other = iroh::SecretKey::from_bytes(&random()).public();
    let peer = db.add(&display(other))?;
    db.change(&peer, Status::Friend)?;
    db.attach(&peer, "kept.txt".into(), false, 3, &b"123"[..])?;
    let file = db.next(&peer)?.unwrap();
    assert!(db.ack(&peer, &file.body.uid, file.body.rev, true, 1)?);
    let mut p = db.profile.clone();
    p.history = false;
    db.configure(p.clone())?;
    drop(db);
    let db = Db::load(&path)?;
    assert!(db.history(&peer, 10, "")?.is_empty());
    let mut temporary = Body::new("temporary".into());
    db.record(&peer, &temporary, true, "")?;
    temporary.rev += 1;
    temporary.text = "edited".into();
    db.record(&peer, &temporary, true, "")?;
    db.attach(&peer, "queued.txt".into(), false, 3, &b"456"[..])?;
    drop(db);
    let mut db = Db::load(&path)?;
    assert_eq!(db.count(&peer, true, 0)?, 2);
    let msg = db.get(&peer, &temporary.uid, true)?.unwrap();
    assert_eq!(msg.body.text, "edited");
    assert!(db.ack(&peer, &temporary.uid, temporary.rev, true, 1)?);
    let file = db.next(&peer)?.unwrap();
    let mut bytes = vec![];
    db.extract(&file, &mut bytes)?;
    assert_eq!(bytes, b"456");
    db.cancel_attachment(&peer, &file.body.uid)?;
    p.history = true;
    db.configure(p)?;
    drop(db);
    let db = Db::load(&path)?;
    let records = db.history(&peer, 10, "")?;
    assert_eq!(records.len(), 1);
    let mut data = vec![];
    db.extract(&records[0], &mut data)?;
    assert_eq!(data, b"123");
    drop(db);
    std::fs::remove_dir_all(&path)?;
    Ok(())
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wire() -> Result<()> {
    timeout(Duration::from_secs(15), async {
        let alpn = b"peertalk/2";
        let a = Endpoint::builder(presets::Minimal)
            .alpns(vec![alpn.to_vec()])
            .bind()
            .await?;
        let b = Endpoint::builder(presets::Minimal)
            .alpns(vec![alpn.to_vec()])
            .bind()
            .await?;
        let dst = b
            .addr()
            .ip_addrs()
            .find(|addr| addr.is_ipv4())
            .copied()
            .context("IPv4")?;
        // Capture only traffic the two test endpoints send to our own UDP forwarder.
        let socket = Arc::new(UdpSocket::bind((dst.ip(), 0)).await?);
        let route = socket.local_addr()?;
        let captured = Arc::new(Mutex::new(Vec::new()));
        let buffer = captured.clone();
        let injected = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = injected.clone();
        let forward = tokio::spawn(async move {
            let mut seq = 0;
            let mut buf = [0u8; 65536];
            let mut origin = None;
            loop {
                let (n, src) = socket.recv_from(&mut buf).await.unwrap();
                let target = if src == dst {
                    let Some(first) = origin else { continue };
                    first
                } else {
                    origin = Some(src);
                    dst
                };
                buffer.lock().unwrap().extend_from_slice(&buf[..n]);
                seq += 1;
                if matches!(seq, 8 | 12 | 16) {
                    count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    match seq {
                        8 => continue, // drop one datagram
                        12 => {
                            socket.send_to(&buf[..n], target).await.unwrap();
                        } // duplicate
                        _ => {
                            let late = socket.clone();
                            let data = buf[..n].to_vec();
                            tokio::spawn(async move {
                                tokio::time::sleep(Duration::from_millis(60)).await;
                                let _ = late.send_to(&data, target).await;
                            });
                            continue;
                        }
                    }
                }
                socket.send_to(&buf[..n], target).await.unwrap();
            }
        });
        let phrase = b"PeerTalk_private_test_marker_2474c0";
        let msg = phrase.repeat(1700);
        let (client, server) = tokio::join!(
            a.connect(EndpointAddr::new(b.id()).with_ip_addr(route), alpn),
            async { b.accept().await.unwrap().await }
        );
        let client = client?;
        let server = server?;
        ensure!(server.remote_id() == a.id());
        let (mut s, mut r) = client.open_bi().await?;
        s.write_all(&msg).await?;
        s.finish()?;
        let (mut out, mut incoming) = server.accept_bi().await?;
        let data = incoming.read_to_end(msg.len()).await?;
        ensure!(data == msg);
        out.write_all(b"ok").await?;
        out.finish()?;
        ensure!(r.read_to_end(2).await? == b"ok");
        assert_eq!(injected.load(std::sync::atomic::Ordering::Relaxed), 3);
        forward.abort();
        {
            let wire = captured.lock().unwrap();
            println!("payload {} bytes, captured {} bytes", msg.len(), wire.len());
            ensure!(
                wire.len() >= msg.len(),
                "Not enough data traversed the test forwarder"
            );
            ensure!(
                !wire.windows(phrase.len()).any(|x| x == phrase),
                "Plaintext seen on wire"
            );
        }
        client.close(0u32.into(), b"done");
        a.close().await;
        b.close().await;
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    Ok(())
}

#[test]
fn external_id_round_trip() -> Result<()> {
    for _ in 0..128 {
        let public = iroh::SecretKey::from_bytes(&random()).public();
        let id = display(public);
        assert_eq!(id.len(), 66);
        assert!(id.starts_with("PT-"));
        let groups: Vec<_> = id[3..].split('-').collect();
        assert_eq!(groups.len(), 8);
        assert!(groups.iter().all(|group| group.len() == 7));
        assert_eq!(parse(&id)?, public);
        assert_eq!(parse(&format!("pt-{}", groups.join("")))?, public);
        for sep in ["\u{2011}", "\u{2212}", "\u{2014}", "\u{ff0d}"] {
            let copied = format!(
                "\u{feff}\t{}\u{2069}",
                id.to_lowercase()
                    .replace('-', &format!(" \u{00a0}{sep}\u{200b}\r\n\u{2060}"))
            );
            assert_eq!(parse(&copied)?, public);
        }
        let last = if id.ends_with('A') { 'B' } else { 'A' };
        assert!(
            parse(&format!("{}{last}", &id[..65]))
                .unwrap_err()
                .to_string()
                .contains("сумма")
        );
        for ch in ["0", "1", "8", "9", "А", "а", "💬", "!", "…"] {
            assert!(parse(&format!("PT-{ch}{}", &id[4..])).is_err());
        }
        assert!(parse(&id[..65]).is_err());
        assert!(parse(&id[3..]).is_err());
    }
    Ok(())
}

#[test]
fn contact_and_queue_lifecycle() -> Result<()> {
    let path = std::env::temp_dir().join(format!("PeerTalk-regression-{}", uid()));
    let mut db = Db::load(&path)?;
    let me = display(db.id());
    assert!(db.add(&me).is_err());
    let id = db.add(&display(iroh::SecretKey::from_bytes(&random()).public()))?;
    assert!(db.add(&id.to_lowercase()).is_err());
    db.change(&id, Status::Declined)?;
    drop(db);
    let mut db = Db::load(&path)?;
    assert_eq!(db.status(&id), Some(Status::Declined));
    db.change(&id, Status::Friend)?;
    let before = std::fs::read_dir(path.join("files"))?.count();
    {
        let mut failed = db.prepare_file("short.txt".into(), false, 5)?;
        assert!(failed.write(&b"abc"[..]).is_err());
    }
    assert_eq!(std::fs::read_dir(path.join("files"))?.count(), before);
    db.attach(&id, "чай 🍵.txt".into(), false, 3, &b"tea"[..])?;
    let first = db.next(&id)?.unwrap();
    let file = db.file(&first.token);
    assert!(file.exists());
    db.cancel_attachment(&id, &first.body.uid)?;
    assert!(db.next(&id)?.is_none() && !file.exists());
    assert!(db.cancel_attachment(&id, &first.body.uid).is_err());
    let msg = Body::new("Раз\nДва 🍓".into());
    assert!(db.record(&id, &msg, true, "")?);
    assert!(!db.record(&id, &msg, true, "")?);
    assert!(db.cancel_attachment(&id, &msg.uid).is_err());
    db.attach(&id, "ok.txt".into(), false, 3, &b"tea"[..])?;
    let last = db.history(&id, 1, "")?.pop().unwrap();
    db.ack(&id, &last.body.uid, 0, true, 1)?;
    assert!(db.cancel_attachment(&id, &last.body.uid).is_err());
    assert_eq!(db.history(&id, 32, "ДВА")?.len(), 1);
    drop(db);
    std::fs::remove_dir_all(path)?;
    Ok(())
}
#[test]
fn network_reporting() {
    use crate::net::relay_status;
    let d = Duration::from_secs(16);
    assert_eq!(
        relay_status(false, false, false, false, d),
        "Долгое подключение к relay…"
    );
    assert_eq!(relay_status(true, false, false, true, d), "Relay подключён");
    assert_eq!(
        relay_status(false, false, false, true, d),
        "Ошибка связи с relay"
    );
    assert_eq!(
        relay_status(false, true, false, true, d),
        "Relay отказал в доступе"
    );
    assert!(!crate::friendly("IO ERROR C:\\test\\secret").contains("secret"));
}

#[test]
fn signed_route_integrity() -> Result<()> {
    let sk = iroh::SecretKey::from_bytes(&random());
    let mut routes = Routes {
        until: chrono::Utc::now().timestamp() + 60,
        udp: vec!["192.168.1.25:54321".parse()?],
        tcp: vec![],
    };
    let ticket = invitation(&sk, routes.clone())?;
    assert_eq!(decode_target(&ticket)?, (sk.public(), Some(routes.clone())));
    let mut fake = ticket.clone().into_bytes();
    let index = fake.len() - 10;
    fake[index] = if fake[index] == b'A' { b'B' } else { b'A' };
    assert!(decode_target(std::str::from_utf8(&fake)?).is_err());
    routes.until -= 120;
    assert!(decode_target(&invitation(&sk, routes)?).is_err());
    Ok(())
}

#[test]
#[ignore = "requires a signed release directory in PT_SIGNED_TEST_DIR"]
fn signed_packages() -> Result<()> {
    let source = std::path::PathBuf::from(
        std::env::var_os("PT_SIGNED_TEST_DIR").context("PT_SIGNED_TEST_DIR")?,
    );
    let dir = std::env::temp_dir().join(uid());
    std::fs::create_dir(&dir)?;
    for name in [
        "PeerTalk.exe",
        "PeerTalk-Setup.exe",
        "PeerTalk-Source.zip",
        "PeerTalk-x86_64.AppImage",
        "peertalk_0.5.0.beta.6_amd64.deb",
        "PeerTalk-ARM64-test.apk",
    ] {
        let binary = source.join(name);
        crate::verify_package(&binary)?;
        let altered = dir.join(name);
        std::fs::write(&altered, b"tampered")?;
        assert!(crate::verify_package(&altered).is_err());
        let sig = format!("{name}.sig");
        std::fs::copy(source.join(&sig), dir.join(&sig))?;
        assert!(crate::verify_package(&altered).is_err());
        std::fs::copy(&binary, &altered)?;
        std::fs::write(dir.join(sig), "invalid")?;
        assert!(crate::verify_package(&altered).is_err());
    }
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn receipt_isolation() -> Result<()> {
    let path = std::env::temp_dir().join(format!("PeerTalk-receipts-{}", uid()));
    let mut db = Db::load(&path)?;
    let first = db.add(&display(iroh::SecretKey::from_bytes(&random()).public()))?;
    let other = db.add(&display(iroh::SecretKey::from_bytes(&random()).public()))?;
    db.change(&first, Status::Friend)?;
    db.change(&other, Status::Friend)?;
    let group = db.new_room("Group".into(), String::new(), vec![first.clone()])?;
    let mut room = db.rooms[&group].clone();
    room.joined.insert(first.clone());
    db.write_room(&group, room)?;
    let mut item = Body::new("Group message".into());
    item.author = first.clone();
    item.room = group.clone();
    db.record_at(&group, &item, false, "", 0)?;
    assert_eq!(db.read(&group)?, 1);
    // A local group read must not be picked up by any private queue.
    assert!(db.next(&other)?.is_none());
    assert!(db.next(&first)?.is_none());
    let private = Body::new("Private message".into());
    db.record(&first, &private, false, "")?;
    assert_eq!(db.read(&first)?, 1);
    assert!(db.next(&other)?.is_none());
    assert_eq!(db.next(&first)?.unwrap().body.uid, private.uid);
    drop(db);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn independent_profiles_import_recovery_and_legacy_self() -> Result<()> {
    use crate::{mobile, net::Core};
    use std::fs;
    let root = std::env::temp_dir().join(format!("pt-check-{}", uid()));
    let original = profiles::active(&root)?;
    let mut db = Db::load(&original)?;
    let id = display(db.id());
    let friend = display(iroh::SecretKey::from_bytes(&random()).public());
    let pasted = friend.to_lowercase().replace('-', "- \n");
    ensure!(db.preview_target(&pasted)? == friend);
    ensure!(db.preview_target(&brief(&friend)).is_err());
    ensure!(db.add(&pasted)? == friend);
    ensure!(db.preview_target(&friend).unwrap_err().to_string() == "Запрос в очереди");
    db.change(&friend, Status::Friend)?;
    ensure!(db.copy_id(None)? == id && db.copy_id(Some(&friend))? == friend);
    ensure!(db.copy_id(Some(&id)).is_err() && db.copy_id(Some(&brief(&friend))).is_err());
    ensure!(
        db.new_room("group".into(), String::new(), vec![id.clone()])
            .is_err()
    );
    ensure!(db.preview_target(&friend).unwrap_err().to_string() == "Контакт уже добавлен");
    db.record(&friend, &Body::new("kept".into()), true, "")?;
    let entry = db.contacts[&friend].clone();
    ensure!(db.set(&id, entry.clone()).is_err());
    let packet = seal(&db.keys.key, &id, &serde_json::to_vec(&entry)?)?;
    let sql = rusqlite::Connection::open(original.join("peertalk.db"))?;
    sql.execute(
        "INSERT INTO objects (id,data) VALUES (?,?)",
        rusqlite::params![id, packet],
    )?;
    drop(sql);
    let pass = uid();
    let backup = Backup {
        seed: db.keys.secret.to_bytes(),
        name: db.profile.name.clone(),
        avatar: String::new(),
    }
    .export(&pass)?;
    let invite = invitation(
        &db.keys.secret,
        Routes {
            udp: vec!["192.168.1.25:54321".parse()?],
            tcp: vec![],
            until: chrono::Utc::now().timestamp() + 600,
        },
    )?;
    drop(db);
    let db = Db::load(&profiles::active(&root)?)?;
    ensure!(display(db.id()) == id && db.status(&id).is_none() && !db.contacts.contains_key(&id));
    ensure!(db.history(&friend, 10, "kept")?.len() == 1);
    let sql = rusqlite::Connection::open(original.join("peertalk.db"))?;
    ensure!(
        sql.query_row("SELECT count(*) FROM objects WHERE id=?", [&id], |r| r
            .get::<_, i32>(0))?
            == 1
    );
    drop(sql);
    drop(db);
    profiles::create(&root, None)?;
    let second = profiles::active(&root)?;
    let alt = Db::load(&second)?;
    let other = display(alt.id());
    ensure!(other != id && alt.contacts.is_empty() && alt.history(&friend, 10, "")?.is_empty());
    drop(alt);
    let imported = Backup::import(&backup, &pass)?;
    profiles::create(&root, Some(&imported))?;
    let mut db = Db::load(&profiles::active(&root)?)?;
    ensure!(display(db.id()) == id && db.contacts.is_empty());
    for value in [&id, &id.to_lowercase(), &invite] {
        ensure!(db.preview_target(value).unwrap_err().to_string() == "Это ваш ID");
        ensure!(db.add(value).unwrap_err().to_string() == "Это ваш ID");
    }
    let c = Core::new(db, |_| {});
    for target in ["", &id, &id.to_lowercase(), &friend, "g-missing"] {
        for action in ["check-call", "call", "check-answer", "answer"] {
            ensure!(mobile::call(&c, action, target, "outdated").is_err());
        }
    }
    ensure!(c.sound.info().is_none());
    ensure!(
        c.sound
            .start(&c, id.clone(), vec![id.clone()], false)
            .is_err()
    );
    ensure!(c.sound.invite(&c, id.clone()).is_err());
    drop(c);
    ensure!(profiles::choices(&root)?.len() == 3);
    ensure!(profiles::switch(&root, "..").is_err());
    profiles::switch(&root, "default")?;
    let restored = Db::load(&profiles::active(&root)?)?;
    ensure!(display(restored.id()) == id && restored.status(&friend) == Some(Status::Friend));
    ensure!(restored.history(&friend, 10, "kept")?.len() == 1);
    drop(restored);
    let file = original.join("keys.dpapi");
    let tmp = original.join("keys.held");
    fs::rename(&file, &tmp)?;
    ensure!(profiles::active(&root).is_err() && Db::load(&original).is_err() && !file.exists());
    fs::write(&file, b"damaged")?;
    ensure!(Db::load(&original).is_err() && fs::read(&file)? == b"damaged");
    fs::remove_file(&file)?;
    fs::rename(tmp, file)?;
    fs::write(root.join("current"), "invalid")?;
    ensure!(profiles::active(&root).is_err());
    profiles::switch(&root, "default")?;
    ensure!(display(Db::load(&profiles::active(&root)?)?.id()) == id);
    fs::remove_dir_all(root)?;
    Ok(())
}

#[test]
fn android_poll_does_not_consume_errors() -> Result<()> {
    use crate::{mobile::*, net::Core};
    let path = std::env::temp_dir().join(format!("pt-check-{}", uid()));
    let c = Core::new(Db::load(&path)?, |_| {});
    let q = Notices::new();
    for v in ["", " null ", "  ", "NULL"] {
        q.push(v.into());
    }
    ensure!(q.pop().get("notice").is_none());
    q.push("Ошибка микрофона".into());
    q.push("Нет связи".into());
    for _ in 0..3 {
        ensure!(service(&c).get("notice").is_none());
        ensure!(state(&c, "", 0, 1)?.get("notice").is_none());
    }
    ensure!(q.pop()["notice"] == "Ошибка микрофона");
    ensure!(q.pop()["notice"] == "Нет связи");
    ensure!(q.pop().get("notice").is_none());
    drop(c);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn language_version_and_reporting() -> Result<()> {
    use crate::{accepted_version, i18n::*};
    assert!(choose(None, "ru_RU") && choose(None, "RU-ru"));
    assert!(!choose(None, "de-DE") && !choose(None, "") && !choose(Some("en"), "ru"));
    assert!(choose(Some("ru"), "en-US"));
    assert!(placeholder("My profile") && placeholder("Мой профиль"));
    assert!(!safe_error("Cannot read key /a/file") && !safe_error("Файл C:\\a.txt"));
    assert!(safe_error("Network error") && safe_error("Ошибка сети"));
    assert!(accepted_version(env!("CARGO_PKG_VERSION"))?);
    assert!(!accepted_version("0.4.1")? && !accepted_version("0.5.0-alpha.7")?);
    assert!(!accepted_version("0.5.0-beta.3")?);
    assert!(accepted_version("0.5.0")? && accepted_version("0.5.0-beta.6")?);
    assert!(accepted_version("0.5.0-01").is_err());
    Ok(())
}

#[test]
fn isolated_id_batch_restart_and_corruption() -> Result<()> {
    let root = std::env::temp_dir().join(format!("pt-batch-{}", uid()));
    let mut seen = std::collections::HashSet::new();
    for i in 0..128 {
        let dir = root.join(i.to_string());
        let id = Db::load(&dir)?.id();
        ensure!(seen.insert(id));
        ensure!(parse(&display(id))? == id);
        ensure!(Db::load(&dir)?.id() == id);
    }
    let dir = root.join("0");
    let file = dir.join("peertalk.db");
    for data in [b"invalid header".as_slice(), b""] {
        std::fs::write(&file, data)?;
        ensure!(Db::load(&dir).is_err());
        ensure!(std::fs::read(&file)? == data);
    }
    std::fs::remove_dir_all(root)?;
    Ok(())
}

#[test]
fn file_reservations_and_exact_length() -> Result<()> {
    let root = std::env::temp_dir().join(format!("pt-files-{}", uid()));
    let mut db = Db::load(&root)?;
    let peer = db.add(&display(iroh::SecretKey::from_bytes(&random()).public()))?;
    db.change(&peer, Status::Friend)?;
    let mut holds = Vec::new();
    for _ in 0..32 {
        if let Ok(guard) = db.reserve(MAX_FILE) {
            holds.push(guard);
        }
    }
    ensure!(!holds.is_empty() && holds.len() < 32);
    drop(holds);
    drop(db.reserve(MAX_FILE)?);
    ensure!(db.reserve(MAX_FILE + 1).is_err());
    for bad in [
        "NUL.txt",
        "LPT1",
        "com².foo",
        "..",
        ".hidden",
        "aux .txt",
        "name.",
        "a:b",
        "bad\u{202e}exe",
        "bad\u{200b}name",
        "a/b",
        "a\\b",
        "x ",
    ] {
        ensure!(db.prepare_file(bad.into(), false, 5).is_err());
    }
    let bytes = vec![7u8; 131_091];
    db.attach(
        &peer,
        "Чай.txt".into(),
        false,
        bytes.len() as u64,
        &bytes[..],
    )?;
    let e = db.next(&peer)?.unwrap();
    let mut extracted = Vec::new();
    db.extract(&e, &mut extracted)?;
    ensure!(extracted == bytes);
    let file = db.file(&e.token);
    let data = std::fs::read(&file)?;
    for damage in [&data[..data.len() - 1], &[data.as_slice(), b"x"].concat()] {
        std::fs::write(&file, damage)?;
        ensure!(db.extract(&e, std::io::sink()).is_err());
    }
    drop(db);
    std::fs::remove_dir_all(root)?;
    Ok(())
}

// Bounded, reproducible input variation. This is a regression test, not a
// substitute for continuous coverage-guided fuzzing.
#[test]
fn generated_paste_and_filename_boundaries() -> Result<()> {
    let alphabet = [
        'ч', 'a', '\r', '/', '\\', '\u{200b}', '🌱', '\u{202e}', '-', '?', ':', ' ',
    ];
    let mut seed = 712367u32;
    for n in 0..4096 {
        let mut value = String::new();
        for _ in 0..(n % 193) {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            value.push(alphabet[((seed >> 12) as usize) % alphabet.len()]);
        }
        let invalid = format!("PT-0{value}");
        ensure!(parse(&invalid).is_err());
        let mut entry = Body::new(String::new());
        entry.file = value;
        entry.size = 1;
        if entry.check().is_ok() {
            ensure!(safe_label(&entry.file));
            ensure!(std::path::Path::new(&entry.file).components().count() == 1);
            ensure!(entry.file.chars().count() <= 180);
        }
    }
    Ok(())
}

#[test]
fn friend_invites_preserve_identity() -> Result<()> {
    let key = iroh::SecretKey::from_bytes(&random::<32>());
    let pk = key.public();
    let code = invite::nearby_code(pk);
    assert_eq!(
        invite::as_code(&code.to_lowercase().replace('-', " ")),
        Some(code.clone())
    );
    assert!(invite::decode(&code).is_err());
    let link = invite::link(pk);
    let (plain, route, via) = invite::decode(&link)?;
    assert!(plain == pk && route.is_none() && via == 0);
    let relay_only = Routes {
        udp: vec![],
        tcp: vec![],
        until: chrono::Utc::now().timestamp() + 300,
    };
    assert!(invite::route_link(&key, &relay_only, 0).is_err());
    assert!(invite::route_link(&key, &relay_only, 5).is_err());
    for code in 1..=4 {
        let (id, _, via) = invite::decode(&invite::route_link(&key, &relay_only, code)?)?;
        assert!(
            id == pk && via == code && invite::relay_code(&invite::relay(code).unwrap()) == code
        );
    }
    assert_eq!(invite::decode(&display(pk))?.0, pk);
    let (side, qr) = invite::qr(pk)?;
    assert_eq!(qr.len(), side * side);
    assert!(qr[..4 * side].iter().all(|b| *b == 255));
    let mut hints = Routes {
        until: chrono::Utc::now().timestamp() + 3500,
        udp: vec!["192.168.1.4:1234".parse()?],
        tcp: vec!["[fd00::1]:4321".parse()?],
    };
    let signed = invite::route_link(&key, &hints, 2)?;
    assert!(signed.len() < invitation(&key, hints.clone())?.len());
    assert_eq!(invite::decode(&invitation(&key, hints.clone())?)?.0, pk);
    let (id, received, via) = invite::decode(&signed)?;
    assert!(id == pk && received.as_ref() == Some(&hints) && via == 2);
    for mut raw in [link, signed] {
        for n in 0..raw.len() {
            assert!(invite::decode(&raw[..n]).is_err())
        }
        raw.replace_range(28..29, if &raw[28..29] == "A" { "B" } else { "A" });
        assert!(invite::decode(&raw).is_err());
    }
    hints.until = chrono::Utc::now().timestamp() - 1;
    assert!(
        invite::route_link(&key, &hints, 0)
            .and_then(|s| invite::decode(&s))
            .is_err()
    );
    Ok(())
}
