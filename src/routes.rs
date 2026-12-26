use super::*;
use futures_util::StreamExt;
use iroh::{
    TransportAddr,
    address_lookup::{AddrFilter, AddressLookup},
    endpoint::ConnectOptions,
};
use iroh_mainline_address_lookup::DhtAddressLookup;
use std::{net::SocketAddr, time::SystemTime};

#[derive(Default)]
struct Attempt {
    due: Option<Instant>,
    fails: u8,
    phase: &'static str,
    error: &'static str,
    lookup: &'static str,
    check: &'static str,
}
#[derive(Default)]
pub struct Routing {
    attempts: Mutex<HashMap<String, Attempt>>,
    addresses: Mutex<Option<Routes>>,
    dht: Mutex<Option<DhtAddressLookup>>,
    bootstrap: Mutex<&'static str>,
    bootstrap_dns: Mutex<Option<usize>>,
    probe: Mutex<&'static str>,
    pub(super) ready: Mutex<bool>,
    checks: Mutex<HashMap<String, bool>>,
    events: Mutex<std::collections::VecDeque<(String, String)>>,
}
fn backoff(failures: u8, jitter: u8) -> Duration {
    Duration::from_millis(
        (2000u64 << failures.saturating_sub(1).min(6)).min(120000) * (850 + jitter as u64) / 1000,
    )
}
impl Routing {
    pub fn pause(&self) {
        self.dht.lock().unwrap().take();
        self.addresses.lock().unwrap().take();
        *self.ready.lock().unwrap() = false;
        self.checks.lock().unwrap().clear();
        *self.bootstrap_dns.lock().unwrap() = None;
        *self.probe.lock().unwrap() = crate::i18n::t("stopped");
    }
    fn modify(&self, id: &str, f: impl FnOnce(&mut Attempt)) {
        let mut map = self.attempts.lock().unwrap();
        if map.len() < 320 || map.contains_key(id) {
            f(map.entry(id.to_owned()).or_default());
        }
    }
    pub(super) fn expedite(&self, id: &str) {
        self.modify(id, |a| {
            a.due = None;
            a.fails = 0;
            a.error = "";
        })
    }
    pub(super) fn reset(&self) {
        for a in self.attempts.lock().unwrap().values_mut() {
            a.due = None;
            a.fails = 0;
        }
    }
    pub(super) fn success(&self, id: &str) {
        self.modify(id, |a| {
            a.phase = "";
            a.error = "";
            a.fails = 0;
            a.due = Some(Instant::now() + Duration::from_secs(35));
            if !a.check.is_empty() {
                a.check = crate::i18n::t("negotiation_response_received");
            }
        })
    }
    pub(super) fn sent(&self, id: &str) {
        self.modify(id, |a| {
            a.phase = crate::i18n::t("request_sent_waiting_for_receipt")
        });
    }
    pub(super) fn pong(&self, id: &str) {
        self.modify(id, |a| {
            if a.check == crate::i18n::t("waiting_for_tls_response") {
                a.check = crate::i18n::t("response_over_tcp_tls");
            }
        })
    }
    pub(super) fn lost(&self, id: &str) {
        self.modify(id, |a| {
            a.phase = crate::i18n::t("reconnecting_2");
            a.due = Some(Instant::now() + Duration::from_secs(1));
        })
    }
    pub(super) fn incompatible(&self, id: &str) {
        self.modify(id, |a| {
            a.error = crate::i18n::t("both_pcs_need_version_0_2");
            a.phase = "";
            a.fails = 5;
            a.due = Some(Instant::now() + Duration::from_secs(120));
        })
    }
    fn failed(&self, id: &str, reason: &'static str) {
        self.modify(id, |a| {
            a.phase = "";
            a.error = reason;
            a.fails = a.fails.saturating_add(1);
            a.due = Some(Instant::now() + backoff(a.fails, random::<1>()[0]));
            if !a.check.is_empty() {
                a.check = crate::i18n::t("no_response_from_peer");
            }
        })
    }
    fn due(&self, id: &str) -> Instant {
        self.attempts
            .lock()
            .unwrap()
            .get(id)
            .and_then(|v| v.due)
            .unwrap_or_else(Instant::now)
    }
}
pub(super) fn is_direct(c: &Connection) -> bool {
    c.paths().iter().any(|p| p.is_selected() && p.is_ip())
}
// Exclude shared carrier ranges, reserved and documentation addresses from
// direct-mode publication even if a local interface reports one of them.
fn publishable(ip: &SocketAddr) -> bool {
    if private(ip) || !Routes::allowed(ip) {
        return false;
    }
    match ip.ip() {
        std::net::IpAddr::V4(v) => {
            let [a, b, c, _] = v.octets();
            a != 0
                && a < 224
                && !(a == 100 && (64..=127).contains(&b))
                && !(a == 198 && (b == 18 || b == 19))
                && !v.is_documentation()
                && !(a == 192 && b == 0 && c == 0)
        }
        std::net::IpAddr::V6(v) => {
            v.segments()[0] & 0xe000 == 0x2000 && v.segments()[..2] != [0x2001, 0xdb8]
        }
    }
}
fn private(a: &SocketAddr) -> bool {
    match a.ip() {
        std::net::IpAddr::V4(ip) => ip.is_private() || ip.is_loopback(),
        std::net::IpAddr::V6(ip) => ip.is_unique_local() || ip.is_loopback(),
    }
}
impl Core {
    /// Store fixed event names only. No transport errors, route strings, ports or payloads.
    pub(super) fn trace(&self, id: &str, event: &'static str) {
        let mut events = self.routing.events.lock().unwrap();
        if events.len() >= 128 {
            events.pop_front();
        }
        events.push_back((
            brief(id),
            format!("{} {event}", chrono::Utc::now().format("%FT%T%.3fZ")),
        ));
    }
    pub fn timeline(&self, id: &str) -> String {
        let peer = brief(id);
        let events = self.routing.events.lock().unwrap();
        let mut lines = events
            .iter()
            .rev()
            .filter(|(key, _)| peer.is_empty() || key.is_empty() || key == &peer)
            .take(30)
            .map(|(k, line)| format!("{line} {k}"))
            .collect::<Vec<_>>();
        lines.reverse();
        lines.join("\n")
    }
    pub fn connected(&self, id: &str) -> bool {
        self.online(id).is_some() || self.tcp.lock().unwrap().contains_key(id)
    }
    pub fn route(&self, id: &str) -> &'static str {
        if let Some(l) = self.online(id) {
            if is_direct(&l.conn) {
                crate::i18n::t("direct_connection_quic")
            } else if l.conn.paths().iter().any(|p| p.is_selected() && !p.is_ip()) {
                crate::i18n::t("encrypted_connection_via_relay")
            } else {
                crate::i18n::t("choosing_route")
            }
        } else if self.tcp.lock().unwrap().contains_key(id) {
            crate::i18n::t("direct_connection_tcp_tls")
        } else {
            crate::i18n::t("no_connection")
        }
    }
    pub fn peer_status(&self, id: &str) -> &'static str {
        if self.connected(id) {
            return self.route(id);
        }
        let map = self.routing.attempts.lock().unwrap();
        if let Some(a) = map.get(id) {
            if !a.phase.is_empty() {
                return a.phase;
            }
            if !a.error.is_empty() {
                return a.error;
            }
        }
        crate::i18n::t("waiting_for_connection")
    }
    pub fn invite(&self) -> Result<String> {
        let mut hints = self
            .routing
            .addresses
            .lock()
            .unwrap()
            .clone()
            .context(crate::i18n::t("network_still_starting"))?;
        hints.until = chrono::Utc::now().timestamp() + 3600;
        invitation(&self.db().keys.secret, hints)
    }
    pub fn check(&self, id: &str) -> Result<()> {
        ensure!(!id.is_empty(), crate::i18n::t("select_a_contact_first"));
        ensure!(
            self.db().status(id).is_some_and(Status::consent),
            crate::i18n::t("send_or_accept_a_request_before")
        );
        {
            let mut checks = self.routing.checks.lock().unwrap();
            ensure!(
                !checks.contains_key(id),
                crate::i18n::t("check_already_running")
            );
            ensure!(
                checks.len() < 8,
                crate::i18n::t("wait_for_checks_to_finish")
            );
            checks.insert(id.into(), false);
        }
        self.routing
            .modify(id, |a| a.check = crate::i18n::t("checking_routes"));
        self.dial.notify_one();
        Ok(())
    }
    pub fn diagnostics(&self, id: &str) -> String {
        let db = self.db();
        let addr = self.routing.addresses.lock().unwrap();
        let count = addr.as_ref().map(|r| r.udp.len()).unwrap_or_default();
        let listener = addr.as_ref().is_some_and(|r| !r.tcp.is_empty());
        drop(addr);
        let lan = if self.mode.lan {
            crate::i18n::t("mdns_enabled")
        } else {
            crate::i18n::t("mdns_disabled")
        };
        let state = self.network.lock().unwrap().clone();
        let dht = if self.mode.lan_only || !self.mode.dht {
            crate::i18n::t("disabled")
        } else if self.routing.dht.lock().unwrap().is_some() {
            crate::i18n::t("discovery_enabled")
        } else {
            crate::i18n::t("not_running")
        };
        let messages = db
            .contacts
            .keys()
            .filter_map(|id| db.count(id, true, 0).ok())
            .sum::<usize>();
        let pending = db.contacts.values().filter(|x| x.sync.outstanding).count();
        let mut s = tf!(
            "peertalk_protocol_3_2_nlocal_addresses",
            count,
            lan,
            dht,
            messages,
            pending,
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            if listener {
                crate::i18n::t("listening")
            } else {
                crate::i18n::t("no_address")
            },
            *self.routing.bootstrap.lock().unwrap(),
            *self.routing.probe.lock().unwrap(),
            state
        );
        if let Some(n) = *self.routing.bootstrap_dns.lock().unwrap() {
            s.push_str(&tf!("ndht_bootstrap_dns_n_of_4", n));
        }
        if let Some(x) = db.contacts.get(id) {
            let seen = chrono::DateTime::from_timestamp(x.sync.last_seen, 0)
                .filter(|d| d.timestamp() > 0)
                .map(|v| v.format("%FT%TZ").to_string())
                .unwrap_or_else(|| crate::i18n::t("never").into());
            let status = self.peer_status(id);
            let connected = self.connected(id);
            let m = self.routing.attempts.lock().unwrap();
            let next = m
                .get(id)
                .and_then(|a| a.due)
                .filter(|_| !connected && (x.status.consent() || x.sync.outstanding))
                .map(|t| tf!("s_2", t.saturating_duration_since(Instant::now()).as_secs()))
                .unwrap_or_else(|| "—".into());
            s.push_str(&tf!(
                "npeer_status_nlast_connection_seen_nnext",
                status,
                seen,
                next
            ));
            if let Some(a) = m.get(id) {
                for v in [a.lookup, a.error, a.check] {
                    if !v.is_empty() && v != status {
                        s.push('\n');
                        s.push_str(v);
                    }
                }
            }
        }
        if self.mode.direct_only || self.mode.lan_only {
            s.push_str(crate::i18n::t("nrelay_disabled_if_direct_connection_fails"));
        }
        s.push_str(crate::i18n::t("nrelay_and_peer_connections_are_checked"));
        if !id.is_empty() && self.connected(id) && !self.voice_path(id) {
            s.push_str(crate::i18n::t("nchat_available_calls_unavailable"));
        }
        s.push_str(&tf!(
            "nutc_events_n",
            chrono::Utc::now().format("%FT%TZ"),
            self.timeline(id)
        ));
        s
    }
    pub(super) fn remember(&self, id: &str, conn: &Connection) {
        let mut ips = Vec::new();
        for path in conn.paths().iter() {
            if let TransportAddr::Ip(a) = path.remote_addr()
                && Routes::allowed(a)
            {
                ips.push(*a);
            }
        }
        if ips.is_empty() {
            return;
        }
        let mut db = self.db();
        if let Some(mut x) = db
            .contacts
            .get(id)
            .cloned()
            .filter(|x| !matches!(x.status, Status::Blocked | Status::Removed))
        {
            let old = x.sync.route.take().filter(Routes::fresh);
            if old.as_ref().is_some_and(|r| {
                ips.iter().all(|ip| r.udp.contains(ip))
                    && r.until > chrono::Utc::now().timestamp() + 1800
            }) {
                return;
            }
            let tcp = old.as_ref().map(|r| r.tcp.clone()).unwrap_or_default();
            if let Some(prev) = &old {
                for a in &prev.udp {
                    if !ips.contains(a) {
                        ips.push(*a)
                    }
                }
            }
            ips.truncate(8);
            let until = if !tcp.is_empty() {
                old.unwrap().until
            } else {
                chrono::Utc::now().timestamp() + 86400
            };
            x.sync.route = Some(Routes {
                until,
                udp: ips,
                tcp,
            });
            let _ = db.set(id, x);
        }
    }
}
pub(super) async fn watch(c: &Shared, e: &Endpoint, forced: bool) {
    *c.routing.ready.lock().unwrap() = true;
    *c.routing.bootstrap.lock().unwrap() = crate::i18n::t("no_data");
    *c.routing.probe.lock().unwrap() = crate::i18n::t("no_data");
    let ports = if forced {
        vec![]
    } else {
        tcp::listen(c, e).await.unwrap_or_default()
    };
    if c.mode.dht && !c.mode.lan_only {
        let core = c.clone();
        let ep = e.clone();
        tokio::spawn(async move {
            let mut b = DhtAddressLookup::builder().secret_key(ep.secret_key().clone());
            // Default DHT hints include relay addresses only. Direct mode opts into IP publication.
            if core.mode.direct_only {
                b = b.addr_filter(AddrFilter::new(|addrs| {
                    std::borrow::Cow::Owned(
                        addrs
                            .iter()
                            .filter(|a| matches!(a,TransportAddr::Ip(ip) if publishable(ip)))
                            .cloned()
                            .collect(),
                    )
                }));
            }
            if let Ok(Ok(service)) = tokio::task::spawn_blocking(move || b.build()).await {
                if ep.is_closed() {
                    return;
                }
                if let Ok(list) = ep.address_lookup() {
                    list.add(service.clone());
                    *core.routing.dht.lock().unwrap() = Some(service);
                    core.routing.reset();
                    core.dial.notify_one();
                }
            } else {
                core.log("DHT_UNAVAILABLE");
            }
        });
    }
    let e = e.clone();
    let c = c.clone();
    tokio::spawn(async move {
        let mut addr = e.watch_addr();
        let mut report = e.net_report();
        let mut previous = SystemTime::now();
        let mut prev = addr.get();
        loop {
            let now = addr.get();
            let mut udp: Vec<_> = now
                .ip_addrs()
                .copied()
                .filter(Routes::allowed)
                .take(8)
                .collect();
            if let Some(r) = report.get() {
                *c.routing.probe.lock().unwrap() = match (r.udp_v4, r.udp_v6) {
                    (true, true) => crate::i18n::t("udp_v4_and_v6"),
                    (false, true) => "UDP v6",
                    (true, false) => "UDP v4",
                    _ => crate::i18n::t("udp_unconfirmed"),
                };
                for a in [
                    r.global_v4.map(SocketAddr::V4),
                    r.global_v6.map(SocketAddr::V6),
                ]
                .into_iter()
                .flatten()
                {
                    if Routes::allowed(&a) && !udp.contains(&a) {
                        udp.insert(0, a);
                    }
                }
            }
            udp.truncate(8);
            let tcp = udp
                .iter()
                .filter_map(|a| {
                    ports
                        .iter()
                        .find(|(v, _)| *v == a.is_ipv4())
                        .map(|(_, p)| SocketAddr::new(a.ip(), *p))
                })
                .collect();
            *c.routing.addresses.lock().unwrap() = Some(Routes { udp, tcp, until: 0 });
            let resumed = previous
                .elapsed()
                .is_ok_and(|t| t > Duration::from_secs(40));
            if resumed {
                e.network_change().await;
            }
            if resumed || prev.ip_addrs().ne(now.ip_addrs()) {
                c.refresh_routes();
            }
            prev = now;
            previous = SystemTime::now();
            tokio::select! {v=addr.updated()=>if v.is_err(){break},v=report.updated()=>if v.is_err(){break},_=e.closed()=>break,_=sleep(Duration::from_secs(15))=>()}
        }
    });
}

