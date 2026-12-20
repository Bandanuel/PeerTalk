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
    let mut p = db.profile.clone();
    p.history = false;
    db.configure(p.clone())?;
    drop(db);
    let mut db = Db::load(&path)?;
    assert!(db.history(&peer, 10, "")?.is_empty());
    db.record(&peer, &Body::new("temporary".into()), true, "")?;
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
        let alpn = b"peertalk/1";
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
        let socket = UdpSocket::bind((dst.ip(), 0)).await?;
        let route = socket.local_addr()?;
        let captured = Arc::new(Mutex::new(Vec::new()));
        let buffer = captured.clone();
        let forward = tokio::spawn(async move {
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
    assert!(!crate::diagnostic("Ошибка сети").contains("PT-"));
}
