//! A local first-contact measurement. Only fresh disposable profiles, no injection
//! except the explicitly selected signed invitation or home relay. Sanitised JSONL.
#![allow(dead_code)]
#[macro_use]
#[path = "../src/i18n.rs"]
mod i18n;
#[path = "../src/db.rs"]
mod db;
#[path = "../src/net.rs"]
mod net;
#[allow(unused_imports)]
#[path = "../src/screen.rs"]
mod screen;
#[path = "../src/sound.rs"]
mod sound;
#[path = "../src/vault.rs"]
mod vault;
#[path = "../src/video.rs"]
mod video;
use anyhow::{Context, Result, ensure};
use db::*;
use iroh::EndpointAddr;
use iroh::Watcher;
use net::*;
use serde_json::json;
use std::{
    collections::BTreeSet,
    path::Path,
    time::{Duration, Instant},
};
use tokio::time::{sleep, timeout};
use vault::*;

fn pinned(mode: &str) -> Option<iroh::RelayUrl> {
    invite::relay(mode.strip_prefix("pool")?.parse().ok()?)
}
fn profile(dir: &Path, mode: &str) -> Result<Shared> {
    let mut db = Db::load(dir)?;
    let mut p = db.profile.clone();
    p.lan = mode == "lan";
    p.lan_only = matches!(mode, "lan" | "offline" | "network" | "silent");
    p.dht = !p.lan_only && mode != "home" && pinned(mode).is_none();
    if let Some(url) = pinned(mode) {
        p.relay = url.to_string();
    }
    p.public_lookup = mode == "combined";
    p.name = "QA".into();
    if matches!(mode, "custom" | "combined") {
        p.discovery = "https://127.0.0.1:1/pkarr".into();
    }
    db.configure(p)?;
    Ok(Core::new(db, |_| {}))
}

fn path(c: &Core, id: &str) -> &'static str {
    if let Some(link) = c.online(id) {
        if let Some(path) = link.conn.paths().iter().find(|p| p.is_selected()) {
            return if path.is_ip() {
                "quic-direct"
            } else {
                "quic-relay"
            };
        }
        "quic-unselected"
    } else if c.connected(id) {
        "tcp-tls"
    } else {
        "none"
    }
}

