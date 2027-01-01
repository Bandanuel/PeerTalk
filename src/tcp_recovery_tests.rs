use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn tcp_loss_during_quic_upgrade_reopens_tls() -> Result<()> {
    let root = std::env::temp_dir().join(format!("pt-tcp-recovery-{}", uid()));
    let new = |name: &str| -> Result<Shared> {
        let mut db = Db::load(&root.join(name))?;
        db.profile.lan_only = true;
        db.profile.lan = false;
        Ok(Core::new(db, |_| {}))
    };
    let a = new("a")?;
    let b = new("b")?;
    let aid = display(a.db().id());
    let bid = display(b.db().id());
    b.db().add(&aid)?;
    b.db().change(&aid, Status::Friend)?;

    // The peer can accept TLS, but has no scheduler to dial us back.
    // Hold a separate UDP port open without answering the QUIC Initial.
    let config = builder(&b.db())?;
    let server = config.bind().await?;
    let port = tcp::listen(&b, &server)
        .await?
        .into_iter()
        .find(|p| p.0)
        .context("IPv4 listener")?
        .1;
    let silent = std::net::UdpSocket::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
    {
        let mut db = a.db();
        db.add(&bid)?;
        db.change(&bid, Status::Friend)?;
        db.contacts.get_mut(&bid).unwrap().sync.route = Some(Routes {
            udp: vec![silent.local_addr()?],
            tcp: vec![SocketAddr::from(([127, 0, 0, 1], port))],
            until: chrono::Utc::now().timestamp() + 90,
        });
    }
    let client = start(a.clone()).await?;
    let result = async {
        timeout(Duration::from_secs(6), async {
            while !a.connected(&bid) || !b.connected(&aid) {
                sleep(Duration::from_millis(20)).await;
            }
            // Run the scheduled upgrade now instead of waiting 35 seconds.
            a.routing.expedite(&bid);
            a.dial.notify_one();
            while !a
                .timeline(&bid)
                .rsplit_once("DIAL_QUIC_UPGRADE")
                .is_some_and(|(_, tail)| tail.contains("QUIC_START"))
            {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .context("TLS and pending QUIC upgrade")?;

        let began = Instant::now();
        a.tcp.lock().unwrap()[&bid].stop.notify_one();
        // No retry command or network-change signal. Both queued messages
        // must be received and acknowledged over the replacement session.
        timeout(Duration::from_secs(6), async {
            while !a.timeline(&bid).contains("TCP_TLS_LOST") {
                sleep(Duration::from_millis(20)).await;
            }
            a.db().record(&bid, &Body::new("to b".into()), true, "")?;
            b.db().record(&aid, &Body::new("to a".into()), true, "")?;
            while a.db().count(&bid, true, 0)? != 0 || b.db().count(&aid, true, 0)? != 0 {
                sleep(Duration::from_millis(20)).await;
            }
            Ok::<(), anyhow::Error>(())
        })
        .await
        .context("automatic TLS recovery and receipts")??;
        println!(
            "TLS recovery and both ACKs in {} ms",
            began.elapsed().as_millis()
        );
        let log = a.timeline(&bid);
        ensure!(log.matches("TCP_TLS_READY").count() == 2 && !log.contains("DIAL_TIMEOUT"));
        ensure!(a.db().count(&bid, false, 0)? == 1 && b.db().count(&aid, false, 0)? == 1);
        Ok(())
    }
    .await;
    tokio::join!(client.close(), server.close());
    drop((a, b));
    for _ in 0..100 {
        if std::fs::remove_dir_all(&root).is_ok() {
            break;
        }
        sleep(Duration::from_millis(20)).await;
    }
    ensure!(!root.exists());
    result
}