async fn inspect(c: Shared, e: Endpoint, id: String) {
    let Ok(pk) = parse(&id) else { return };
    if let Ok(service) = e.address_lookup() {
        let mut list = Box::pin(service.resolve(pk));
        c.trace(&id, "LOOKUP_START");
        let found = timeout(Duration::from_secs(6), async {
            while let Some(answer) = list.next().await {
                if matches!(answer, Ok(Ok(_))) {
                    return true;
                }
            }
            false
        })
        .await
        .unwrap_or(false);
        c.trace(
            &id,
            if found {
                "LOOKUP_RESULT"
            } else {
                "LOOKUP_NO_RESULT"
            },
        );
        c.routing.modify(&id, |a| {
            a.lookup = if found {
                crate::i18n::t("id_lookup_address_found")
            } else {
                crate::i18n::t("id_lookup_no_reply_in_6")
            }
        });
    }
    let dht = c.routing.dht.lock().unwrap().clone();
    if let Some(dht) = dht {
        // Names from the pinned n0-mainline DEFAULT_BOOTSTRAP_NODES. Count
        // DNS responses separately from a verified DHT lookup or peer reply.
        let nodes = [
            "router.bittorrent.com:6881",
            "dht.transmissionbt.com:6881",
            "dht.libtorrent.org:25401",
            "relay.pkarr.org:6881",
        ];
        let dns = futures_util::future::join_all(nodes.into_iter().map(|node| async move {
            timeout(Duration::from_secs(3), tokio::net::lookup_host(node))
                .await
                .is_ok_and(|v| v.is_ok_and(|mut ips| ips.next().is_some()))
        }))
        .await;
        *c.routing.bootstrap_dns.lock().unwrap() = Some(dns.into_iter().filter(|v| *v).count());
        if let Some(mut stream) = dht.resolve(pk) {
            let answer = timeout(Duration::from_secs(5), stream.next()).await;
            *c.routing.bootstrap.lock().unwrap() = if matches!(answer, Ok(Some(Ok(_)))) {
                crate::i18n::t("signed_dht_record_received")
            } else {
                crate::i18n::t("unconfirmed")
            };
        }
    }
    if let Some(l) = c.online(&id) {
        let ping = async {
            let (mut s, mut r) = l.conn.open_bi().await?;
            transmit(&c, &id, None, &mut s, &mut r).await
        };
        let ok = matches!(timeout(Duration::from_secs(6), ping).await, Ok(Ok(())));
        c.trace(
            &id,
            if ok {
                "QUIC_PING_OK"
            } else {
                "QUIC_PING_FAILED"
            },
        );
        c.routing.modify(&id, |a| {
            a.check = if ok {
                crate::i18n::t("probe_reply_received")
            } else {
                crate::i18n::t("no_probe_reply")
            }
        });
        if !ok
            && c.online(&id)
                .is_some_and(|v| v.conn.stable_id() == l.conn.stable_id())
        {
            c.drop_peer(&id);
            c.wake(&id);
        }
    } else if c.connected(&id) {
        c.routing.modify(&id, |a| {
            a.check = crate::i18n::t("waiting_for_tls_response")
        });
        c.wake(&id);
    } else {
        c.routing.expedite(&id);
        c.routing
            .modify(&id, |a| a.check = crate::i18n::t("checking_connection_2"));
        c.dial.notify_one();
    }
    c.routing.checks.lock().unwrap().remove(&id);
    c.changed();
}

