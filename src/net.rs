use crate::{db::*, sound::Audio, vault::*};
use anyhow::{Context, Result, anyhow, ensure};
use iroh::{
    Endpoint, EndpointAddr, RelayMode, Watcher,
    address_lookup::{PkarrPublisher, PkarrResolver},
    endpoint::{Connection, RecvStream, SendStream, presets},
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
const ALPN: &[u8] = b"peertalk/1";
const HEADER: usize = 48000;
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Packet {
    Hello {
        name: String,
        avatar: String,
        accepted: bool,
    },
    Item(Body),
    Read(String, u32),
    Ping,
}
#[derive(Serialize, Deserialize)]
enum Reply {
    Ok,
    Ready,
    Profile(String, String, bool),
    Wait,
}
#[derive(Clone)]
pub struct Link {
    pub conn: Connection,
    outbound: bool,
    notify: Arc<Notify>,
    pub typing: Option<Instant>,
}
pub enum Event {
    Video(Vec<u8>),
    Refresh,
    Alert(&'static str),
    Error(String),
    Network(String),
}
pub struct Core {
    db: Mutex<Db>,
    pub links: Mutex<HashMap<String, Link>>,
    dial: Notify,
    connecting: Mutex<HashSet<String>>,
    pub sound: Audio,
    pub emit: Box<dyn Fn(Event) + Send + Sync>,
    pub routes: Mutex<HashMap<String, EndpointAddr>>,
    pub network: Mutex<String>,
}
pub type Shared = Arc<Core>;
impl Core {
    pub fn new(db: Db, emit: impl Fn(Event) + Send + Sync + 'static) -> Shared {
        Arc::new(Self {
            db: Mutex::new(db),
            emit: Box::new(emit),
            links: Default::default(),
            dial: Notify::new(),
            connecting: Default::default(),
            sound: Audio::default(),
            routes: Default::default(),
            network: Mutex::new("Запуск сети…".into()),
        })
    }
    pub fn db(&self) -> MutexGuard<'_, Db> {
        self.db.lock().unwrap()
    }
    pub fn changed(&self) {
        (self.emit)(Event::Refresh)
    }
    pub fn notice(&self, s: impl Into<String>) {
        (self.emit)(Event::Error(s.into()))
    }
    pub fn state(&self, s: &str) {
        *self.network.lock().unwrap() = s.into();
        (self.emit)(Event::Network(s.into()))
    }
    pub fn wake(&self, id: &str) {
        if let Some(l) = self.links.lock().unwrap().get(id) {
            l.notify.notify_one()
        } else {
            self.dial.notify_one()
        }
    }
    pub fn drop_peer(&self, id: &str) {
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
        self.db().change(id, status)?;
        self.drop_peer(id);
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
    let mut b = if p.lan_only {
        Endpoint::builder(presets::Minimal)
    } else {
        Endpoint::builder(presets::N0)
    };
    if !p.lan_only {
        if !p.relay.is_empty() {
            ensure!(p.relay.starts_with("https://"), "Relay требует HTTPS");
            b = b.relay_mode(RelayMode::custom([p
                .relay
                .parse()
                .map_err(|_| anyhow!("Неверный адрес relay"))?]));
        }
        if !p.discovery.is_empty() {
            ensure!(
                p.discovery.starts_with("https://"),
                "Discovery требует HTTPS"
            );
            let u = p.discovery.parse().context("Неверный адрес Pkarr")?;
            b = b
                .clear_address_lookup()
                .address_lookup(PkarrPublisher::builder(u))
                .address_lookup(PkarrResolver::builder(p.discovery.parse()?));
        }
    }
    if p.lan {
        b = b.address_lookup(iroh_mdns_address_lookup::MdnsAddressLookup::builder());
    }
    Ok(b.secret_key(db.keys.secret.clone())
        .alpns(vec![ALPN.to_vec()]))
}
pub async fn start(core: Shared) -> Result<Endpoint> {
    start_with(core, false).await
}
pub async fn start_with(core: Shared, force_relay: bool) -> Result<Endpoint> {
    let (b, local) = {
        let db = core.db();
        (builder(&db)?, db.profile.lan_only)
    };
    let b = if force_relay {
        b.clear_ip_transports()
    } else {
        b
    };
    let ep = b
        .bind()
        .await
        .map_err(|_| anyhow!("Не удалось открыть сетевой порт"))?;
    if local {
        core.state("Локальная сеть")
    } else {
        core.state("Поиск ретранслятора…");
        let e = ep.clone();
        let c = core.clone();
        tokio::spawn(async move {
            let mut watch = e.home_relay_status();
            let mut states = watch.get();
            let mut connected = false;
            loop {
                let now = states.iter().any(|s| s.is_connected());
                if now != connected {
                    connected = now;
                    c.state(if now {
                        "Relay подключён"
                    } else {
                        "Relay недоступен"
                    });
                }
                states = tokio::select! {
                 change=watch.updated()=>match change{Ok(v)=>v,Err(_)=>break},
                 _=sleep(Duration::from_secs(15)),if !now=>{c.state("Relay недоступен");match watch.updated().await{Ok(v)=>v,Err(_)=>break}},
                 _=e.closed()=>break
                }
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
                if let Ok(Ok(conn)) = timeout(Duration::from_secs(12), incoming).await {
                    let _ = session(c, conn, false).await;
                }
            });
        }
    });
    let e = ep.clone();
    tokio::spawn(async move {
        let limit = Arc::new(Semaphore::new(8));
        loop {
            let ids: Vec<_> = {
                let db = core.db();
                db.contacts
                    .iter()
                    .filter(|(_, v)| matches!(v.status, Status::Friend | Status::Pending))
                    .map(|(k, _)| k.clone())
                    .collect()
            };
            for id in ids {
                if core.online(&id).is_some() || !core.connecting.lock().unwrap().insert(id.clone())
                {
                    continue;
                }
                let Ok(pk) = parse(&id) else { continue };
                let addr = core
                    .routes
                    .lock()
                    .unwrap()
                    .get(&id)
                    .cloned()
                    .unwrap_or_else(|| EndpointAddr::new(pk));
                let e = e.clone();
                let c = core.clone();
                let l = limit.clone();
                tokio::spawn(async move {
                    let permit = l.acquire().await;
                    if !matches!(c.db().status(&id), Some(Status::Friend | Status::Pending))
                        || c.online(&id).is_some()
                    {
                        c.connecting.lock().unwrap().remove(&id);
                        return;
                    }
                    let result = timeout(Duration::from_secs(14), e.connect(addr, ALPN)).await;
                    drop(permit);
                    c.connecting.lock().unwrap().remove(&id);
                    if let Ok(Ok(conn)) = result {
                        if conn.remote_id() == pk {
                            let _ = session(c, conn, true).await;
                        } else {
                            c.notice("Ключ собеседника не совпал");
                        }
                    }
                });
            }
            tokio::select! {_=sleep(Duration::from_secs(20)),if !core.db().contacts.is_empty()=>(),_=core.dial.notified()=>(),_=e.closed()=>break}
        }
    });
    Ok(ep)
}
async fn send<T: Serialize>(s: &mut SendStream, obj: &T) -> Result<()> {
    let bytes = serde_json::to_vec(obj)?;
    ensure!(bytes.len() <= HEADER, "Слишком длинный пакет");
    s.write_all(&(bytes.len() as u32).to_be_bytes()).await?;
    s.write_all(&bytes).await?;
    Ok(())
}
async fn recv<T: serde::de::DeserializeOwned>(r: &mut RecvStream) -> Result<T> {
    let mut size = [0; 4];
    r.read_exact(&mut size).await?;
    let n = u32::from_be_bytes(size) as usize;
    ensure!((1..=HEADER).contains(&n), "Размер пакета");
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
        "Неверный профиль"
    );
    Ok(())
}
fn register(c: &Core, id: &str, name: String, avatar: String, accepted: bool) -> Result<bool> {
    check_profile(&name, &avatar)?;
    let mut db = c.db();
    let old = db.contacts.get(id);
    ensure!(
        old.as_ref().is_none_or(|x| x.status != Status::Blocked),
        "Заблокирован"
    );
    if old.is_none() {
        ensure!(
            db.contacts
                .values()
                .filter(|x| x.status == Status::Incoming)
                .count()
                < 20,
            "Слишком много запросов"
        )
    }
    let new = old.is_none();
    let status = match old.map(|x| x.status) {
        Some(Status::Friend) => Status::Friend,
        Some(Status::Pending) if accepted => Status::Friend,
        Some(s) => s,
        None => Status::Incoming,
    };
    let verified = old.is_some_and(|o| o.verified);
    let duplicate_name = old.is_none() && db.contacts.values().any(|x| x.name == name);
    db.set(
        id,
        Contact {
            name,
            avatar,
            status,
            verified,
        },
    )?;
    drop(db);
    if duplicate_name {
        c.notice("Знакомое имя с другим ключом. Сверьте отпечатки.")
    }
    if new {
        (c.emit)(Event::Alert("Новый запрос в контакты"))
    }
    c.changed();
    Ok(status == Status::Friend)
}
async fn handshake(c: &Core, conn: &Connection, id: &str, outbound: bool) -> Result<bool> {
    let (p, status) = {
        let db = c.db();
        (db.profile.clone(), db.status(id))
    };
    ensure!(status != Some(Status::Blocked), "Заблокирован");
    if outbound {
        ensure!(
            matches!(status, Some(Status::Pending | Status::Friend)),
            "Нет запроса"
        );
        let (mut s, mut r) = conn.open_bi().await?;
        send(
            &mut s,
            &Packet::Hello {
                name: p.name,
                avatar: p.avatar,
                accepted: status == Some(Status::Friend),
            },
        )
        .await?;
        s.finish()?;
        if let Reply::Profile(name, avatar, accepted) = recv(&mut r).await? {
            return register(c, id, name, avatar, accepted);
        }
    } else {
        let (mut s, mut r) = conn.accept_bi().await?;
        if let Packet::Hello {
            name,
            avatar,
            accepted,
        } = recv(&mut r).await?
        {
            let ok = register(c, id, name, avatar, accepted)?;
            if ok {
                send(&mut s, &Reply::Profile(p.name, p.avatar, true)).await?
            } else {
                send(&mut s, &Reply::Wait).await?
            }
            s.finish()?;
            if !ok {
                let _ = s.stopped().await;
            }
            return Ok(ok);
        }
    }
    Ok(false)
}
async fn session(c: Shared, conn: Connection, outbound: bool) -> Result<()> {
    let id = display(conn.remote_id());
    let wait = Duration::from_secs(12);
    if !matches!(
        timeout(wait, handshake(&c, &conn, &id, outbound)).await,
        Ok(Ok(true))
    ) {
        conn.close(0u32.into(), b"bye");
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
                conn: conn.clone(),
                outbound,
                notify: notify.clone(),
                typing: None,
            },
        );
    }
    c.changed();
    tokio::select! {
     _=outbox(&c,&id,&conn,notify)=>(),
     _=inbox(&c,&id,&conn)=>(),
     _=crate::video::incoming(&c,&id,&conn)=>(),
     _=datagrams(&c,&id,&conn)=>(),
     _=conn.closed()=>()
    }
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
        c.sound.disconnected(&id);
        c.changed()
    }
    Ok(())
}
async fn datagrams(c: &Shared, id: &str, conn: &Connection) -> Result<()> {
    let mut last = None;
    loop {
        let b = conn.read_datagram().await?;
        if b.as_ref() == [1] {
            if last.is_none_or(|t: Instant| t.elapsed() > Duration::from_millis(700)) {
                last = Some(Instant::now());
                if let Some(v) = c.links.lock().unwrap().get_mut(id) {
                    v.typing = last
                }
                c.changed();
                let cc = c.clone();
                tokio::spawn(async move {
                    sleep(Duration::from_secs(4)).await;
                    cc.changed()
                });
            }
        } else {
            c.sound.packet(c, id, conn, &b);
        }
    }
}
async fn outbox(c: &Shared, id: &str, conn: &Connection, notify: Arc<Notify>) -> Result<()> {
    loop {
        let e = c.db().next(id)?;
        if e.is_none() {
            tokio::select! {_=notify.notified()=>continue,_=sleep(Duration::from_secs(9))=>()}
        }
        let duration = if e.as_ref().is_some_and(|e| e.body.size > 0) {
            300
        } else {
            14
        };
        timeout(Duration::from_secs(duration), async {
            let (mut s, mut r) = conn.open_bi().await?;
            let packet = match &e {
                Some(e) if e.own => Packet::Item(e.body.clone()),
                Some(e) => Packet::Read(e.body.uid.clone(), e.body.rev),
                None => Packet::Ping,
            };
            send(&mut s, &packet).await?;
            if let Some(e) = &e {
                if e.own && !e.body.file.is_empty() {
                    match recv(&mut r).await? {
                        Reply::Ready => send_file(c, e, &mut s).await?,
                        Reply::Ok => {
                            c.db().ack(id, &e.body.uid, e.body.rev, true, 1)?;
                            c.changed();
                            return Ok(());
                        }
                        _ => return Err(anyhow!("Файл не принят")),
                    }
                }
            }
            s.finish()?;
            ensure!(
                matches!(recv::<Reply>(&mut r).await?, Reply::Ok),
                "Нет подтверждения"
            );
            if let Some(e) = e {
                c.db().ack(
                    id,
                    &e.body.uid,
                    e.body.rev,
                    e.own,
                    if e.own { 1 } else { 2 },
                )?;
                c.changed()
            }
            Ok::<_, anyhow::Error>(())
        })
        .await??;
    }
}
async fn send_file(c: &Core, e: &Entry, s: &mut SendStream) -> Result<()> {
    ensure!(valid_uid(&e.token), "Нет вложения");
    let (path, key) = {
        let db = c.db();
        (db.file(&e.token), db.keys.key.clone())
    };
    let mut f = tokio::fs::File::open(path).await?;
    let mut left = e.body.size;
    while left > 0 {
        let n = left.min(CHUNK as u64);
        let mut buf = vec![0; n as usize + 40];
        f.read_exact(&mut buf).await?;
        s.write_all(&open(&key, &format!("{}:{left}", e.token), &buf)?)
            .await?;
        left -= n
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
    b: Body,
    s: &mut SendStream,
    r: &mut RecvStream,
) -> Result<()> {
    b.check()?;
    let mut token = String::new();
    let mut tmp = Partial(None);
    if !b.file.is_empty() {
        token = uid();
        let (path, key) = {
            let db = c.db();
            if db.get(id, &b.uid, false)?.is_some() {
                return Ok(());
            }
            ensure!(db.available(b.size)?, "Нет места");
            (db.file(&token), db.keys.key.clone())
        };
        let mut f = tokio::fs::File::create_new(&path).await?;
        tmp.0 = Some(path);
        send(s, &Reply::Ready).await?;
        let mut left = b.size;
        while left > 0 {
            let n = left.min(CHUNK as u64);
            let mut buf = vec![0; n as usize];
            r.read_exact(&mut buf).await?;
            f.write_all(&seal(&key, &format!("{token}:{left}"), &buf)?)
                .await?;
            left -= n
        }
        f.sync_all().await?;
    }
    let stored = c.db().record(id, &b, false, &token)?;
    if stored {
        tmp.0 = None;
        (c.emit)(Event::Alert("Новое сообщение"));
        c.changed()
    }
    Ok(())
}
async fn inbox(c: &Shared, id: &str, conn: &Connection) -> Result<()> {
    let mut start = Instant::now();
    let mut count = 0;
    loop {
        let (mut s, mut r) = conn.accept_bi().await?;
        if start.elapsed() > Duration::from_secs(10) {
            start = Instant::now();
            count = 0
        }
        count += 1;
        ensure!(
            count < 150 && c.db().status(id) == Some(Status::Friend),
            "Лимит запросов"
        );
        match timeout(Duration::from_secs(12), recv(&mut r)).await?? {
            Packet::Item(b) => {
                timeout(Duration::from_secs(300), receive(c, id, b, &mut s, &mut r)).await??
            }
            Packet::Read(uid, rev) => {
                ensure!(valid_uid(&uid), "Неверный ID");
                if c.db().ack(id, &uid, rev, true, 2)? {
                    c.changed()
                }
            }
            Packet::Ping => (),
            _ => return Err(anyhow!("Неожиданный пакет")),
        }
        send(&mut s, &Reply::Ok).await?;
        s.finish()?;
    }
}
