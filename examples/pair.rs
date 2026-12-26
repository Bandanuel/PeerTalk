//! Test runner using isolated profiles and two independent Windows processes.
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
use net::*;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use tokio::time::{sleep, timeout};
use vault::*;
const MARK: &str = "PT_7F_DB_Незашифрованный_текст_38917";
const FILE: &str = "voice-test-payload-8175691";
async fn until(cond: impl Fn() -> bool, step: &str) -> Result<()> {
    let start = Instant::now();
    while !cond() {
        ensure!(start.elapsed() < Duration::from_secs(90), "Timeout: {step}");
        sleep(Duration::from_millis(90)).await;
    }
    println!("OK {step}");
    Ok(())
}
fn write(dir: &Path, name: &str, data: &str) -> Result<()> {
    let tmp = dir.join(format!("{name}.tmp"));
    fs::write(&tmp, data)?;
    fs::rename(tmp, dir.join(name))?;
    Ok(())
}
async fn side(dir: PathBuf, role: String, mode: String) -> Result<()> {
    let a = role == "a";
    let other = if a { "b" } else { "a" };
    let mut db = Db::load(&dir.join(&role))?;
    let me = db.id();
    let id = display(me);
    ensure!(parse(&id)? == me);
    ensure!(parse(&(id.clone() + "A")).is_err());
    let mut p = db.profile.clone();
    p.lan_only = matches!(
        mode.as_str(),
        "direct" | "lan" | "tcp" | "stale" | "both" | "invite"
    );
    p.direct_only = mode == "strict";
    if mode == "bad-relay" {
        p.relay = "https://127.0.0.1:1/".into();
        p.dht = false;
    }
    p.lan = matches!(mode.as_str(), "lan" | "auto");
    p.name = role.clone();
    db.configure(p)?;
    if a {
        let saved = Backup {
            seed: db.keys.secret.to_bytes(),
            name: "a".into(),
            avatar: String::new(),
        }
        .export("unittest-1-2-3")?;
        ensure!(Backup::import(&saved, "unittest-1-2-x").is_err());
        ensure!(Backup::import(&saved, "unittest-1-2-3")?.seed == db.keys.secret.to_bytes());
        let mut bad = seal(&db.keys.key, "test", b"abc")?;
        bad[30] ^= 1;
        ensure!(open(&db.keys.key, "test", &bad).is_err());
        let mut b = Body::new("file".into());
        b.file = "../abc".into();
        ensure!(b.check().is_err());
        b.file = "".into();
        b.size = MAX_FILE + 1;
        ensure!(b.check().is_err());
        println!("OK backup, bad password, ID, damaged ciphertext, unsafe path & size");
    }
    let core = Core::new(db, |e| match e {
        Event::Network(_) => (),
        Event::Error(_) => println!("BACKGROUND_NOTICE"),
        _ => (),
    });
    let ep = start_with(core.clone(), mode == "relay").await?;
    if matches!(mode.as_str(), "relay" | "public" | "tcp" | "stale") {
        let c = core.clone();
        let side = role.clone();
        tokio::spawn(async move {
            for _ in 0..6 {
                sleep(Duration::from_secs(14)).await;
                let now = chrono::Utc::now().format("%FT%T%.3fZ");
                println!("{now} {side} SERVICE {}", c.network.lock().unwrap());
                // Only event codes and UTC. Never print an ID, route or packet.
                for line in c.timeline("").lines().rev().take(5) {
                    let mut fields = line.split_whitespace();
                    if let (Some(time), Some(event)) = (fields.next(), fields.next())
                        && event
                            .bytes()
                            .all(|x| x.is_ascii_uppercase() || x.is_ascii_digit() || x == b'_')
                    {
                        println!("{time} {side} {event}");
                    }
                }
            }
        });
    }
    if mode == "relay" {
        timeout(Duration::from_secs(70), ep.online())
            .await
            .context("Relay offline")?
    }
    let addr = ep.addr();
    let mut silent_udp = None;
    let extra = if matches!(
        mode.as_str(),
        "tcp" | "stale" | "both" | "invite" | "strict" | "bad-relay"
    ) {
        if mode == "tcp" || mode == "stale" {
            // Use the actual bound ports, including the ephemeral fallback.
            until(|| core.route_link().is_ok(), "invitation available").await?;
            let (_, hints, _) = invite::decode(&core.route_link()?)?;
            let mut route = hints.context("no candidate")?;
            ensure!(!route.tcp.is_empty(), "no listening TCP candidate");
            if route.tcp.iter().any(|s| s.port() != core.mode.tcp_port) {
                println!("OK dynamic TCP port")
            }
            route.udp.clear();
            if mode == "stale" {
                // A local UDP socket consumes no packets and cannot answer QUIC.
                let mut silent = route.tcp[0];
                silent.set_port(0);
                let sock = std::net::UdpSocket::bind(silent)?;
                route.udp.push(sock.local_addr()?);
                silent_udp = Some(sock);
            }
            invitation(&core.db().keys.secret, route)?
        } else {
            core.route_link()?
        }
    } else if mode == "lan" {
        invite::nearby_code(me)
    } else if mode == "auto" || mode == "public" {
        invite::link(me)
    } else if mode == "direct" {
        addr.ip_addrs()
            .find(|ip| ip.is_ipv4())
            .context("No IPv4")?
            .to_string()
    } else if mode == "relay" {
        addr.relay_urls()
            .next()
            .context("No home relay")?
            .to_string()
    } else {
        "-".into()
    };
    write(&dir, &format!("{role}.addr"), &format!("{id} {extra}"))?;
    let remote = dir.join(format!("{other}.addr"));
    until(|| remote.exists(), "other process").await?;
    let text = fs::read_to_string(remote)?;
    let (peer, route) = text.split_once(' ').unwrap();
    let pk = parse(peer)?;
    ensure!(pk != me, "Expected two independent profiles");
    println!("{} {role} START", chrono::Utc::now().format("%FT%T%.3fZ"));
    if mode == "direct" || mode == "relay" {
        let addr = EndpointAddr::new(pk);
        let addr = if mode == "direct" {
            addr.with_ip_addr(route.parse()?)
        } else {
            addr.with_relay_url(route.parse().map_err(|_| anyhow::anyhow!("relay URL"))?)
        };
        core.routes
            .lock()
            .unwrap()
            .insert(peer.into(), addr.clone());
        if a {
            let conn = timeout(Duration::from_secs(35), ep.connect(addr, b"peertalk/2"))
                .await
                .context("initial test connection timed out")??;
            let (mut s, _) = conn.open_bi().await?;
            s.write_all(&u32::MAX.to_be_bytes()).await?;
            s.finish()?;
            timeout(Duration::from_secs(7), conn.closed()).await?;
            ensure!(core.db().contacts.is_empty());
            println!("OK oversized network frame rejected");
        }
    }
    if a || mode == "both" {
        let input =
            if route.starts_with("PTI2.") || route.starts_with("peertalk://") || mode == "lan" {
                route
            } else {
                peer
            };
        let t = Instant::now();
        if mode == "lan" {
            until(
                || core.preview_request(input).is_ok(),
                "nearby code resolved by mDNS",
            )
            .await?;
        }
        let preview = core.preview_request(input).unwrap_or_default();
        ensure!(core.request(input, &preview)? == peer);
        if mode != "both" {
            until(
                || {
                    matches!(
                        core.db().status(peer),
                        Some(Status::Delivered | Status::Accepting | Status::Friend)
                    )
                },
                "authenticated receipt",
            )
            .await?;
            println!(
                "OK elapsed_to_receipt_ms={} (90ms sampling)",
                t.elapsed().as_millis()
            );
        }
    } else {
        until(
            || core.db().status(peer) == Some(Status::Incoming),
            "contact request",
        )
        .await?;
        // No reverse invitation is injected here.
        core.update(peer, Status::Friend)?;
    }
    until(|| core.connected(peer), "authenticated session").await?;
    drop(silent_udp);
    ensure!(core.db().status(peer) == Some(Status::Friend));
    ensure!(core.db().contacts.len() == 1);
    println!(
        "{} {role} ROUTE {}",
        chrono::Utc::now().format("%FT%T%.3fZ"),
        core.route(peer)
    );
    if mode == "tcp" || mode == "stale" {
        ensure!(core.route(peer).contains("TCP"));
        ensure!(!core.voice_path(peer));
        ensure!(core.sound.dial(&core, peer, false).unwrap_err().to_string() == sound::text_only());
        ensure!(core.sound.info().is_none());
        core.retry();
        println!("OK TCP chat, no voice, network retry");
    }
    if matches!(
        mode.as_str(),
        "direct" | "both" | "strict" | "lan" | "invite"
    ) {
        ensure!(core.route(peer).contains("Прямое"));
    }
    if mode == "relay" {
        ensure!(core.route(peer).contains("relay"));
    }
    if a {
        let mut b = Body::new(MARK.into());
        core.db().record(peer, &b, true, "")?;
        core.wake(peer);
        until(
            || core.db().get(peer, &b.uid, true).unwrap().unwrap().state == 2,
            "read receipt",
        )
        .await?;
        b.rev += 1;
        b.text = "edit".into();
        core.db().record(peer, &b, true, "")?;
        core.wake(peer);
        until(
            || core.db().get(peer, &b.uid, true).unwrap().unwrap().state == 2,
            "edited",
        )
        .await?;
        b.rev += 1;
        b.text.clear();
        b.deleted = true;
        core.db().record(peer, &b, true, "")?;
        core.wake(peer);
        let data = FILE.repeat(10000);
        core.db().attach(
            peer,
            "sample.txt".into(),
            false,
            data.len() as u64,
            data.as_bytes(),
        )?;
        core.wake(peer);
        until(
            || core.db().count(peer, true, 0).unwrap() == 0 && dir.join("received").exists(),
            "deleted & file acknowledged",
        )
        .await?;
        until(
            || {
                core.db()
                    .history(peer, 1, "")
                    .unwrap()
                    .last()
                    .is_some_and(|x| x.body.text == "reverse")
            },
            "reverse reply",
        )
        .await?;
        core.db().read(peer)?;
        core.wake(peer);
        until(|| !core.connected(peer), "disconnect").await?;
        core.db()
            .record(peer, &Body::new("offline message".into()), true, "")?;
        core.wake(peer);
        write(&dir, "queued", "")?;
        until(
            || core.db().count(peer, true, 0).unwrap() == 0,
            "offline queue drained",
        )
        .await?;
        println!("a FINAL");
        write(&dir, "done", "")?;
    } else {
        until(
            || {
                core.db()
                    .history(peer, 1, "")
                    .unwrap()
                    .iter()
                    .any(|x| x.body.text == MARK)
            },
            "initial message",
        )
        .await?;
        let b = core.db().history(peer, 1, "")?.pop().unwrap().body;
        ensure!(!core.db().record(peer, &b, false, "")?);
        ensure!(
            !fs::read(dir.join("b/peertalk.db"))?
                .windows(MARK.len())
                .any(|w| w == MARK.as_bytes())
        );
        core.db().read(peer)?;
        core.wake(peer);
        until(
            || {
                core.db()
                    .history(peer, 1, "")
                    .unwrap()
                    .iter()
                    .any(|x| x.body.text == "edit")
            },
            "edit delivered",
        )
        .await?;
        core.db().read(peer)?;
        core.wake(peer);
        until(
            || core.db().history(peer, 4, "").unwrap().len() == 2,
            "incoming attachment",
        )
        .await?;
        let es = core.db().history(peer, 4, "")?;
        ensure!(es[0].body.deleted);
        let mut data = Vec::new();
        core.db().extract(&es[1], &mut data)?;
        ensure!(data == FILE.repeat(10000).as_bytes());
        ensure!(
            !fs::read(core.db().file(&es[1].token))?
                .windows(FILE.len())
                .any(|w| w == FILE.as_bytes())
        );
        println!(
            "OK encrypted DB, replay, tombstone, exact streamed attachment and encrypted storage"
        );
        write(&dir, "received", "")?;
        let reply = Body::new("reverse".into());
        core.db().record(peer, &reply, true, "")?;
        core.wake(peer);
        until(
            || {
                core.db()
                    .get(peer, &reply.uid, true)
                    .unwrap()
                    .unwrap()
                    .state
                    == 2
            },
            "reverse read receipt",
        )
        .await?;
        println!("b FINAL");
        sleep(Duration::from_millis(450)).await;
        ep.close().await;
        return Ok(());
    }
    ep.close().await;
    Ok(())
}
async fn restart(dir: PathBuf, mode: String) -> Result<()> {
    until(|| dir.join("queued").exists(), "queued while offline").await?;
    let db = Db::load(&dir.join("b"))?;
    ensure!(fs::read_to_string(dir.join("b.addr"))?.starts_with(&display(db.id())));
    let peer = db.contacts.keys().next().unwrap().clone();
    ensure!(db.history(&peer, 5, "")?.len() == 3);
    let c = Core::new(db, |_| {});
    let line = fs::read_to_string(dir.join("a.addr"))?;
    let route = line.split_once(' ').unwrap().1;
    let addr = EndpointAddr::new(parse(&peer)?);
    if mode == "direct" {
        c.routes
            .lock()
            .unwrap()
            .insert(peer.clone(), addr.clone().with_ip_addr(route.parse()?));
    }
    if mode == "relay" {
        c.routes
            .lock()
            .unwrap()
            .insert(peer.clone(), addr.with_relay_url(route.parse().unwrap()));
    }
    let ep = start_with(c.clone(), mode == "relay").await?;
    until(
        || {
            c.db()
                .history(&peer, 1, "")
                .unwrap()
                .iter()
                .any(|x| x.body.text == "offline message")
        },
        "same identity after restart, message received",
    )
    .await?;
    until(|| dir.join("done").exists(), "finished").await?;
    println!("b RESTART");
    ep.close().await;
    Ok(())
}
#[tokio::main]
async fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let dir = PathBuf::from(args.next().context(
        "pair <new test directory> direct|lan|relay|auto|public|tcp|stale|both|invite|strict|bad-relay",
    )?);
    let mode = args.next().unwrap_or("direct".into());
    if let Some(role) = args.next() {
        return if role == "restart" {
            restart(dir, mode).await
        } else {
            side(dir, role, mode).await
        };
    }
    fs::create_dir(&dir)?;
    let run = |role: &str| {
        Command::new(env::current_exe().unwrap())
            .arg(&dir)
            .arg(&mode)
            .arg(role)
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .spawn()
    };
    let mut b = run("b")?;
    let mut a = run("a")?;
    if !b.wait()?.success() {
        let _ = a.kill();
        anyhow::bail!("receiver failed")
    }
    let mut b = run("restart")?;
    ensure!(
        a.wait()?.success() && b.wait()?.success(),
        "sender or restart failed"
    );
    println!("PASS {mode}");
    Ok(())
}
