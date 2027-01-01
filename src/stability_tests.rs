use crate::{db::*, net::*, vault::*};
use anyhow::{Result, ensure};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Result<Self> {
        let p = std::env::temp_dir().join(format!("pt-check-{}", uid()));
        std::fs::create_dir(&p)?;
        Ok(Self(p))
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn friend(db: &mut Db, id: &str) -> Result<()> {
    db.add(id)?;
    db.change(id, Status::Friend)
}
fn peer() -> String {
    display(iroh::SecretKey::from_bytes(&random()).public())
}

#[test]
fn missing_database_never_discards_files_or_identity() -> Result<()> {
    let root = Scratch::new()?;
    let mut db = Db::load(&root.0)?;
    let me = db.id();
    let id = peer();
    friend(&mut db, &id)?;
    let data = b"kept across a failed open";
    db.attach(&id, "keep.bin".into(), false, data.len() as u64, &data[..])?;
    let entry = db.history(&id, 1, "")?.pop().unwrap();
    let attachment = db.file(&entry.token);
    drop(db);
    let path = root.0.join("peertalk.db");
    let saved = root.0.join("detached.db");
    std::fs::rename(&path, &saved)?;
    ensure!(Db::load(&root.0).is_err() && !path.exists() && attachment.exists());
    // Also reject a valid unrelated SQLite database before any orphan cleanup.
    rusqlite::Connection::open(&path)?.execute_batch("CREATE TABLE other(x)")?;
    ensure!(Db::load(&root.0).is_err() && attachment.exists());
    std::fs::remove_file(&path)?;
    std::fs::rename(&saved, &path)?;
    let db = Db::load(&root.0)?;
    let mut recovered = vec![];
    db.extract(&db.history(&id, 1, "")?.pop().unwrap(), &mut recovered)?;
    ensure!(db.id() == me && recovered == data);
    Ok(())
}

#[test]
fn legacy_profile_migrates_but_incomplete_queue_keeps_attachments() -> Result<()> {
    use rusqlite::Connection;
    use std::fs;
    for history in [true, false] {
        let root = Scratch::new()?;
        let path = root.0.join("peertalk.db");
        let mut db = Db::load(&root.0)?;
        let me = db.id();
        let id = peer();
        friend(&mut db, &id)?;
        db.configure(Profile {
            history,
            ..db.profile.clone()
        })?;
        drop(db);
        // Reproduce the 0.1.x schema. Private sessions used a TEMP table.
        let sql = Connection::open(&path)?;
        sql.execute_batch("DROP TABLE withdrawn; DROP TABLE spool; DROP INDEX timeline;")?;
        if !history {
            sql.execute_batch("DROP TABLE msgs;")?;
        }
        drop(sql);
        let db = Db::load(&root.0)?;
        ensure!(db.id() == me && db.profile.history == history);
        db.attach(&id, "queue.txt".into(), false, 3, &b"abc"[..])?;
        let token = db.next(&id)?.unwrap().token;
        let attachment = db.file(&token);
        drop(db);
        let saved = root.0.join("complete.db");
        fs::copy(&path, &saved)?;
        for damage in [
            "DELETE FROM objects WHERE id='me'",
            "DROP TABLE msgs",
            "DROP TABLE spool",
        ] {
            Connection::open(&path)?.execute_batch(damage)?;
            let damaged = fs::read(&path)?;
            ensure!(Db::load(&root.0).is_err() && attachment.exists());
            ensure!(fs::read(&path)? == damaged);
            fs::copy(&saved, &path)?;
        }
        let db = Db::load(&root.0)?;
        let mut data = vec![];
        db.extract(&db.next(&id)?.unwrap(), &mut data)?;
        ensure!(db.id() == me && data == b"abc");
    }
    Ok(())
}

#[test]
fn departure_is_not_a_receipt() -> Result<()> {
    let root = Scratch::new()?;
    let mut db = Db::load(&root.0)?;
    let a = peer();
    let b = peer();
    for p in [&a, &b] {
        friend(&mut db, p)?;
    }
    let room = db.new_room("room".into(), String::new(), vec![a.clone(), b.clone()])?;
    for p in [&a, &b] {
        db.apply_roster(
            p,
            &Roster {
                id: room.clone(),
                revision: 1,
                state: 1,
                description: None,
            },
        )?;
    }
    let msg = Body::new("first".into());
    db.record(&room, &msg, true, "")?;
    let entry = db.get(&room, &msg.uid, true)?.unwrap();
    db.apply_roster(
        &b,
        &Roster {
            id: room.clone(),
            revision: 1,
            state: 2,
            description: None,
        },
    )?;
    db.prune_room(&room)?;
    assert_eq!(db.count(&room, true, 0)?, 1);
    db.group_ack(&a, &entry.body)?;
    let final_state = db.get(&room, &msg.uid, true)?.unwrap().state;
    assert_eq!(final_state, 3, "departed recipient did not acknowledge");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn outbox_256_without_disconnect() -> Result<()> {
    let root = Scratch::new()?;
    let mut a = Db::load(&root.0.join("a"))?;
    let mut b = Db::load(&root.0.join("b"))?;
    let ia = display(a.id());
    let ib = display(b.id());
    for db in [&mut a, &mut b] {
        db.profile.lan = false;
        db.profile.lan_only = true;
    }
    friend(&mut a, &ib)?;
    friend(&mut b, &ia)?;
    let a = Core::new(a, |_| {});
    let b = Core::new(b, |_| {});
    let (ea, eb) = tokio::try_join!(start(a.clone()), start(b.clone()))?;
    a.routes.lock().unwrap().insert(ib.clone(), eb.addr());
    b.routes.lock().unwrap().insert(ia.clone(), ea.addr());
    a.retry();
    b.retry();
    tokio::time::timeout(Duration::from_secs(10), async {
        while !a.mesh(&ib) || !b.mesh(&ia) {
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let link = a.online(&ib).unwrap().conn;
    {
        let db = a.db();
        for i in 0..256 {
            db.record(&ib, &Body::new(format!("message {i}")), true, "")?;
        }
        assert!(db.record(&ib, &Body::new("full".into()), true, "").is_err());
    }
    let start = Instant::now();
    a.wake(&ib);
    while a.db().count(&ib, true, 0)? > 0 {
        ensure!(
            link.close_reason().is_none(),
            "connection lost after {} incoming",
            b.db().count(&ia, false, 0)?
        );
        ensure!(start.elapsed() < Duration::from_secs(35));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let received = b.db().history(&ia, 300, "")?;
    assert_eq!(received.len(), 256);
    for (i, entry) in received.iter().enumerate() {
        assert_eq!(entry.body.text, format!("message {i}"));
    }
    println!("256 messages incl. ACK {:?}", start.elapsed());
    tokio::join!(ea.close(), eb.close());
    Ok(())
}

#[test]
#[ignore = "durable SQLite stress on disposable profiles"]
fn history_and_replay_10000() -> Result<()> {
    let root = Scratch::new()?;
    let mut db = Db::load(&root.0)?;
    let id = peer();
    friend(&mut db, &id)?;
    for _ in 1..300 {
        friend(&mut db, &peer())?;
    }
    let begin = Instant::now();
    for n in 0..10000 {
        let mut b = Body::new(format!("message {n}"));
        b.uid = format!("{n:032x}");
        assert!(db.record(&id, &b, false, "")?);
        assert!(!db.record(&id, &b, false, "")?);
    }
    println!("insert+duplicate {:?}", begin.elapsed());
    drop(db);
    let begin = Instant::now();
    let db = Db::load(&root.0)?;
    println!("reopen {:?}", begin.elapsed());
    assert_eq!(db.contacts.len(), 300);
    let begin = Instant::now();
    for _ in 0..100 {
        assert_eq!(db.history(&id, 60, "")?.len(), 60);
    }
    println!("100 latest windows {:?}", begin.elapsed());
    let begin = Instant::now();
    assert!(db.history(&id, 50, "nothing matches")?.is_empty());
    println!("full search {:?}", begin.elapsed());
    let begin = Instant::now();
    for _ in 0..100 {
        assert!(db.next(&id)?.is_none());
    }
    println!("100 empty outbox queries {:?}", begin.elapsed());
    let mut cursor = None;
    for page in 0..200 {
        let rows = db.history_before(&id, cursor, 50, "")?;
        assert_eq!(rows.len(), 50);
        assert_eq!(rows[0].body.text, format!("message {}", 9950 - 50 * page));
        cursor = Some(rows[0].rowid);
    }
    assert!(db.history_before(&id, cursor, 50, "")?.is_empty());
    for n in 0..10000 {
        let msg = db.get(&id, &format!("{n:032x}"), false)?.unwrap();
        assert_eq!(msg.body.text, format!("message {n}"));
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "10,000 durable messages through two real local QUIC endpoints"]
async fn wire_and_receipts_10000() -> Result<()> {
    let root = Scratch::new()?;
    let new = |tag: &str| -> Result<Shared> {
        let mut db = Db::load(&root.0.join(tag))?;
        db.profile.lan_only = true;
        db.profile.lan = false;
        Ok(Core::new(db, |_| {}))
    };
    let (a, b) = (new("a")?, new("b")?);
    let aid = display(a.db().id());
    let bid = display(b.db().id());
    ensure!(aid != bid);
    let (ea, eb) = tokio::try_join!(start(a.clone()), start(b.clone()))?;
    a.routes.lock().unwrap().insert(bid.clone(), eb.addr());
    b.routes.lock().unwrap().insert(aid.clone(), ea.addr());
    friend(&mut a.db(), &bid)?;
    friend(&mut b.db(), &aid)?;
    a.retry();
    b.retry();
    tokio::time::timeout(Duration::from_secs(15), async {
        while !a.mesh(&bid) || !b.mesh(&aid) {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await?;
    let begin = Instant::now();
    let mut elapsed = Vec::new();
    for batch in 0..100 {
        let (sender, to) = if batch % 2 == 0 {
            (&a, &bid)
        } else {
            (&b, &aid)
        };
        let then = Instant::now();
        for i in 0..100 {
            let body = Body::new(format!("wire-{}", 100 * batch + i));
            ensure!(sender.db().record(to, &body, true, "")?);
        }
        sender.wake(to);
        tokio::time::timeout(Duration::from_secs(60), async {
            while sender.db().next(to)?.is_some() {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        elapsed.push(then.elapsed().as_millis());
        if batch % 10 == 9 {
            println!(
                "acked={} elapsed_ms={}",
                100 * (batch + 1),
                begin.elapsed().as_millis()
            );
        }
    }
    elapsed.sort_unstable();
    println!(
        "100-message batches median_ms={} p95_ms={}",
        (elapsed[49] + elapsed[50]) / 2,
        elapsed[94]
    );
    for (core, id, first) in [(&a, &bid, true), (&b, &aid, false)] {
        let rows = core.db().history(id, 10001, "")?;
        ensure!(rows.len() == 10000);
        for (n, row) in rows.iter().enumerate() {
            ensure!(
                row.body.text == format!("wire-{n}") && row.own == ((n / 100 % 2 == 0) == first)
            );
            ensure!(!row.own || row.state > 0);
        }
    }
    tokio::join!(ea.close(), eb.close());
    Ok(())
}

#[test]
fn portable_full_backup() -> Result<()> {
    let root = Scratch::new()?;
    let dir = root.0.join("default");
    let mut db = Db::load(&dir)?;
    let id = peer();
    friend(&mut db, &id)?;
    db.record(&id, &Body::new("private payload".into()), false, "")?;
    let file = vec![43; CHUNK * 2 + 217];
    db.attach(&id, "piece.bin".into(), false, file.len() as u64, &file[..])?;
    let path = root.0.join("full.ptbackup");
    let pass = "disposable test 12345";
    let save = || archive::save(&path, pass, &dir, &db.keys.secret.to_bytes(), &db.keys.key);
    save()?;
    assert!(save().is_err());
    let mut raw = std::fs::read(&path)?;
    assert!(!raw.windows(id.len()).any(|s| s == id.as_bytes()));
    assert!(archive::prepare(&root.0, &path, "wrong disposable password").is_err());
    let mut pending = archive::prepare(&root.0, &path, pass)?;
    assert_eq!(profiles::active(&root.0)?, dir);
    pending.commit(&root.0)?;
    let active = profiles::active(&root.0)?;
    let target = Db::load(&active)?;
    assert_eq!(db.id(), target.id());
    assert_eq!(target.status(&id), Some(Status::Friend));
    let entries = target.history(&id, 50, "")?;
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].body.text, "private payload");
    let mut restored = vec![];
    target.extract(&entries[1], &mut restored)?;
    assert_eq!(restored, file);
    std::fs::write(&path, &raw[..raw.len() - 1])?;
    assert!(archive::prepare(&root.0, &path, pass).is_err());
    raw[1024] ^= 1;
    std::fs::write(&path, &raw)?;
    assert!(archive::prepare(&root.0, &path, pass).is_err());
    assert_eq!(profiles::active(&root.0)?, active);
    assert!(
        !std::fs::read_dir(&root.0)?
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with(".restore-"))
    );
    Ok(())
}

#[test]
fn crash_recovery_and_full_database() -> Result<()> {
    use rusqlite::Connection;
    const CHILD: &str = "PT_ISOLATED_CRASH_WORKER";
    if std::env::var_os(CHILD).is_some() {
        // A standalone worker creates its own private test database only.
        let child = Scratch::new()?;
        let mut db = Db::load(&child.0)?;
        let id = peer();
        friend(&mut db, &id)?;
        db.record(&id, &Body::new("durable".into()), false, "")?;
        drop(db);
        let sql = Connection::open(child.0.join("peertalk.db"))?;
        sql.execute_batch("PRAGMA cache_size=1;BEGIN IMMEDIATE;DELETE FROM msgs;CREATE TABLE dirty(data BLOB);INSERT INTO dirty VALUES(zeroblob(1048576));")?;
        println!("WORKER {}", child.0.file_name().unwrap().to_str().unwrap());
        std::io::Write::flush(&mut std::io::stdout())?;
        std::process::exit(37)
    }
    let result = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "stability_tests::crash_recovery_and_full_database",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .output()?;
    assert_eq!(result.status.code(), Some(37));
    let log = String::from_utf8(result.stdout)?;
    let tag = log
        .lines()
        .find_map(|l| l.split_once("WORKER ").map(|(_, s)| s))
        .unwrap();
    ensure!(tag.strip_prefix("pt-check-").is_some_and(valid_uid));
    let root = Scratch(std::env::temp_dir().join(tag));
    let db = Db::load(&root.0)?;
    let id = db.contacts.keys().next().unwrap().clone();
    assert_eq!(db.history(&id, 10, "")?[0].body.text, "durable");
    assert!(Db::load(&root.0).is_err());
    let sql = Connection::open(root.0.join("peertalk.db"))?;
    let pages: i64 = sql.query_row("PRAGMA page_count", [], |r| r.get(0))?;
    sql.execute_batch(&format!("PRAGMA max_page_count={pages};"))?;
    let err = sql
        .execute("INSERT INTO objects VALUES('test',zeroblob(1048576))", [])
        .unwrap_err();
    assert_eq!(err.sqlite_error_code(), Some(rusqlite::ErrorCode::DiskFull));
    drop(sql);
    assert!(db.record(&id, &Body::new("after".into()), false, "")?);
    drop(db);
    assert_eq!(Db::load(&root.0)?.history(&id, 10, "")?.len(), 2);
    Ok(())
}

#[test]
#[ignore = "maximum valid attachment on an isolated disk profile"]
fn large_file() -> Result<()> {
    let root = Scratch::new()?;
    let mut db = Db::load(&root.0)?;
    let id = peer();
    friend(&mut db, &id)?;
    let data = vec![31u8; MAX_FILE as usize];
    db.attach(&id, "limit.bin".into(), false, MAX_FILE, &data[..])?;
    assert!(
        db.prepare_file("over.bin".into(), false, MAX_FILE + 1)
            .is_err()
    );
    let entry = db.history(&id, 1, "")?.pop().unwrap();
    let mut hash = blake3::Hasher::new();
    db.extract(&entry, &mut hash)?;
    assert_eq!(hash.finalize(), blake3::hash(&data));
    std::fs::OpenOptions::new()
        .write(true)
        .open(db.file(&entry.token))?
        .set_len(11)?;
    assert!(db.extract(&entry, std::io::sink()).is_err());
    Ok(())
}

#[test]
fn parser_corpus() -> Result<()> {
    let key = iroh::SecretKey::from_bytes(&random());
    let route = invite::route_link(
        &key,
        &Routes {
            udp: vec![std::net::SocketAddr::from(([192, 0, 2, 1], 43210))],
            tcp: vec![],
            until: chrono::Utc::now().timestamp() + 60,
        },
        0,
    )?;
    let count = std::env::var("PT_FUZZ_CASES")
        .ok()
        .and_then(|x| x.parse::<usize>().ok())
        .unwrap_or(4096)
        .clamp(32, 1_000_000);
    let corpus = [
        route.into_bytes(),
        invite::link(key.public()).into_bytes(),
        serde_json::to_vec(&Body::new("hello".into()))?,
        vec![255, 216, 255, 224, 0, 16, 74, 70, 73, 70, 0],
    ];
    let mut seed = 39u64;
    for n in 0..count {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let mut sample = corpus[n % corpus.len()].clone();
        let i = (seed >> 16) as usize % sample.len();
        match n / 4 % 3 {
            0 => sample.truncate(i),
            1 => sample[i] ^= (seed >> 32) as u8,
            _ => sample.splice(i..i, seed.to_le_bytes()).for_each(drop),
        }
        let text = String::from_utf8_lossy(&sample);
        let _ = invite::decode(&text);
        let _ = decode_target(&text);
        if let Ok(body) = serde_json::from_slice::<Body>(&sample) {
            let _ = body.check();
        }
        let _ = crate::screen::decode(&sample);
    }
    println!("mutation cases {count}");
    Ok(())
}
