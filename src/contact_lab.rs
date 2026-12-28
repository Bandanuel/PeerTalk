//! Private stdin/stdout protocol for qa/contact_lab.py. Never persist the wire
//! objects: a signed ticket and disposable peer ID are sent only to the controller.
use super::*;
use serde_json::{Value, json};
use std::io::{BufRead, Write};

pub(super) struct Clock {
    start: Instant,
    events: Vec<(u64, String)>,
}
impl Clock {
    pub(super) fn record(&mut self, event: &str) {
        if self.events.len() < 2048 {
            self.events
                .push((self.start.elapsed().as_micros() as u64, event.into()));
        }
    }
}
fn utc() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}
fn send(obj: Value) {
    println!("FC {obj}");
    std::io::stdout().flush().unwrap();
}
fn candidate(ip: &SocketAddr) -> String {
    format!(
        "{}-{}",
        if ip.is_ipv4() { "v4" } else { "v6" },
        if publishable(ip) {
            "global"
        } else if private(ip) {
            "private"
        } else {
            "special"
        }
    )
}
fn describe(c: &Shared, ep: &Endpoint, kind: &str) -> Result<(String, Value)> {
    let original = c.route_link()?;
    let (pk, raw, via) = invite::decode(&original)?;
    ensure!(pk == ep.id());
    let mut r = raw.context("missing")?;
    let mut relay = via;
    match kind {
        "tcp" => {
            r.udp.clear();
            relay = 0;
        }
        "udp" => {
            r.tcp.clear();
            relay = 0;
        }
        "relay" => {
            r.udp.clear();
            r.tcp.clear();
        }
        "local" => {
            r.udp.retain(private);
            r.tcp.retain(private);
            relay = 0;
        }
        "external" => {
            r.udp.retain(publishable);
            r.tcp.clear();
            relay = 0;
        }
        "full" => (),
        _ => anyhow::bail!("mode"),
    }
    let ticket = if kind == "full" {
        original
    } else {
        invite::route_link(&c.db().keys.secret, &r, relay)?
    };
    let (key, verified, code) = invite::decode(&ticket)?;
    ensure!(key == pk && code == relay && verified.as_ref() == Some(&r));
    let info = json!({"udp":r.udp.iter().map(candidate).collect::<Vec<_>>(),
        "tcp":r.tcp.iter().map(candidate).collect::<Vec<_>>(),
        "relay":relay,"ttl_s":r.until-chrono::Utc::now().timestamp(),"fresh":r.fresh()});
    Ok((ticket, info))
}
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "private peer process, use qa/contact_lab.py"]
async fn contact_worker() -> Result<()> {
    let start = Instant::now();
    let epoch = utc();
    let dir = PathBuf::from(std::env::var_os("PT_PAIR_TMP").context("temporary profile")?);
    ensure!(
        dir.file_name().is_some_and(|n| n == "peer")
            && dir.parent().is_some_and(|p| p.join(".pt-pair").is_file())
    );
    let mut db = Db::load(&dir)?;
    let me = display(db.id());
    let mode = std::env::var("PT_PAIR_MODE")?;
    let mut profile = db.profile.clone();
    profile.name = "FC".into();
    profile.lan = mode == "auto" || mode == "lan";
    profile.lan_only = mode == "lan";
    profile.direct_only = mode == "direct";
    profile.dht = !matches!(mode.as_str(), "direct" | "lan" | "isolated");
    if mode == "isolated" {
        profile.discovery = "https://127.0.0.1:1/pkarr/".into();
    }
    db.configure(profile)?;
    let core = Core::new(db, |_| {});
    let mut clock = Clock {
        start,
        events: vec![(0, "PROCESS_READY".into())],
    };
    clock.record("PROFILE_READY");
    *core.routing.lab.lock().unwrap() = Some(clock);
    let ep = start_with(core.clone(), mode == "relay").await?;
    core.trace("", "WORKER_READY");
    let snapshots = Arc::new(Mutex::new(Vec::new()));
    let (c, e, s) = (core.clone(), ep.clone(), snapshots.clone());
    let sampler = tokio::spawn(async move {
        let mut next = 0;
        let mut prev = None;
        let mut generation = 0;
        let mut proof = false;
        let mut preferred = None;
        loop {
            let t = start.elapsed().as_millis() as u64;
            let addr = c.routing.addresses.lock().unwrap().clone();
            let home = c.routing.home.lock().unwrap().clone();
            let report = e.net_report().get();
            let choice = report
                .as_ref()
                .and_then(|r| r.preferred_relay.as_ref())
                .map(invite::relay_code);
            let verified = proof
                || c.routing
                    .lab
                    .lock()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .events
                    .iter()
                    .any(|(_, x)| x == "CONTACT_RECEIPT" || x == "CONTACT_REQUEST_RECEIVED");
            let changed = prev.as_ref() != Some(&(addr.clone(), home.clone()));
            if changed {
                generation += 1;
                prev = Some((addr, home));
            }
            let sample = [0, 1000, 3000, 5000]
                .get(next)
                .copied()
                .filter(|ms| t >= *ms);
            if sample.is_some() || changed || preferred != choice || proof != verified {
                if sample.is_some() {
                    next += 1
                }
                preferred = choice;
                proof = verified;
                let meta = describe(&c, &e, "full").ok().map(|(_, v)| v);
                let mut ss = s.lock().unwrap();
                if ss.len() < 64 {
                    ss.push(json!({"ms":t,"scheduled_ms":sample,"generation":generation,
                    "preferred":choice,"verified_exchange":verified,"invite":meta}));
                }
            }
            sleep(Duration::from_millis(40)).await;
        }
    });
    send(json!({"id":me,"epoch":epoch,"ready_us":start.elapsed().as_micros()}));
    let mut peer = String::new();
    let mut op = String::new();
    for line in std::io::stdin().lock().lines() {
        let a: Vec<String> = serde_json::from_str(&line?)?;
        let arg = a.get(1).map(String::as_str).unwrap_or_default();
        let reply = match a[0].as_str() {
            "peer" => {
                ensure!(arg != me && parse(arg).is_ok());
                peer = arg.into();
                json!(true)
            }
            "ticket" => {
                core.trace("", "INVITE_START");
                if let Ok((ticket, meta)) = describe(&core, &ep, arg) {
                    core.trace("", "INVITE_SIGNED");
                    json!({"ticket":ticket,"meta":meta,"us":start.elapsed().as_micros()})
                } else {
                    core.trace("", "INVITE_UNAVAILABLE");
                    Value::Null
                }
            }
            "probe" => {
                let (c, id) = (core.clone(), peer.clone());
                let pk = parse(&peer)?;
                tokio::spawn(async move {
                    discovery::readback(&c, &id, pk).await;
                });
                json!(true)
            }
            "request" => {
                ensure!(invite::decode(arg)?.0 == parse(&peer)?);
                core.trace("", "REQUEST_INPUT");
                ensure!(core.request(arg, "")? == peer);
                let db = core.db();
                let contact = &db.contacts[&peer];
                if !op.is_empty() {
                    ensure!(op == contact.sync.op);
                }
                op = contact.sync.op.clone();
                ensure!(db.contacts.len() == 1);
                json!(true)
            }
            "accept" => {
                core.trace("", "ACCEPT_ACTION");
                core.update(&peer, Status::Friend)?;
                json!(true)
            }
            "send" => {
                core.db().record(&peer, &Body::new(arg.into()), true, "")?;
                core.wake(&peer);
                json!(true)
            }
            "network" => {
                core.retry();
                json!(true)
            }
            "state" => {
                let path = if let Some(link) = core.online(&peer) {
                    if is_direct(&link.conn) {
                        "quic-direct"
                    } else {
                        "quic-relay-or-pending"
                    }
                } else if core.connected(&peer) {
                    "tcp-tls"
                } else {
                    "none"
                };
                let status = core.db().status(&peer);
                let rows = if status == Some(Status::Friend) {
                    core.db().history(&peer, 12, "")?
                } else {
                    Vec::new()
                };
                let events =
                    std::mem::take(&mut core.routing.lab.lock().unwrap().as_mut().unwrap().events);
                let snaps = std::mem::take(&mut *snapshots.lock().unwrap());
                let relay = core
                    .routing
                    .home
                    .lock()
                    .unwrap()
                    .iter()
                    .map(invite::relay_code)
                    .collect::<Vec<_>>();
                json!({"us":start.elapsed().as_micros(),"events":events,"samples":snaps,"home":relay,
                    "received":rows.iter().filter(|r|!r.own && r.body.text==arg).count(),
                    "ack":rows.iter().filter(|r|r.own && r.state>=1).count(),
                    "incoming":status==Some(Status::Incoming),"friend":status==Some(Status::Friend),"path":path})
            }
            "quit" => break,
            _ => anyhow::bail!("unknown command"),
        };
        send(reply);
    }
    sampler.abort();
    ep.close().await;
    Ok(())
}