fn record(c: &Core, events: &mut BTreeSet<String>) {
    for line in c.timeline("").lines() {
        if let Some((utc, code)) = line.split_once(' ')
            && code
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
            && chrono::DateTime::parse_from_rfc3339(utc).is_ok()
        {
            events.insert(line.to_string());
        }
    }
}
async fn trial(mode: &str, index: u32, budget: Duration, dir: &Path) -> Result<()> {
    let a = profile(&dir.join("a"), mode)?;
    let b = profile(&dir.join("b"), mode)?;
    let (ia, ib) = (display(a.db().id()), display(b.db().id()));
    ensure!(ia != ib);
    let dns_ok = if let Some(url) = pinned(mode) {
        let host = url.host_str().context("invalid built-in relay")?;
        Some(
            timeout(Duration::from_secs(4), tokio::net::lookup_host((host, 443)))
                .await
                .is_ok_and(|r| r.is_ok_and(|mut a| a.next().is_some())),
        )
    } else {
        None
    };
    let (ea, eb) = tokio::try_join!(
        start_with(
            a.clone(),
            matches!(mode, "relay" | "home") || pinned(mode).is_some()
        ),
        start_with(
            b.clone(),
            matches!(mode, "relay" | "home") || pinned(mode).is_some()
        )
    )?;
    if mode == "home" || pinned(mode).is_some() {
        ea.address_lookup()?.clear();
        eb.address_lookup()?.clear();
    }
    let mut va = ea.home_relay_status();
    let mut vb = eb.home_relay_status();
    let (mut events_a, mut events_b) = (BTreeSet::new(), BTreeSet::new());
    let begin = Instant::now();
    let utc = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let mut request = None;
    let mut receipt = None;
    let mut incoming = None;
    let mut accepted = None;
    let mut connected = None;
    let mut sent = false;
    let mut ab = None;
    let mut ba = None;
    let mut active_a = None;
    let mut active_b = None;
    let mut overlap = None;
    let mut common = None;
    let mut manual = false;
    let mut reset = false;
    let mut payload = None;
    let mut transport = "none";
    let mut recovery = None;
    let silent = if mode == "silent" {
        Some(std::net::UdpSocket::bind("0.0.0.0:0")?)
    } else {
        None
    };
    loop {
        let ms = begin.elapsed().as_millis() as u64;
        let ra = va.get();
        let rb = vb.get();
        let a_up = ra.iter().any(|r| r.is_connected());
        let b_up = rb.iter().any(|r| r.is_connected());
        if a_up {
            active_a.get_or_insert(ms);
        }
        if b_up {
            active_b.get_or_insert(ms);
        }
        if a_up && b_up {
            overlap.get_or_insert(ms);
        }
        if ra
            .iter()
            .any(|r| r.is_connected() && rb.iter().any(|t| t.is_connected() && t.url() == r.url()))
        {
            common.get_or_insert(ms);
        }
        if request.is_none() {
            let input = match mode {
                "relay" | "home" | "pool1" | "pool2" | "pool3" | "pool4" => {
                    if a_up && b_up {
                        (if mode == "home" { &ra } else { &rb })
                            .iter()
                            .find(|r| r.is_connected())
                            .map(|r| {
                                a.routes.lock().unwrap().insert(
                                    ib.clone(),
                                    EndpointAddr::new(eb.id()).with_relay_url(r.url().clone()),
                                );
                                ib.clone()
                            })
                    } else {
                        None
                    }
                }
                "lan" => {
                    Some(invite::nearby_code(eb.id())).filter(|s| a.preview_request(s).is_ok())
                }
                "signed" | "network" | "offline" | "silent" => b.route_link().ok(),
                _ => Some(ib.clone()),
            };
            if let Some(mut input) = input {
                if let Some(socket) = &silent {
                    let (_, routes, _) = invite::decode(&input)?;
                    let mut r = routes.context("no invitation")?;
                    r.udp.retain(|ip| ip.is_ipv4());
                    for ip in &mut r.udp {
                        ip.set_port(socket.local_addr()?.port())
                    }
                    ensure!(!r.udp.is_empty() && !r.tcp.is_empty());
                    input = invite::route_link(&b.db().keys.secret, &r, 0)?;
                }
                if mode == "offline" || mode == "network" {
                    payload = Some(input);
                    input = ib.clone();
                }
                request = Some(ms);
                let preview = a.preview_request(&input)?;
                ensure!(a.request(&input, &preview)? == ib);
            }
        }
        if request.is_some() && mode == "manual" && !manual && ms >= 1500 {
            a.check(&ib)?;
            manual = true;
        }
        if mode == "offline" && ms >= 1000 && !manual {
            a.check(&ib)?;
            manual = true;
        }
        if mode == "network" && ms >= 1000 && !reset {
            a.retry();
            b.retry();
            reset = true;
        }
        if ms >= 2000
            && let Some(s) = payload.take()
        {
            a.request(&s, "")?;
        }
        if b.db().status(&ia) == Some(Status::Incoming) {
            incoming.get_or_insert(ms);
        }
        if receipt.is_none() && a.db().status(&ib) == Some(Status::Delivered) {
            receipt = Some(ms);
            b.update(&ia, Status::Friend)?;
            accepted = Some(ms);
        }
        let ready = a.connected(&ib)
            && b.connected(&ia)
            && a.db().status(&ib) == Some(Status::Friend)
            && b.db().status(&ia) == Some(Status::Friend);
        if ready && connected.is_none() {
            connected = Some(ms);
            transport = path(&a, &ib);
            if mode == "network" {
                a.drop_peer(&ib);
                a.retry();
                b.retry();
            }
        } else if mode == "network" && ready && connected.is_some() && recovery.is_none() {
            recovery = Some(ms);
        }
        if transport == "none" && a.connected(&ib) {
            transport = path(&a, &ib);
        }
        if ready && (mode != "network" || recovery.is_some()) && !sent {
            a.db().record(&ib, &Body::new("alpha".into()), true, "")?;
            b.db().record(&ia, &Body::new("bravo".into()), true, "")?;
            a.wake(&ib);
            b.wake(&ia);
            sent = true;
        }
        if sent {
            if ab.is_none()
                && b.db()
                    .history(&ia, 4, "")?
                    .iter()
                    .any(|item| item.body.text == "alpha")
            {
                ab = Some(ms)
            }
            if ba.is_none()
                && a.db()
                    .history(&ib, 4, "")?
                    .iter()
                    .any(|item| item.body.text == "bravo")
            {
                ba = Some(ms)
            }
        }
        record(&a, &mut events_a);
        record(&b, &mut events_b);
        if begin.elapsed() >= budget || (ab.is_some() && ba.is_some() && (!manual || ms > 14000)) {
            break;
        }
        sleep(Duration::from_millis(25)).await;
    }
    let row = json!({"scope":"windows-single-host","mode":mode,"index":index,"utc":utc,
        "limit_ms":budget.as_millis(),"request_ms":request,"incoming_ms":incoming,"receipt_ms":receipt,
        "accepted_ms":accepted,"chat_ms":connected,"transport":transport,"recovered_ms":recovery,"ab_ms":ab,"ba_ms":ba,
        "relay_dns_ok":dns_ok,"a_relay_ms":active_a,"b_relay_ms":active_b,"both_online_ms":overlap,"common_home_ms":common,
        "a":events_a,"b":events_b});
    println!("{row}");
    tokio::join!(ea.close(), eb.close());
    Ok(())
}
#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().collect();
    let mode = args.get(1).context("mode")?.as_str();
    ensure!(matches!(
        mode,
        "public"
            | "signed"
            | "network"
            | "offline"
            | "relay"
            | "pool1"
            | "pool2"
            | "pool3"
            | "pool4"
            | "combined"
            | "home"
            | "silent"
            | "lan"
            | "manual"
            | "custom"
    ));
    let n: u32 = args.get(2).context("trials")?.parse()?;
    let seconds: u64 = args.get(3).context("seconds")?.parse()?;
    ensure!((1..=20).contains(&n) && (2..=180).contains(&seconds));
    for index in 1..=n {
        let dir = std::env::temp_dir().join(format!("first-{}", uid()));
        std::fs::create_dir(&dir)?;
        let result = timeout(
            Duration::from_secs(seconds + 30),
            trial(mode, index, Duration::from_secs(seconds), &dir),
        )
        .await;
        for _ in 0..40 {
            if std::fs::remove_dir_all(&dir).is_ok() || !dir.exists() {
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
        ensure!(!dir.exists(), "test folder cleanup failed");
        result??;
    }
    Ok(())
}
