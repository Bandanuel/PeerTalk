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
