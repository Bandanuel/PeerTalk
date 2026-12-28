use crate::{db::*, sound::Audio, vault::*};
use anyhow::{Context, Result, anyhow, ensure};
use iroh::{
    Endpoint, EndpointAddr, RelayMode, Watcher,
    address_lookup::{PkarrPublisher, PkarrResolver},
    endpoint::{Connection, presets},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{Notify, Semaphore},
    time::{sleep, timeout},
};
#[path = "routes.rs"]
mod routes;
#[path = "sync.rs"]
mod sync;
#[path = "tcp.rs"]
mod tcp;
use routes::*;
const LIVE: &[u8] = b"peertalk/4";
pub fn supports_mesh(p: &[u8]) -> bool {
    p == LIVE || p == MESH
}
pub const MESH: &[u8] = b"peertalk/3";
const ALPN: &[u8] = b"peertalk/2";
const LEGACY: &[u8] = b"peertalk/1";
const HEADER: usize = 65536;
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Packet {
    Item(Body),
    Roster(Roster),
    Presence(bool),
    Read(String, u32),
    Ping,
}
#[derive(Serialize, Deserialize)]
enum Reply {
    Ok,
    Ready,
}
#[derive(Clone)]
pub struct Link {
    pub dnd: bool,
    pub grants: Arc<Mutex<HashSet<String>>>,
    pub conn: Connection,
    outbound: bool,
    notify: Arc<Notify>,
    pub typing: Option<Instant>,
}
pub enum Event {
    Video(Vec<u8>),
    Shortcut(usize),
    Refresh,
    Alert(&'static str),
    Error(String),
    Network(String),
}
type Transfer = (String, u64, Arc<Notify>);
pub struct Core {
    db: Mutex<Db>,
    pub links: Mutex<HashMap<String, Link>>,
    dial: Notify,
    retry: Notify,
    pub routing: Routing,
    incoming_requests: Mutex<Vec<Instant>>,
    pub mode: Profile,
    tcp: Mutex<HashMap<String, tcp::Live>>,
    transfers: Mutex<HashMap<String, Transfer>>,
    diag: PathBuf,
    logs: Mutex<()>,
    connecting: Mutex<HashMap<String, Arc<Notify>>>,
    waiting: Mutex<HashMap<String, Arc<Notify>>>,
    generation: tokio::sync::watch::Sender<()>,
    // A new usable path is not a destructive interface change.
    available: tokio::sync::watch::Sender<()>,
    pub presence: Notify,
    pub sound: Audio,
    pub emit: Box<dyn Fn(Event) + Send + Sync>,
    pub routes: Mutex<HashMap<String, EndpointAddr>>,
    pub network: Mutex<String>,
}
pub type Shared = Arc<Core>;
impl Core {
    pub fn new(db: Db, emit: impl Fn(Event) + Send + Sync + 'static) -> Shared {
        Arc::new(Self {
            presence: Notify::new(),
            mode: db.profile.clone(),
            routing: Routing::default(),
            incoming_requests: Mutex::default(),
            tcp: Default::default(),
            diag: db.dir.join("diagnostics.log"),
            logs: Default::default(),
            retry: Notify::new(),

            transfers: Default::default(),
            db: Mutex::new(db),
            emit: Box::new(emit),
            links: Default::default(),
            dial: Notify::new(),
            connecting: Default::default(),
            waiting: Default::default(),
            generation: tokio::sync::watch::channel(()).0,
            available: tokio::sync::watch::channel(()).0,
            sound: Audio::default(),
            routes: Default::default(),
            network: Mutex::new(crate::i18n::t("starting_network").into()),
        })
    }
    pub fn db(&self) -> MutexGuard<'_, Db> {
        self.db.lock().unwrap()
    }
    pub fn changed(&self) {
        (self.emit)(Event::Refresh)
    }
    pub fn notice(&self, s: impl Into<String>) {
        self.log("BACKGROUND_NOTICE");
        (self.emit)(Event::Error(s.into()))
    }
    pub async fn wait_retry(&self) {
        tokio::select! {_=sleep(Duration::from_secs(20))=>(),_=self.retry.notified()=>()}
    }
    pub fn refresh_routes(&self) {
        self.trace("", "ROUTES_RESET");
        self.routing.invalidate();
        self.routing.reset();
        self.generation.send_replace(());
        self.dial.notify_one();
    }
    pub fn retry(&self) {
        self.refresh_routes();
        self.retry.notify_one();
        self.dial.notify_one();
    }
    pub fn log(&self, event: &'static str) {
        use std::io::Write;
        let _lock = self.logs.lock().unwrap();
        let reset = self.diag.metadata().is_ok_and(|m| m.len() > 32768);
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .append(!reset)
            .truncate(reset)
            .open(&self.diag)
        {
            let _ = writeln!(f, "{} {event}", chrono::Utc::now().format("%FT%TZ"));
        }
    }
    pub fn transfer(&self, id: &str) -> Option<(String, u64)> {
        self.transfers
            .lock()
            .unwrap()
            .get(id)
            .map(|(uid, pct, _)| (uid.clone(), *pct))
    }
    pub fn cancel(&self, id: &str, uid: &str) -> Result<()> {
        self.db().cancel_attachment(id, uid)?;
        for (key, (current, _, signal)) in self.transfers.lock().unwrap().iter() {
            if (key == id || id.starts_with("g-")) && current == uid {
                signal.notify_one();
            }
        }
        self.changed();
        self.wake(id);
        Ok(())
    }
    pub fn state(&self, s: &'static str) {
        if self.network.lock().unwrap().as_str() == s {
            return;
        }
        self.log(s);
        *self.network.lock().unwrap() = s.into();
        (self.emit)(Event::Network(s.into()))
    }
    pub fn voice_path(&self, id: &str) -> bool {
        self.online(id).is_some_and(|v| {
            supports_mesh(v.conn.alpn()) && v.conn.max_datagram_size().is_some_and(|n| n >= 525)
        })
    }
    pub fn mesh(&self, id: &str) -> bool {
        self.online(id)
            .is_some_and(|v| supports_mesh(v.conn.alpn()))
    }
    pub fn wake(&self, id: &str) {
        if id.starts_with("g-") {
            for l in self.links.lock().unwrap().values() {
                l.notify.notify_one()
            }
            return;
        }
        if let Some(signal) = self.waiting.lock().unwrap().get(id) {
            signal.notify_one();
            return;
        }
        let tcp = self.tcp.lock().unwrap().get(id).is_some_and(|t| {
            t.wake.notify_one();
            true
        });
        if let Some(l) = self.links.lock().unwrap().get(id) {
            l.notify.notify_one()
        } else if !tcp {
            // A scheduled QUIC upgrade still runs. Do not restart dialing on every chat event.
            self.routing.expedite(id);
            self.dial.notify_one()
        }
    }
    pub fn drop_peer(&self, id: &str) {
        if let Some(t) = self.tcp.lock().unwrap().remove(id) {
            t.stop.notify_one();
        }
        if let Some(l) = self.links.lock().unwrap().remove(id) {
            l.conn.close(0u32.into(), b"closed")
        }
        self.sound.disconnected(id);
    }
    pub fn online(&self, id: &str) -> Option<Link> {
        self.links
            .lock()
            .unwrap()
            .get(id)
            .filter(|l| l.conn.close_reason().is_none())
            .cloned()
    }
    pub fn update(&self, id: &str, status: Status) -> Result<()> {
        let status = if status == Status::Friend {
            Status::Accepting
        } else {
            status
        };
        {
            let mut db = self.db();
            if matches!(status, Status::Accepting | Status::Declined) {
                ensure!(
                    db.status(id) == Some(Status::Incoming),
                    crate::i18n::t("request_already_changed")
                );
            }
            if status == Status::Cancelled {
                ensure!(
                    db.status(id).is_some_and(Status::pending),
                    crate::i18n::t("contact_already_changed")
                );
            }
            db.change(id, status)?;
        }
        if matches!(status, Status::Blocked | Status::Removed) {
            self.sound.revoke(self, id);
        }
        self.drop_peer(id);
        if let Some(signal) = self.connecting.lock().unwrap().get(id) {
            signal.notify_one()
        }
        self.wake(id);
        self.changed();
        Ok(())
    }
    pub fn typing(&self, id: &str) {
        if let Some(l) = self.online(id) {
            let _ = l.conn.send_datagram(vec![1].into());
        }
    }
}
pub fn builder(db: &Db) -> Result<iroh::endpoint::Builder> {
    let p = &db.profile;
    // The same providers as the N0 preset are installed individually after
    // bind, so a custom resolver does not silently erase the configured set.
    let mut b = Endpoint::builder(presets::Minimal);
    if !p.lan_only && !p.direct_only {
        b = b.relay_mode(iroh::endpoint::default_relay_mode())
    }
    if !p.lan_only {
        if !p.direct_only && !p.relay.is_empty() {
            ensure!(
                p.relay.starts_with("https://"),
                crate::i18n::t("relay_requires_https")
            );
            b = b.relay_mode(RelayMode::custom([p
                .relay
                .parse()
                .map_err(|_| anyhow!(crate::i18n::t("invalid_relay_address")))?]));
        }
        if !p.discovery.is_empty() {
            ensure!(
                p.discovery.starts_with("https://"),
                crate::i18n::t("discovery_requires_https")
            );
        }
    }
    if p.direct_only || p.lan_only {
        b = b.relay_mode(RelayMode::Disabled).clear_relay_transports();
    }
    Ok(b.secret_key(db.keys.secret.clone()).alpns(vec![
        LIVE.to_vec(),
        MESH.to_vec(),
        ALPN.to_vec(),
        LEGACY.to_vec(),
    ]))
}
fn relay_retry_delay(rechecks: u8, automatic: bool) -> Duration {
    Duration::from_secs(if automatic {
        (9u64 << rechecks.min(3)).min(60)
    } else {
        30
    })
}
pub fn relay_status(
    connected: bool,
    denied: bool,
    incompatible: bool,
    error: bool,
    elapsed: Duration,
) -> &'static str {
    if connected {
        crate::i18n::t("relay_connected")
    } else if denied {
        crate::i18n::t("relay_denied_access")
    } else if incompatible {
        crate::i18n::t("incompatible_relay_version")
    } else if error {
        crate::i18n::t("relay_connection_failed")
    } else if elapsed >= Duration::from_secs(15) {
        crate::i18n::t("relay_connection_taking_longer")
    } else {
        crate::i18n::t("looking_for_relay")
    }
}
pub async fn start(core: Shared) -> Result<Endpoint> {
    start_with(core, false).await
}
pub async fn start_with(core: Shared, force_relay: bool) -> Result<Endpoint> {
    core.trace("", "ENDPOINT_START");
    let (b, local) = {
        let db = core.db();
        (builder(&db)?, db.profile.lan_only)
    };
    ensure!(
        !force_relay || (!core.mode.direct_only && !local),
        crate::i18n::t("direct_mode_enabled")
    );
    let b = if force_relay {
        b.clear_ip_transports()
    } else {
        b
    };
    // Reuse a stable port for cached routes, fall back if the port is busy.
    core.trace("", "BIND_START");
    let ep = if force_relay {
        b.bind().await
    } else {
        let port = core.mode.tcp_port;
        let fixed = b
            .clear_ip_transports()
            .bind_addr((std::net::Ipv4Addr::UNSPECIFIED, port))?
            .bind_addr_with_opts(
                (std::net::Ipv6Addr::UNSPECIFIED, port),
                iroh::endpoint::BindOpts::default().set_is_required(false),
            )?;
        match fixed.bind().await {
            Ok(ep) => Ok(ep),
            Err(_) => {
                core.log("DYNAMIC_PORT_FALLBACK");
                let fallback = builder(&core.db())?;
                fallback.bind().await
            }
        }
    }
    .map_err(|_| anyhow!(crate::i18n::t("cannot_open_network_port")))?;
    core.trace("", "ENDPOINT_BOUND");
    routes::watch(&core, &ep, force_relay).await?;
    if local {
        core.state(crate::i18n::t("local_network"))
    } else if core.mode.direct_only {
        core.state(crate::i18n::t("direct_connections_only"))
    } else {
        core.state(crate::i18n::t("looking_for_relay"));
        let e = ep.clone();
        let c = core.clone();
        tokio::spawn(async move {
            let mut watch = e.home_relay_status();
            let mut states = watch.get();
            let mut since = Instant::now();
            let mut connected = false;
            let mut probe = Instant::now();
            let mut rechecks = 0u8;
            // Keep the very same relay configuration, including the custom-only
            // policy. A native network-change notification may be a no-op on an
            // unchanged interface. In Iroh 1.7 a map refresh schedules net_report.
            let recheck_config = if c.mode.relay.is_empty() {
                iroh::endpoint::default_relay_mode()
                    .relay_map()
                    .relays::<Vec<_>>()
                    .into_iter()
                    .next()
            } else {
                None
            };
            let mut last_reset = None::<Instant>;
            loop {
                let now = states.iter().any(|s| s.is_connected());
                let home_changed = c.routing.set_home(
                    states
                        .iter()
                        .filter(|s| s.is_connected())
                        .map(|s| s.url().clone())
                        .collect(),
                );
                if connected && !now {
                    since = Instant::now();
                    probe = since;
                    rechecks = 0;
                }
                if now && home_changed && connected {
                    c.trace("", "RELAY_CHANGED");
                    c.path_available();
                } else if now
                    && !connected
                    && last_reset.is_none_or(|v| v.elapsed() >= Duration::from_secs(15))
                {
                    last_reset = Some(Instant::now());
                    c.path_available();
                }
                if now != connected {
                    c.trace(
                        "",
                        if now {
                            "RELAY_CONNECTED"
                        } else {
                            "RELAY_DISCONNECTED"
                        },
                    );
                }
                connected = now;
                let summary = relay_status(
                    now,
                    states.iter().any(|s| s.auth_denied_reason().is_some()),
                    states.iter().any(|s| s.is_protocol_incompatible()),
                    states.iter().any(|s| s.last_error().is_some()),
                    since.elapsed(),
                );
                if !now && summary != *c.network.lock().unwrap() {
                    c.trace(
                        "",
                        if states.iter().any(|s| s.auth_denied_reason().is_some()) {
                            "RELAY_DENIED"
                        } else if states.iter().any(|s| s.is_protocol_incompatible()) {
                            "RELAY_PROTOCOL_MISMATCH"
                        } else if states.iter().any(|s| s.last_error().is_some()) {
                            "RELAY_ERROR"
                        } else if since.elapsed() >= Duration::from_secs(15) {
                            "RELAY_WAIT"
                        } else {
                            "RELAY_SEARCH"
                        },
                    );
                }
                c.state(summary);
                states = tokio::select! {
                    change=watch.updated()=>match change {Ok(v)=>v,Err(_)=>break},
                    _=sleep(Duration::from_secs(15).saturating_sub(since.elapsed())),if !now && since.elapsed()<Duration::from_secs(15)=>watch.get(),
                    _=sleep(relay_retry_delay(rechecks,recheck_config.is_some()).saturating_sub(probe.elapsed())),if !now && !states.iter().any(|s|s.auth_denied_reason().is_some()||s.is_protocol_incompatible())=>{
                        probe=Instant::now();
                        rechecks=rechecks.saturating_add(1);
                        if let Some(config)=&recheck_config
                            && e.net_report().get().is_some_and(|r|r.preferred_relay.is_none())
                            && !watch.get().iter().any(|s|s.is_connected())
                        {
                            c.trace("","RELAY_REPROBE_NO_PREFERENCE");
                            // Replacement with the identical config leaves the
                            // available routes and active connections in place.
                            e.insert_relay(config.url.clone(), config.clone()).await;
                        } else {
                            c.trace("","RELAY_RECHECK");
                            e.network_change().await;
                        }
                        watch.get()
                    },
                    _=e.closed()=>break
                };
            }
        });
    }
    let e = ep.clone();
    let c = core.clone();
    tokio::spawn(async move {
        let slots = Arc::new(Semaphore::new(40));
        while let Some(incoming) = e.accept().await {
            let Ok(slot) = slots.clone().try_acquire_owned() else {
                incoming.refuse();
                continue;
            };
            let c = c.clone();
            tokio::spawn(async move {
                let _slot = slot;
                if let Ok(Ok(conn)) = timeout(Duration::from_secs(12), incoming).await
                    && let Ok(stage) = negotiate(&c, &conn, false).await
                {
                    drop(_slot);
                    let _ = after_negotiation(c, conn, false, stage).await;
                }
            });
        }
    });
    tokio::spawn(routes::scheduler(core, ep.clone()));
    Ok(ep)
}
async fn send<T: Serialize>(s: &mut (impl tokio::io::AsyncWrite + Unpin), obj: &T) -> Result<()> {
    let bytes = serde_json::to_vec(obj)?;
    ensure!(bytes.len() <= HEADER, crate::i18n::t("packet_too_long"));
    s.write_all(&(bytes.len() as u32).to_be_bytes()).await?;
    s.write_all(&bytes).await?;
    s.flush().await?;
    Ok(())
}
async fn recv<T: serde::de::DeserializeOwned>(
    r: &mut (impl tokio::io::AsyncRead + Unpin),
) -> Result<T> {
    let n = r.read_u32().await? as usize;
    ensure!((1..=HEADER).contains(&n), crate::i18n::t("packet_size"));
    let mut buf = vec![0; n];
    r.read_exact(&mut buf).await?;
    Ok(serde_json::from_slice(&buf)?)
}
fn check_profile(name: &str, avatar: &str) -> Result<()> {
    ensure!(
        valid_name(name)
            && (avatar.is_empty()
                || (avatar.len() == 64 * 64 * 4
                    && data_encoding::BASE64.decode(avatar.as_bytes())?.len() == 64 * 64 * 3)),
        crate::i18n::t("invalid_profile")
    );
    Ok(())
}
enum Negotiated {
    Ready,
    Done,
    Hold(iroh::endpoint::SendStream, iroh::endpoint::RecvStream),
}
async fn negotiate(c: &Shared, conn: &Connection, outbound: bool) -> Result<Negotiated> {
    let id = display(conn.remote_id());
    c.db().remote(&id)?;
    c.trace(&id, "QUIC_AUTH_OK");
    if conn.alpn() != ALPN && !supports_mesh(conn.alpn()) {
        c.routing.incompatible(&id);
        if c.db().contacts.contains_key(&id) {
            c.changed();
        }
        c.trace(&id, "QUIC_PROTOCOL_MISMATCH");
        conn.close(2u32.into(), b"PeerTalk 0.2 required");
        anyhow::bail!(crate::i18n::t("protocol_version_unavailable"));
    }
    if c.db().profile.presence == 2 {
        conn.close(0u32.into(), b"offline");
        return Ok(Negotiated::Done);
    }
    if c.db().status(&id) == Some(Status::Blocked) {
        conn.close(0u32.into(), b"closed");
        return Ok(Negotiated::Done);
    }
    c.trace(
        &id,
        if conn.alpn() == LIVE {
            "QUIC_PROTOCOL_4"
        } else if supports_mesh(conn.alpn()) {
            "QUIC_PROTOCOL_3"
        } else {
            "QUIC_PROTOCOL_2"
        },
    );
    let exchange = async {
        let (mut s, mut r) = if outbound {
            conn.open_bi().await?
        } else {
            conn.accept_bi().await?
        };
        let stage = sync::first(c, &id, outbound, &mut s, &mut r).await?;
        if stage == sync::Stage::Hold && conn.alpn() == LIVE {
            return Ok(Negotiated::Hold(s, r));
        }
        let ok = stage == sync::Stage::Ready;
        s.finish()?;
        if !outbound && !ok {
            let _ = s.stopped().await;
        }
        Ok::<_, anyhow::Error>(if ok {
            Negotiated::Ready
        } else {
            Negotiated::Done
        })
    };
    let ok = match timeout(Duration::from_secs(15), exchange).await {
        Ok(Ok(ok)) => ok,
        failure => {
            c.trace(
                &id,
                if failure.is_err() {
                    "QUIC_CONTACT_TIMEOUT"
                } else {
                    "QUIC_CONTACT_HANDSHAKE_FAILED"
                },
            );
            conn.close(0u32.into(), b"handshake");
            anyhow::bail!(crate::i18n::t("no_acknowledgement"))
        }
    };
    c.remember(&id, conn);
    c.routing.success(&id);
    if matches!(ok, Negotiated::Done) {
        conn.close(0u32.into(), b"bye");
        c.trace(&id, "CONTACT_WAIT_OR_DECLINED");
        c.changed();
    }
    Ok(ok)
}
async fn after_negotiation(
    c: Shared,
    conn: Connection,
    outbound: bool,
    stage: Negotiated,
) -> Result<()> {
    match stage {
        Negotiated::Ready => {}
        Negotiated::Done => return Ok(()),
        Negotiated::Hold(mut s, mut r) => {
            let id = display(conn.remote_id());
            let ready = sync::follow(&c, &id, outbound, &mut s, &mut r).await?;
            let _ = s.finish();
            if !ready {
                let _ = timeout(Duration::from_secs(2), s.stopped()).await;
                return Ok(());
            }
        }
    }
    session(c, conn, outbound).await
}
async fn session(c: Shared, conn: Connection, outbound: bool) -> Result<()> {
    let id = display(conn.remote_id());
    if c.db().status(&id) != Some(Status::Friend) {
        return Ok(());
    }
    let prefer = c.db().id() < conn.remote_id();
    let notify = Arc::new(Notify::new());
    {
        let mut links = c.links.lock().unwrap();
        if let Some(old) = links.get(&id) {
            if old.outbound == prefer || outbound != prefer {
                conn.close(0u32.into(), b"duplicate");
                return Ok(());
            }
            old.conn.close(0u32.into(), b"duplicate");
        }
        links.insert(
            id.clone(),
            Link {
                dnd: false,
                grants: Default::default(),
                conn: conn.clone(),
                outbound,
                notify: notify.clone(),
                typing: None,
            },
        );
    }
    if let Some(l) = c.tcp.lock().unwrap().remove(&id) {
        l.stop.notify_one();
    }
    c.trace(
        &id,
        if is_direct(&conn) {
            "QUIC_DIRECT_READY"
        } else {
            "QUIC_RELAY_OR_PENDING"
        },
    );
    c.changed();
    tokio::select! {
     _=routes::observe_paths(&c,&id,&conn)=>(),
     _=outbox(&c,&id,&conn,notify)=>(),
     _=inbox(&c,&id,&conn)=>(),
     _=crate::video::incoming(&c,&id,&conn)=>(),
     _=datagrams(&c,&id,&conn)=>(),
     _=conn.closed()=>()
    }
    c.remember(&id, &conn);
    conn.close(0u32.into(), b"done");
    let removed = {
        let mut links = c.links.lock().unwrap();
        if links
            .get(&id)
            .is_some_and(|l| l.conn.stable_id() == conn.stable_id())
        {
            links.remove(&id);
            true
        } else {
            false
        }
    };
    if removed {
        c.trace(&id, "QUIC_LOST");
        c.sound.disconnected(&id);
        c.routing.lost(&id);
        c.dial.notify_one();
        c.changed()
    }
    Ok(())
}
async fn datagrams(c: &Shared, id: &str, conn: &Connection) -> Result<()> {
    let mut last = None;
    let mut since = Instant::now();
    let mut count = 0u32;
    loop {
        let b = conn.read_datagram().await?;
        if since.elapsed() >= Duration::from_secs(1) {
            since = Instant::now();
            count = 0
        }
        count = count.saturating_add(1);
        if count > 180 {
            continue;
        }
        if b.as_ref() == [1] {
            if last.is_none_or(|t: Instant| t.elapsed() > Duration::from_millis(700)) {
                last = Some(Instant::now());
                if let Some(v) = c.links.lock().unwrap().get_mut(id) {
                    v.typing = last
                }
                c.changed();
                let weak = Arc::downgrade(c);
                tokio::spawn(async move {
                    sleep(Duration::from_secs(4)).await;
                    if let Some(cc) = weak.upgrade() {
                        cc.changed()
                    }
                });
            }
        } else {
            c.sound.packet(c, id, conn, &b);
        }
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    version: u16,
    from: String,
    to: String,
    stamp: i64,
    data: Packet,
}
async fn transmit(
    c: &Shared,
    id: &str,
    e: Option<Entry>,
    s: &mut (impl tokio::io::AsyncWrite + Unpin),
    r: &mut (impl tokio::io::AsyncRead + Unpin),
) -> Result<()> {
    let data = match &e {
        Some(e) if e.own => {
            let mut b = e.body.clone();
            b.targets.clear();
            if !b.room.is_empty() {
                ensure!(
                    c.db().room_access(&b.room, id),
                    crate::i18n::t("group_membership_changed")
                );
            }
            Packet::Item(b)
        }
        Some(e) => Packet::Read(e.body.uid.clone(), e.body.rev),
        None => Packet::Ping,
    };
    let env = Envelope {
        version: 2,
        from: display(c.db().id()),
        to: id.to_owned(),
        stamp: e.as_ref().map(|e| e.stamp).unwrap_or_default(),
        data,
    };
    send(s, &env).await?;
    let mut reply = recv::<Reply>(r).await?;
    if let Some(e) = &e
        && matches!(reply, Reply::Ready)
        && e.own
        && !e.body.file.is_empty()
    {
        transfer(c, id, e, s).await?;
        s.flush().await?;
        reply = recv(r).await?;
    }
    ensure!(
        matches!(reply, Reply::Ok),
        crate::i18n::t("no_acknowledgement")
    );
    if let Some(e) = e {
        if e.own {
            c.trace(id, "MESSAGE_ACK")
        }
        if !e.body.room.is_empty() {
            c.db().group_ack(id, &e.body)?;
        } else {
            c.db().ack(
                id,
                &e.body.uid,
                e.body.rev,
                e.own,
                if e.own { 1 } else { 2 },
            )?;
        }
        c.changed()
    }
    Ok(())
}
// Backpressure for large offline queues. Start the window with the
// first packet, not when the session opens. Leave room for control frames.
struct RequestWindow {
    start: Instant,
    count: u32,
    limit: u32,
}
impl RequestWindow {
    fn new(limit: u32) -> Self {
        Self {
            start: Instant::now(),
            count: 0,
            limit,
        }
    }
    async fn acquire(&mut self) {
        let window = Duration::from_secs(10);
        if self.count >= self.limit && self.start.elapsed() < window {
            sleep(window.saturating_sub(self.start.elapsed())).await;
        }
        if self.count == 0 || self.start.elapsed() >= window {
            self.start = Instant::now();
            self.count = 0;
        }
        self.count += 1;
    }
}
async fn outbox(c: &Shared, id: &str, conn: &Connection, notify: Arc<Notify>) -> Result<()> {
    let mut ads = HashMap::new();
    let mut pace = RequestWindow::new(136);
    let mut presence = None;
    let mut refresh = Instant::now();
    loop {
        if refresh.elapsed() >= Duration::from_secs(15) {
            c.remember(id, conn);
            refresh = Instant::now();
        }
        let mut e = c.db().next(id)?;
        if supports_mesh(conn.alpn()) {
            let mode = c.db().profile.presence;
            if presence != Some(mode) {
                let env = Envelope {
                    version: 2,
                    from: display(c.db().id()),
                    to: id.into(),
                    stamp: 0,
                    data: Packet::Presence(mode == 1),
                };
                timeout(Duration::from_secs(12), async {
                    let (mut s, mut r) = conn.open_bi().await?;
                    send(&mut s, &env).await?;
                    s.finish()?;
                    ensure!(
                        matches!(recv::<Reply>(&mut r).await?, Reply::Ok),
                        crate::i18n::t("no_status_acknowledgement")
                    );
                    Ok::<_, anyhow::Error>(())
                })
                .await??;
                presence = Some(mode);
            }
            let (me, list) = {
                let db = c.db();
                let me = display(db.id());
                let list = db
                    .rooms
                    .iter()
                    .filter(|(_, r)| r.members.contains(id))
                    .filter_map(|(gid, r)| {
                        let local = r.roster(gid, &me, false);
                        let stamp = (local.revision, local.state, r.joined.contains(id));
                        if ads.get(gid) == Some(&stamp) {
                            return None;
                        }
                        Some((r.roster(gid, &me, true), stamp))
                    })
                    .collect::<Vec<_>>();
                (me, list)
            };
            for (ad, stamp) in list {
                ads.insert(ad.id.clone(), stamp);
                let env = Envelope {
                    version: 2,
                    from: me.clone(),
                    to: id.into(),
                    stamp: 0,
                    data: Packet::Roster(ad),
                };
                timeout(Duration::from_secs(12), async {
                    let (mut s, mut r) = conn.open_bi().await?;
                    send(&mut s, &env).await?;
                    s.finish()?;
                    ensure!(
                        matches!(recv::<Reply>(&mut r).await?, Reply::Ok),
                        crate::i18n::t("no_group_acknowledgement")
                    );
                    Ok::<_, anyhow::Error>(())
                })
                .await??;
            }
            if e.is_none()
                && let Some(link) = c.online(id)
            {
                let grants = link.grants.lock().unwrap().clone();
                e = c.db().next_room(id, &grants)?;
            }
        }
        if e.is_none() {
            tokio::select! {_=notify.notified()=>continue,_=sleep(Duration::from_secs(14))=>()}
        }
        pace.acquire().await;
        let dur = if e.as_ref().is_some_and(|x| x.body.size > 0) {
            300
        } else {
            15
        };
        timeout(Duration::from_secs(dur), async {
            let (mut s, mut r) = conn.open_bi().await?;
            transmit(c, id, e, &mut s, &mut r).await?;
            s.finish()?;
            Ok::<_, anyhow::Error>(())
        })
        .await??;
    }
}
struct Progress<'a>(&'a Core, &'a str, Arc<Notify>);
impl Drop for Progress<'_> {
    fn drop(&mut self) {
        let mut transfers = self.0.transfers.lock().unwrap();
        if transfers
            .get(self.1)
            .is_some_and(|t| Arc::ptr_eq(&t.2, &self.2))
        {
            transfers.remove(self.1);
            drop(transfers);
            self.0.changed();
        }
    }
}
async fn transfer(
    c: &Core,
    id: &str,
    e: &Entry,
    s: &mut (impl tokio::io::AsyncWrite + Unpin),
) -> Result<()> {
    let stop = Arc::new(Notify::new());
    let _progress = Progress(c, id, stop.clone());
    c.transfers
        .lock()
        .unwrap()
        .insert(id.into(), (e.body.uid.clone(), 0, stop.clone()));
    c.changed();
    ensure!(
        c.db()
            .get(
                if e.body.room.is_empty() {
                    id
                } else {
                    &e.body.room
                },
                &e.body.uid,
                true
            )?
            .is_some_and(|m| m.state == 0 && m.token == e.token),
        crate::i18n::t("cancelled")
    );
    tokio::select! {
        result=send_file(c,id,e,s)=>result,
        _=stop.notified()=>{Err(anyhow!(crate::i18n::t("cancelled")))}
    }
}
async fn send_file(
    c: &Core,
    id: &str,
    e: &Entry,
    s: &mut (impl tokio::io::AsyncWrite + Unpin),
) -> Result<()> {
    ensure!(valid_uid(&e.token), crate::i18n::t("no_attachment"));
    let (path, key) = {
        let db = c.db();
        (db.file(&e.token), db.keys.key.clone())
    };
    let mut f = tokio::fs::File::open(path).await?;
    let mut left = e.body.size;
    while left > 0 {
        if !e.body.room.is_empty() {
            ensure!(
                c.db().room_access(&e.body.room, id),
                crate::i18n::t("member_left_the_group")
            );
        }
        let n = left.min(CHUNK as u64);
        let mut buf = vec![0; n as usize + 40];
        f.read_exact(&mut buf).await?;
        s.write_all(&open(&key, &format!("{}:{left}", e.token), &buf)?)
            .await?;
        left -= n;
        let pct = 100 - (left * 100 / e.body.size);
        let mut transfers = c.transfers.lock().unwrap();
        if let Some(t) = transfers.get_mut(id)
            && t.0 == e.body.uid
            && pct >= t.1 + 10
        {
            t.1 = pct;
            drop(transfers);
            c.changed();
        }
    }
    Ok(())
}
struct Partial(Option<PathBuf>);
impl Drop for Partial {
    fn drop(&mut self) {
        if let Some(p) = &self.0 {
            let _ = std::fs::remove_file(p);
        }
    }
}
async fn receive(
    c: &Shared,
    id: &str,
    mut b: Body,
    stamp: i64,
    s: &mut (impl tokio::io::AsyncWrite + Unpin),
    r: &mut (impl tokio::io::AsyncRead + Unpin),
) -> Result<()> {
    b.check()?;
    let mut dest = id.to_string();
    if !b.room.is_empty() {
        ensure!(
            b.author == id && b.targets.is_empty() && c.db().room_access(&b.room, id),
            crate::i18n::t("group_access_denied")
        );
        dest = b.room.clone();
        b.uid = blake3::hash(format!("{id}/{}", b.uid).as_bytes()).to_hex()[..32].into();
    }
    let id = &dest;
    let mut token = String::new();
    let _reservation;
    let mut tmp = Partial(None);
    if !b.file.is_empty() {
        token = uid();
        let (path, key) = {
            let db = c.db();
            if db.get(id, &b.uid, false)?.is_some() {
                return Ok(());
            }
            _reservation = db.reserve(b.size)?;
            (db.file(&token), db.keys.key.clone())
        };
        let mut f = tokio::fs::File::create_new(&path).await?;
        tmp.0 = Some(path);
        send(s, &Reply::Ready).await?;
        let mut left = b.size;
        let mut chunk = vec![0; CHUNK.min(left as usize)];
        while left > 0 {
            let n = left.min(CHUNK as u64);
            let buf = &mut chunk[..n as usize];
            timeout(Duration::from_secs(30), r.read_exact(buf)).await??;
            f.write_all(&seal(&key, &format!("{token}:{left}"), buf)?)
                .await?;
            left -= n
        }
        f.sync_all().await?;
    }
    let stored = c.db().record_at(id, &b, false, &token, stamp)?;
    if stored {
        tmp.0 = None;
        if !c.db().quiet(id) {
            (c.emit)(Event::Alert(crate::i18n::t("new_message")));
        }
        c.changed()
    }
    Ok(())
}
async fn inbox(c: &Shared, id: &str, conn: &Connection) -> Result<()> {
    let mut limit = RequestWindow::new(149);
    loop {
        let (mut s, mut r) = conn.accept_bi().await?;
        limit.acquire().await;
        ensure!(
            c.db().status(id) == Some(Status::Friend),
            crate::i18n::t("request_limit")
        );
        process(c, id, &mut s, &mut r).await?;
        s.finish()?;
    }
}
async fn process(
    c: &Shared,
    id: &str,
    s: &mut (impl tokio::io::AsyncWrite + Unpin),
    r: &mut (impl tokio::io::AsyncRead + Unpin),
) -> Result<bool> {
    let env: Envelope = timeout(Duration::from_secs(20), recv(r)).await??;
    ensure!(
        env.version == 2
            && env.from == id
            && env.to == display(c.db().id())
            && c.db().status(id) == Some(Status::Friend),
        crate::i18n::t("invalid_recipient")
    );
    let busy = !matches!(env.data, Packet::Ping);
    match env.data {
        Packet::Presence(dnd) => {
            if let Some(link) = c.links.lock().unwrap().get_mut(id)
                && link.dnd != dnd
            {
                link.dnd = dnd;
                c.changed();
            }
        }
        Packet::Roster(ad) => {
            let link = c.online(id).context(crate::i18n::t("disconnected"))?;
            ensure!(
                supports_mesh(link.conn.alpn()),
                crate::i18n::t("protocol_3_required")
            );
            let (changed, new, grant) = {
                let mut db = c.db();
                let new = !db.rooms.contains_key(&ad.id);
                let changed = db.apply_roster(id, &ad)?;
                if ad.state == 2 && changed {
                    db.prune_room(&ad.id)?;
                }
                (changed, new, db.room_access(&ad.id, id) && ad.state == 1)
            };
            let mut g = link.grants.lock().unwrap();
            if ad.state == 1
                && (grant
                    || c.db()
                        .rooms
                        .get(&ad.id)
                        .is_some_and(|r| r.members.contains(id)))
            {
                g.insert(ad.id.clone());
            } else {
                g.remove(&ad.id);
            }
            drop(g);
            if changed {
                if new && !c.db().quiet(&ad.id) {
                    (c.emit)(Event::Alert(crate::i18n::t("group_invitation")))
                }
                c.changed();
                c.wake(&ad.id);
            }
        }
        Packet::Item(b) => {
            timeout(Duration::from_secs(300), receive(c, id, b, env.stamp, s, r)).await??;
            c.trace(id, "MESSAGE_RECEIVED");
        }
        Packet::Read(uid, rev) => {
            ensure!(valid_uid(&uid), crate::i18n::t("invalid_id"));
            if c.db().ack(id, &uid, rev, true, 2)? {
                c.changed();
            }
        }
        Packet::Ping => (),
    }
    send(s, &Reply::Ok).await?;
    Ok(busy)
}

#[cfg(test)]
#[tokio::test]
async fn bounded_packet_reader() {
    for n in [0, 1, HEADER as u32, HEADER as u32 + 1, u32::MAX] {
        let prefix = n.to_be_bytes();
        let mut bytes = &prefix[..];
        assert!(recv::<Envelope>(&mut bytes).await.is_err());
    }
    let mut frame = vec![0, 0, 0, 2, b'{', b'}'];
    assert!(recv::<Envelope>(&mut frame.as_slice()).await.is_err());
    for n in 0..1024u32 {
        frame.clear();
        let len = (n % 256) + 1;
        frame.extend_from_slice(&len.to_be_bytes());
        for j in 0..len {
            frame.push((j * 31 + n) as u8);
        }
        assert!(recv::<Envelope>(&mut frame.as_slice()).await.is_err());
    }
}
