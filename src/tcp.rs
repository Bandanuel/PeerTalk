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
                        let _ = run(c, e, id, s, false, Some(slot), live).await;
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
    let raw = TcpStream::connect(addr).await?;
    let mut cfg = libp2p_tls::make_client_config(&keys(c)?, Some(peer(pk)?))?;
    cfg.key_log = Arc::new(rustls::NoKeyLog);
    cfg.alpn_protocols = vec![TCP_LIVE.to_vec(), TCP_ALPN.to_vec()];
    let mut s = TlsConnector::from(Arc::new(cfg))
        .connect(addr.ip().into(), raw)
        .await?;
    ensure!(
        matches!(s.get_ref().1.alpn_protocol(), Some(TCP_ALPN | TCP_LIVE)),
        crate::i18n::t("tcp_version")
    );
    let me = c.db().id();
    s.write_all(me.as_bytes()).await?;
    Ok(s)
}
pub(super) async fn run<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    c: Shared,
    e: Endpoint,
    id: String,
    stream: S,
    outbound: bool,
    slot: Option<tokio::sync::OwnedSemaphorePermit>,
    live: bool,
) -> Result<()> {
    let (mut r, mut w) = tokio::io::split(stream);
    c.db().remote(&id)?;
    c.trace(
        &id,
        if live {
            "TCP_TLS_PROTOCOL_3"
        } else {
            "TCP_TLS_PROTOCOL_2"
        },
    );
    let result = timeout(
        Duration::from_secs(14),
        sync::first(&c, &id, outbound, &mut w, &mut r),
    )
    .await;
    if !matches!(result, Ok(Ok(_))) {
        c.trace(&id, "TCP_CONTACT_HANDSHAKE_FAILED");
    }
    let stage = result??;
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
        let mut budget = 0;
        let mut since = Instant::now();
        loop {
            if since.elapsed() > Duration::from_secs(10) {
                budget = 0;
                since = Instant::now();
            }
            budget += 1;
            ensure!(budget < 180, crate::i18n::t("request_limit"));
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
        c.dial.notify_one();
        c.changed();
    }
    Ok(())
}