fn candidates(
    h: Routes,
    local: bool,
    skip_udp: bool,
    failures: u8,
) -> (Vec<SocketAddr>, Vec<SocketAddr>) {
    let allowed = |a: &SocketAddr| !local || private(a);
    let udp = if skip_udp {
        Vec::new()
    } else {
        h.udp.into_iter().filter(allowed).collect()
    };
    let mut tcp: Vec<_> = h.tcp.into_iter().filter(allowed).collect();
    if !tcp.is_empty() {
        let offset = (failures as usize * 4) % tcp.len();
        tcp.rotate_left(offset);
        tcp.truncate(4);
    }
    (udp, tcp)
}
enum Selected<S> {
    Quic(Connection),
    Tcp(S),
    PendingContact,
}
pub(super) async fn scheduler(c: Shared, e: Endpoint) {
    let permits = Arc::new(Semaphore::new(8));
    loop {
        for (id, started) in c.routing.checks.lock().unwrap().iter_mut() {
            if !*started {
                *started = true;
                tokio::spawn(inspect(c.clone(), e.clone(), id.clone()));
            }
        }
        let mut due: Vec<_> = {
            let db = c.db();
            let me = display(db.id());
            db.contacts
                .iter()
                .filter(|(id, x)| **id != me && (x.status.consent() || x.sync.outstanding))
                .map(|(id, x)| {
                    (
                        c.routing.due(id),
                        id.clone(),
                        x.sync.route.clone().filter(Routes::fresh),
                    )
                })
                .collect()
        };
        due.sort_by_key(|r| r.0);
        let mut delay = Duration::from_secs(300);
        for (when, id, hints) in due {
            if c.online(&id).is_some() || c.connecting.lock().unwrap().contains_key(&id) {
                continue;
            }
            if when > Instant::now() {
                delay = delay.min(when.saturating_duration_since(Instant::now()));
                break;
            }
            let Ok(slot) = permits.clone().try_acquire_owned() else {
                delay = Duration::from_secs(1);
                break;
            };
            let Ok(pk) = parse(&id) else { continue };
            let attempt_id = uid();
            let mut generation = c.generation.subscribe();
            c.connecting
                .lock()
                .unwrap()
                .insert(id.clone(), attempt_id.clone());
            let upgrade = c.tcp.lock().unwrap().contains_key(&id);
            let mut failures = 0;
            c.routing.modify(&id, |a| {
                failures = a.fails;
                a.phase = if upgrade {
                    ""
                } else {
                    crate::i18n::t("connecting")
                };
                a.due = None;
            });
            let skip_cache = !c.mode.lan_only && failures % 3 == 2;
            let mut target = c
                .routes
                .lock()
                .unwrap()
                .get(&id)
                .cloned()
                .unwrap_or_else(|| EndpointAddr::new(pk));
            let mut alt = vec![];
            if let Some(h) = hints {
                // Refresh stale UDP hints without losing independent TCP candidates.
                let (udp, tcp) = candidates(h, c.mode.lan_only, skip_cache, failures);
                for ip in udp {
                    target = target.with_ip_addr(ip)
                }
                if !upgrade {
                    alt = tcp
                }
            }
            let c = c.clone();
            let e = e.clone();
            tokio::spawn(async move {
                c.changed();
                let direct = c.mode.direct_only || c.mode.lan_only;
                c.trace(
                    &id,
                    if skip_cache {
                        "DIAL_FRESH_LOOKUP"
                    } else if upgrade {
                        "DIAL_QUIC_UPGRADE"
                    } else {
                        "DIAL_START"
                    },
                );
                c.trace(
                    &id,
                    if upgrade {
                        "TCP_ALREADY_CONNECTED"
                    } else if alt.is_empty() {
                        "TCP_NO_CANDIDATE"
                    } else {
                        "TCP_CANDIDATE"
                    },
                );
                let quic = async {
                    c.trace(
                        &id,
                        if target.addrs.is_empty() {
                            "RESOLVE_ID_START"
                        } else {
                            "RESOLVE_WITH_HINTS"
                        },
                    );
                    let options = ConnectOptions::new()
                        .with_additional_alpns(vec![ALPN.to_vec(), LEGACY.to_vec()]);
                    let pending = match e.connect_with_opts(target, MESH, options).await {
                        Ok(pending) => pending,
                        Err(error) => {
                            c.trace(
                                &id,
                                if matches!(
                                    &error,
                                    iroh::endpoint::ConnectWithOptsError::NoAddress { .. }
                                ) {
                                    "RESOLVE_NO_ADDRESS"
                                } else {
                                    "QUIC_SETUP_FAILED"
                                },
                            );
                            return Err(error.into());
                        }
                    };
                    c.trace(&id, "QUIC_START");
                    let link = pending.await?;
                    ensure!(link.remote_id() == pk, crate::i18n::t("key_mismatch"));
                    Ok::<_, anyhow::Error>(link)
                };
                let has_tcp = !alt.is_empty();
                let tcp = async {
                    if alt.is_empty() {
                        return std::future::pending().await;
                    }
                    sleep(Duration::from_millis(900)).await;
                    c.trace(&id, "TCP_TLS_START");
                    let mut jobs = futures_util::stream::FuturesUnordered::new();
                    for addr in alt {
                        jobs.push(tcp::connect(&c, pk, addr));
                    }
                    while let Some(x) = jobs.next().await {
                        if let Ok(s) = x {
                            c.trace(&id, "TCP_TLS_AUTH_OK");
                            return Ok(s);
                        }
                    }
                    c.trace(&id, "TCP_TLS_FAILED");
                    Err(anyhow!(crate::i18n::t("tcp_unavailable")))
                };
                // Keep TCP available when QUIC authenticates but PeerTalk
                // negotiation fails. A pending contact is a valid response.
                let attempt = async {
                    tokio::pin!(quic, tcp);
                    let first = tokio::select! {
                        result=&mut quic=>Some(result),
                        result=&mut tcp=>match result{
                            Ok(s)=>return Ok(Selected::Tcp(s)),
                            Err(_)=>None,
                        }
                    };
                    let can_fallback = first.is_some() && has_tcp;
                    let result = match first {
                        Some(r) => r,
                        None => quic.await,
                    };
                    let failure = match result {
                        Ok(link) => match negotiate(&c, &link, true).await {
                            Ok(true) => return Ok(Selected::Quic(link)),
                            Ok(false) => return Ok(Selected::PendingContact),
                            Err(e) => e,
                        },
                        Err(err) => {
                            c.trace(&id, "QUIC_CONNECT_FAILED");
                            err
                        }
                    };
                    if can_fallback {
                        tcp.await.map(Selected::Tcp)
                    } else {
                        Err(failure)
                    }
                };
                // Include time for a stalled PeerTalk handshake and TCP fallback.
                let deadline = match (c.mode.lan_only, has_tcp) {
                    (false, _) => 40,
                    (true, true) => 25,
                    (true, false) => 18,
                };
                let result = tokio::select! {
                    r=timeout(Duration::from_secs(deadline),attempt)=>Some(r),
                    _=generation.changed()=>None,
                    _=e.closed()=>None,
                };
                drop(slot);
                let cancelled = result.is_none();
                let ok = match result {
                    Some(Ok(Ok(Selected::Quic(link)))) => {
                        session(c.clone(), link, true).await.is_ok()
                    }
                    Some(Ok(Ok(Selected::PendingContact))) => true,
                    Some(Ok(Ok(Selected::Tcp(s)))) => {
                        tcp::run(c.clone(), e.clone(), id.clone(), s, true, None)
                            .await
                            .is_ok()
                    }
                    Some(Err(_)) => {
                        c.trace(&id, "DIAL_TIMEOUT");
                        false
                    }
                    Some(Ok(Err(_))) => {
                        c.trace(&id, "DIAL_FAILED");
                        false
                    }
                    None => {
                        c.trace(&id, "DIAL_CANCELLED_NETWORK_CHANGE");
                        false
                    }
                };
                if !ok && !cancelled && c.tcp.lock().unwrap().contains_key(&id) {
                    c.routing.modify(&id, |a| {
                        a.phase = "";
                        a.due = Some(Instant::now() + Duration::from_secs(90));
                    });
                } else if !ok && !cancelled && !c.connected(&id) {
                    c.log("DIAL_OR_ACK_FAILED");
                    c.routing.failed(
                        &id,
                        if direct {
                            crate::i18n::t("direct_path_not_found")
                        } else {
                            crate::i18n::t("peer_unavailable")
                        },
                    );
                }
                c.connecting
                    .lock()
                    .unwrap()
                    .retain(|key, v| key != &id || *v != attempt_id);
                c.dial.notify_one();
                c.changed();
            });
        }
        tokio::select! {_=sleep(delay)=>(),_=c.dial.notified()=>(),_=c.retry.notified()=>{e.network_change().await;},_=e.closed()=>break}
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fresh_lookup_keeps_tcp_candidates() -> Result<()> {
        let hints = Routes {
            udp: vec!["192.168.1.1:3333".parse()?],
            tcp: (10010..10018)
                .map(|port| SocketAddr::from(([192, 168, 1, 1], port)))
                .collect(),
            until: i64::MAX,
        };
        let (udp, first) = candidates(hints.clone(), false, true, 2);
        let (_, second) = candidates(hints, false, false, 3);
        ensure!(
            udp.is_empty()
                && first.len() == 4
                && second.len() == 4
                && !first.iter().any(|v| second.contains(v))
        );
        Ok(())
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    async fn legacy_quic_keeps_authenticated_tcp() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("pt-fallback-{}", uid()));
        let new = |tag: &str| -> Result<Shared> {
            let mut db = Db::load(&dir.join(tag))?;
            db.profile.lan_only = true;
            db.profile.lan = false;
            Ok(Core::new(db, |_| {}))
        };
        let a = new("a")?;
        let b = new("b")?;
        let aid = display(a.db().id());
        let bid = display(b.db().id());
        let secret = b.db().keys.secret.clone();
        let ep = Endpoint::builder(presets::Minimal)
            .secret_key(secret)
            .alpns(vec![LEGACY.to_vec()])
            .bind()
            .await?;
        let port = tcp::listen(&b, &ep)
            .await?
            .into_iter()
            .find(|p| p.0)
            .context("IPv4")?
            .1;
        let udp = ep
            .bound_sockets()
            .into_iter()
            .find(SocketAddr::is_ipv4)
            .context("UDP")?
            .port();
        let server = ep.clone();
        tokio::spawn(async move {
            if let Some(session) = server.accept().await
                && let Ok(conn) = session.await
            {
                conn.closed().await;
            }
        });
        b.db().add(&aid)?;
        b.db().change(&aid, Status::Friend)?;
        {
            let mut db = a.db();
            db.add(&bid)?;
            db.change(&bid, Status::Friend)?;
            db.contacts.get_mut(&bid).unwrap().sync.route = Some(Routes {
                udp: vec![SocketAddr::from(([127, 0, 0, 1], udp))],
                tcp: vec![SocketAddr::from(([127, 0, 0, 1], port))],
                until: chrono::Utc::now().timestamp() + 60,
            });
        }
        let client = start(a.clone()).await?;
        timeout(Duration::from_secs(12), async {
            while !a.connected(&bid) || !b.connected(&aid) {
                sleep(Duration::from_millis(50)).await;
            }
        })
        .await?;
        let log = a.timeline(&bid);
        ensure!(log.contains("QUIC_PROTOCOL_MISMATCH") && log.contains("TCP_TLS_READY"));
        ensure!(!log.contains(&bid) && !log.contains("127.0.0.1"));
        ensure!(!a.voice_path(&bid) && !b.voice_path(&aid));
        ensure!(
            crate::mobile::call(&a, "check-call", &bid, "")
                .unwrap_err()
                .to_string()
                == crate::sound::text_only()
        );
        ensure!(crate::mobile::call(&a, "call", &bid, "").is_err() && a.sound.info().is_none());
        client.close().await;
        ep.close().await;
        Ok(())
    }
    #[test]
    fn retry_after_network_change_clears_backoff() {
        let r = Routing::default();
        r.failed("a", "offline");
        assert!(r.due("a") > Instant::now());
        r.reset();
        assert!(r.due("a") <= Instant::now());
        assert_eq!(r.attempts.lock().unwrap()["a"].fails, 0);
    }
    #[test]
    fn direct_publication_filter() {
        for ip in [
            "100.64.1.2:2345",
            "192.168.7.8:3344",
            "[fd00::1]:3355",
            "[2001:db8::1]:5000",
            "198.18.1.2:2345",
        ] {
            assert!(!publishable(&ip.parse().unwrap()));
        }
        assert!(publishable(&"8.8.8.8:45678".parse().unwrap()));
    }
    #[test]
    fn retry_is_bounded() {
        assert!(backoff(1, 0) < backoff(4, 0));
        assert!(backoff(250, 255) < Duration::from_secs(135));
        assert_ne!(backoff(2, 4), backoff(2, 180));
    }
}
