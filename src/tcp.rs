//! Optional direct TCP path for chat and attachments. Mutual libp2p TLS 1.3,
//! bound to the very same Ed25519 key as Iroh. No plaintext negotiation.
use super::*;
use libp2p_identity::{Keypair, PeerId, PublicKey, ed25519};
use std::net::SocketAddr;
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{TlsAcceptor, TlsConnector, rustls};
pub(super) const TCP_LIVE: &[u8] = b"peertalk/tcp/3";
const TCP_ALPN: &[u8] = b"peertalk/tcp/2";
pub(super) struct Live {
    pub wake: Arc<Notify>,
    pub stop: Arc<Notify>,
    pub lost: Arc<Notify>,
    tag: String,
    preferred: bool,
}
fn peer(key: iroh::EndpointId) -> Result<PeerId> {
    Ok(PublicKey::from(ed25519::PublicKey::try_from_bytes(key.as_bytes())?).to_peer_id())
}
fn keys(c: &Core) -> Result<Keypair> {
    Ok(Keypair::ed25519_from_bytes(c.db().keys.secret.to_bytes())?)
}
pub(super) async fn listen(c: &Shared, e: &Endpoint) -> Result<Vec<(bool, u16)>> {
    let mut cfg = libp2p_tls::make_server_config(&keys(c)?)?;
    cfg.alpn_protocols = vec![TCP_LIVE.to_vec(), TCP_ALPN.to_vec()];
    cfg.key_log = Arc::new(rustls::NoKeyLog);
    let accept = TlsAcceptor::from(Arc::new(cfg));
    let permits = Arc::new(Semaphore::new(12));
    let mut ports = vec![];
    for mut sock in e.bound_sockets() {
        if ports.iter().any(|(v, _)| *v == sock.is_ipv4()) {
            continue;
        }
        sock.set_port(c.mode.tcp_port);
        let listener = match TcpListener::bind(sock).await {
            Ok(l) => l,
            Err(_) => {
                sock.set_port(0);
                let Ok(l) = TcpListener::bind(sock).await else {
                    continue;
                };
                l
            }
        };
        ports.push((sock.is_ipv4(), listener.local_addr()?.port()));
        let gate = permits.clone();
        let accept = accept.clone();
        let c = c.clone();
        let e = e.clone();
        tokio::spawn(async move {
            loop {
                let stream = tokio::select! {v=listener.accept()=>match v{Ok((s,_))=>s,Err(_)=>{sleep(Duration::from_secs(1)).await;continue}},_=e.closed()=>break};
                let Ok(slot) = gate.clone().try_acquire_owned() else {
                    continue;
                };
                let accept = accept.clone();
                let c = c.clone();
                let e = e.clone();
                tokio::spawn(async move {
                    let init = async {
                        let mut s = accept.accept(stream).await?;
                        ensure!(
                            matches!(s.get_ref().1.alpn_protocol(), Some(TCP_ALPN | TCP_LIVE)),
                            crate::i18n::t("tcp_version")
                        );
                        let cert = s
                            .get_ref()
                            .1
                            .peer_certificates()
                            .and_then(|a| a.first())
                            .context("TLS")?;
                        let observed = libp2p_tls::certificate::parse(cert)?.peer_id();
                        let mut raw = [0u8; 32];
                        s.read_exact(&mut raw).await?;
                        let key = iroh::EndpointId::from_bytes(&raw)?;
                        ensure!(
                            peer(key)? == observed && key != c.db().id(),
                            crate::i18n::t("invalid_key")
                        );
                        Ok::<_, anyhow::Error>((s, display(key)))
                    };
                    if let Ok(Ok((s, id))) = timeout(Duration::from_secs(8), init).await {
                        let live = s.get_ref().1.alpn_protocol() == Some(TCP_LIVE);
                        let _ = run(c, e, id, s, None, Some(slot), live).await;
                    }
                });
            }
        });
    }
    Ok(ports)
}
pub(super) async fn connect(
    c: &Shared,
    pk: iroh::EndpointId,
    addr: SocketAddr,
) -> Result<tokio_rustls::client::TlsStream<TcpStream>> {
    let id = display(pk);
    let raw = timeout(Duration::from_secs(6), TcpStream::connect(addr))
        .await
        .inspect_err(|_| c.trace(&id, "TCP_TIMEOUT"))?
        .inspect_err(|error| {
            c.trace(
                &id,
                match error.kind() {
                    std::io::ErrorKind::ConnectionRefused => "TCP_REFUSED",
                    std::io::ErrorKind::TimedOut => "TCP_TIMEOUT",
                    std::io::ErrorKind::NetworkUnreachable
                    | std::io::ErrorKind::HostUnreachable => "TCP_UNREACHABLE",
                    _ => "TCP_CONNECT_FAILED",
                },
            );
        })?;
    c.trace(&id, "TCP_CONNECTED");
    let mut cfg = libp2p_tls::make_client_config(&keys(c)?, Some(peer(pk)?))?;
    cfg.key_log = Arc::new(rustls::NoKeyLog);
    cfg.alpn_protocols = vec![TCP_LIVE.to_vec(), TCP_ALPN.to_vec()];
    let mut s = timeout(
        Duration::from_secs(7),
        TlsConnector::from(Arc::new(cfg)).connect(addr.ip().into(), raw),
    )
    .await
    .inspect_err(|_| c.trace(&id, "TLS_TIMEOUT"))?
    .inspect_err(|_| c.trace(&id, "TLS_HANDSHAKE_FAILED"))?;
    if !matches!(s.get_ref().1.alpn_protocol(), Some(TCP_ALPN | TCP_LIVE)) {
        c.trace(&id, "TLS_PROTOCOL_MISMATCH")
    }
    ensure!(
        matches!(s.get_ref().1.alpn_protocol(), Some(TCP_ALPN | TCP_LIVE)),
        crate::i18n::t("tcp_version")
    );
    let me = c.db().id();
    s.write_all(me.as_bytes()).await?;
    Ok(s)
}
pub(super) async fn handshake<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    c: &Core,
    id: &str,
    stream: S,
    outbound: bool,
    live: bool,
) -> Result<(S, sync::Stage)> {
    let (mut r, mut w) = tokio::io::split(stream);
    c.db().remote(id)?;
    c.trace(
        id,
        if live {
            "TCP_TLS_PROTOCOL_3"
        } else {
            "TCP_TLS_PROTOCOL_2"
        },
    );
    let result = timeout(
        // A standby inbound socket can wait through the 15 s QUIC exchange.
        Duration::from_secs(if outbound { 14 } else { 22 }),
        sync::first(c, id, outbound, &mut w, &mut r),
    )
    .await;
    if !matches!(result, Ok(Ok(_))) {
        c.trace(
            id,
            if result.is_err() {
                "TCP_CONTACT_TIMEOUT"
            } else {
                "TCP_CONTACT_HANDSHAKE_FAILED"
            },
        );
    }
    let stage = result??;
    Ok((r.unsplit(w), stage))
}
pub(super) async fn run<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    c: Shared,
    e: Endpoint,
    id: String,
    stream: S,
    first: Option<sync::Stage>,
    slot: Option<tokio::sync::OwnedSemaphorePermit>,
    live: bool,
) -> Result<()> {
    let outbound = first.is_some();
    let (stream, stage) = match first {
        Some(stage) => (stream, stage),
        None => handshake(&c, &id, stream, false, live).await?,
    };
    let (mut r, mut w) = tokio::io::split(stream);
    drop(slot);
    c.dial.notify_one();
    c.routing.success(&id);
    let ok = match stage {
        sync::Stage::Ready => true,
        sync::Stage::Hold if live => {
            tokio::select! {v=sync::follow(&c,&id,outbound,&mut w,&mut r)=>v?,_=e.closed()=>false}
        }
        _ => false,
    };
    if !ok {
        c.trace(&id, "CONTACT_WAIT_OR_DECLINED");
    }
    if !ok || c.online(&id).is_some() {
        let _ = w.shutdown().await;
        return Ok(());
    }
    let preferred = (c.db().id() < parse(&id)?) == outbound;
    let tag = uid();
    let wake = Arc::new(Notify::new());
    let stop = Arc::new(Notify::new());
    let lost = Arc::new(Notify::new());
    {
        let mut map = c.tcp.lock().unwrap();
        if map.get(&id).is_some_and(|old| old.preferred || !preferred) {
            return Ok(());
        }
        if let Some(old) = map.insert(
            id.clone(),
            Live {
                tag: tag.clone(),
                wake: wake.clone(),
                stop: stop.clone(),
                lost: lost.clone(),
                preferred,
            },
        ) {
            old.stop.notify_one();
        }
    }
    // Preserve the authenticated TCP session until QUIC actually succeeds.
    if outbound {
        c.connecting.lock().unwrap().remove(&id);
    }
    c.trace(&id, "TCP_TLS_READY");
    c.dial.notify_one();
    c.changed();
    // One request and one response per turn. Both sides get a bounded slot
    // even when one sender has a long offline queue.
    let io = async {
        let mut pace = RequestWindow::new(if outbound { 165 } else { 179 });
        loop {
            pace.acquire().await;
            let mut busy = false;
            if !outbound {
                busy = process(&c, &id, &mut w, &mut r).await?;
            }
            let item = c.db().next(&id)?;
            let dur = if item.as_ref().is_some_and(|e| e.body.size > 0) {
                300
            } else {
                20
            };
            busy |= item.is_some();
            timeout(
                Duration::from_secs(dur),
                transmit(&c, &id, item, &mut w, &mut r),
            )
            .await??;
            if outbound {
                busy |= process(&c, &id, &mut w, &mut r).await?;
            }
            c.routing.pong(&id);
            if outbound && !busy {
                tokio::select! {_=wake.notified()=>(),_=sleep(Duration::from_secs(2))=>()}
            }
        }
        #[allow(unreachable_code)]
        Ok::<(), anyhow::Error>(())
    };
    tokio::select! {_=io=>(),_=stop.notified()=>(),_=e.closed()=>()}
    let mut map = c.tcp.lock().unwrap();
    if map.get(&id).is_some_and(|x| x.tag == tag) {
        map.remove(&id);
        drop(map);
        c.trace(&id, "TCP_TLS_LOST");
        c.routing.lost(&id);
        // Only a QUIC upgrade for this exact TCP session should yield to
        // a fresh dial. Replaced sessions must not stop a newer connection.
        lost.notify_one();
        c.dial.notify_one();
        c.changed();
    }
    Ok(())
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn authenticated_tcp_without_contact_reply_keeps_quic() -> Result<()> {
    let dir = std::env::temp_dir().join(format!("pt-reverse-fallback-{}", uid()));
    let new = |name: &str| -> Result<Shared> {
        let mut db = Db::load(&dir.join(name))?;
        db.profile.lan_only = true;
        db.profile.lan = false;
        Ok(Core::new(db, |_| {}))
    };
    let a = new("a")?;
    let b = new("b")?;
    let aid = display(a.db().id());
    let bid = display(b.db().id());
    let remote_builder = builder(&b.db())?;
    let remote = remote_builder.bind().await?;
    let udp = remote
        .bound_sockets()
        .into_iter()
        .find(SocketAddr::is_ipv4)
        .context("udp")?
        .port();
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
    let target = listener.local_addr()?;
    let mut cfg = libp2p_tls::make_server_config(&keys(&b)?)?;
    cfg.alpn_protocols = vec![TCP_LIVE.to_vec()];
    let accept = TlsAcceptor::from(Arc::new(cfg));
    let server = remote.clone();
    let peer = b.clone();
    let task = tokio::spawn(async move {
        // Accept the QUIC connection only after TLS authentication has
        // succeeded and the first PeerTalk request has reached the socket.
        let (stream, _) = listener.accept().await?;
        let mut s = accept.accept(stream).await?;
        let mut buf = [0u8; 36];
        s.read_exact(&mut buf).await?;
        drop(s);
        let conn = server
            .accept()
            .await
            .context("no incoming connection")?
            .await?;
        let stage = negotiate(&peer, &conn, false).await?;
        after_negotiation(peer, conn, false, stage).await
    });
    let hints = Routes {
        udp: vec![SocketAddr::from(([127, 0, 0, 1], udp))],
        tcp: vec![target],
        until: chrono::Utc::now().timestamp() + 90,
    };
    {
        let mut db = a.db();
        db.add(&bid)?;
        // A synthetic internal route. External invitations reject loopback.
        db.contacts.get_mut(&bid).unwrap().sync.route = Some(hints);
    }
    let local = start(a.clone()).await?;
    timeout(Duration::from_secs(9), async {
        while a.db().status(&bid) != Some(Status::Delivered) {
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await?;
    assert!(b.db().status(&aid) == Some(Status::Incoming));
    let log = a.timeline(&bid);
    assert!(
        log.contains("TCP_CONTACT_FALLBACK_QUIC")
            && log.contains("QUIC_AUTH_OK")
            && log.contains("CONTACT_RECEIPT")
    );
    assert_eq!(log.matches("ATTEMPT_").count(), 1);
    task.abort();
    tokio::join!(local.close(), remote.close());
    Ok(())
}
