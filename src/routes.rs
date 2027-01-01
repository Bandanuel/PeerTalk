use super::*;
use futures_util::StreamExt;
#[path = "discovery.rs"]
mod discovery;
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
    checked: Option<(Instant, EndpointAddr)>,
    updates: Option<tokio::sync::watch::Sender<Option<EndpointAddr>>>,
    tcp_updates: Option<tokio::sync::watch::Sender<Vec<SocketAddr>>>,
    // One receiver per outstanding initial public lookup in this dial.
    initial_lookups: Option<tokio::sync::watch::Sender<()>>,
    hinted: bool,
    urgent: bool,
    retry_on_failure: bool,
    attempt: u32,
}
#[derive(Default)]
pub struct Routing {
    #[cfg(test)]
    lab: Mutex<Option<contact_lab::Clock>>,
    attempts: Mutex<HashMap<String, Attempt>>,
    addresses: Mutex<Option<Routes>>,
    last_shared: Mutex<Option<(Routes, u8)>>,
    started: Mutex<Option<Instant>>,
    local: Mutex<HashMap<iroh::EndpointId, EndpointAddr>>,
    services: Mutex<Vec<discovery::Service>>,
    home: Mutex<Vec<iroh::RelayUrl>>,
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
    pub(super) fn set_home(&self, home: Vec<iroh::RelayUrl>) -> bool {
        let mut old = self.home.lock().unwrap();
        if *old == home {
            return false;
        }
        *old = home;
        true
    }
    pub(super) fn invalidate(&self) {
        for a in self.attempts.lock().unwrap().values_mut() {
            a.checked = None;
            a.updates = None;
            a.tcp_updates = None;
            a.initial_lookups = None;
        }
    }
    fn has_dht(&self) -> bool {
        self.services
            .lock()
            .unwrap()
            .iter()
            .any(|s| s.source == discovery::Source::Dht)
    }
    pub fn pause(&self) {
        self.local.lock().unwrap().clear();
        self.services.lock().unwrap().clear();
        self.set_home(vec![]);
        self.addresses.lock().unwrap().take();
        self.started.lock().unwrap().take();
        self.last_shared.lock().unwrap().take();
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
            if a.urgent && a.updates.is_some() {
                a.retry_on_failure = true;
            }
        }
    }
    pub(super) fn success(&self, id: &str) {
        self.modify(id, |a| {
            a.updates = None;
            a.tcp_updates = None;
            a.initial_lookups = None;
            a.retry_on_failure = false;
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
        self.modify(id, |a| a.phase = crate::i18n::t("request_sent_wait"));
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
pub(super) async fn observe_paths(c: &Core, id: &str, conn: &Connection) {
    let mut changes = conn.paths_stream();
    let mut prior = is_direct(conn);
    while changes.next().await.is_some() {
        let Some(direct) = conn
            .paths()
            .iter()
            .find(|p| p.is_selected())
            .map(|p| p.is_ip())
        else {
            continue;
        };
        if direct != prior {
            c.trace(
                id,
                if direct {
                    "PATH_DIRECT_ESTABLISHED"
                } else {
                    "PATH_LEFT_DIRECT"
                },
            );
            c.remember(id, conn);
            c.changed();
            prior = direct;
        }
    }
    // The connection, not its diagnostics stream, controls session lifetime.
    std::future::pending::<()>().await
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
    pub(super) fn path_available(&self) {
        self.available.send_replace(());
        self.routing.reset();
        self.dial.notify_one();
    }

    // A new signed invite, mDNS hit or manual check may race a pending QUIC
    // handshake. Feed paths to that same connection via Iroh's lookup stream.
    // Never abort an authenticated channel just to try a newer hint.
    fn route_update(&self, id: &str, addr: EndpointAddr) {
        self.update_paths(id, addr, vec![]);
    }
    fn update_paths(&self, id: &str, addr: EndpointAddr, tcp: Vec<SocketAddr>) {
        if (addr.addrs.is_empty() && tcp.is_empty()) || self.connected(id) {
            return;
        }
        let mut delivered = false;
        self.routing.modify(id, |a| {
            a.due = None;
            a.fails = 0;
            a.retry_on_failure = true;
            if !addr.addrs.is_empty()
                && let Some(tx) = &a.updates
            {
                delivered = tx.receiver_count() > 0;
                tx.send_replace(Some(addr));
            }
            if !tcp.is_empty()
                && let Some(tx) = &a.tcp_updates
            {
                delivered |= tx.receiver_count() > 0;
                tx.send_replace(tcp);
            }
        });
        if delivered {
            self.trace(id, "ROUTE_UPDATE_QUEUED");
        }
        self.dial.notify_one();
    }
    /// Store fixed event names only. No transport errors, route strings, ports or payloads.
    pub(super) fn trace(&self, id: &str, event: &'static str) {
        self.trace_code(id, event);
    }
    fn trace_code(&self, id: &str, event: &str) {
        if !event
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        {
            return;
        }
        #[cfg(test)]
        if let Some(lab) = self.routing.lab.lock().unwrap().as_mut() {
            lab.record(event);
        }
        let mut events = self.routing.events.lock().unwrap();
        if events.len() >= 128 {
            events.pop_front();
        }
        events.push_back((
            id.to_owned(),
            format!("{} {event}", chrono::Utc::now().format("%FT%T%.3fZ")),
        ));
    }
    pub fn timeline(&self, id: &str) -> String {
        let peer = id;
        let events = self.routing.events.lock().unwrap();
        let mut lines = events
            .iter()
            .rev()
            .filter(|(key, _)| peer.is_empty() || key.is_empty() || key == peer)
            .take(64)
            .map(|(_, line)| line.clone())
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
    pub fn request_status(&self, id: &str, status: Status) -> &'static str {
        match status {
            Status::Delivered => crate::i18n::t("request_received"),
            Status::Accepting => crate::i18n::t("request_confirm"),
            Status::Incoming => crate::i18n::t("incoming_request"),
            Status::Rejected => crate::i18n::t("request_declined"),
            Status::Cancelled => crate::i18n::t("request_cancelled"),
            Status::Declined => crate::i18n::t("you_declined_the_request"),
            Status::Pending => {
                if !*self.routing.ready.lock().unwrap() {
                    return crate::i18n::t("request_inactive");
                }
                let map = self.routing.attempts.lock().unwrap();
                match map.get(id) {
                    Some(a) if !a.phase.is_empty() => a.phase,
                    Some(a) if !a.error.is_empty() => a.error,
                    _ => crate::i18n::t("request_search"),
                }
            }
            _ => self.peer_status(id),
        }
    }
    fn resolve_input(&self, s: &str) -> Result<String> {
        let Some(code) = invite::as_code(s) else {
            return Ok(s.to_owned());
        };
        let me = self.db().id();
        if code == invite::nearby_code(me) {
            return Ok(display(me));
        }
        ensure!(self.mode.lan, crate::i18n::t("nearby_off"));
        let local = self.routing.local.lock().unwrap();
        let key = unique_nearby(
            local
                .keys()
                .copied()
                .filter(|pk| invite::nearby_code(*pk) == code),
        )?;
        Ok(display(key))
    }
    pub fn preview_request(&self, s: &str) -> Result<String> {
        let target = self.resolve_input(s)?;
        let summary = self.db().preview_target(&target)?;
        if invite::as_code(s).is_some() && summary != target {
            Ok(format!("{summary} · {target}"))
        } else {
            Ok(summary)
        }
    }
    pub fn request(&self, s: &str, preview: &str) -> Result<String> {
        let target = self.resolve_input(s)?;
        if invite::as_code(s).is_some() {
            ensure!(
                preview.ends_with(&target),
                crate::i18n::t("request_nearby_new")
            )
        }
        let (id, update) = self.db().add_with_update(&target)?;
        let update = update.map(|(pk, h, via)| {
            let mut addr = EndpointAddr::new(pk);
            let (udp, tcp) = candidates(h, self.mode.lan_only, false, 0);
            for ip in udp {
                addr = addr.with_ip_addr(ip);
            }
            if !self.mode.lan_only
                && !self.mode.direct_only
                && self.mode.relay.is_empty()
                && let Some(url) = invite::relay(via)
            {
                addr = addr.with_relay_url(url);
            }
            (addr, tcp)
        });
        self.trace(&id, "CONTACT_SAVED");
        if let Some((addr, tcp)) = update.filter(|(v, t)| !v.addrs.is_empty() || !t.is_empty()) {
            self.update_paths(&id, addr, tcp);
        } else if self.waiting.lock().unwrap().contains_key(&id)
            && self.db().status(&id) == Some(Status::Accepting)
        {
            self.wake(&id);
        } else {
            self.retry_contact(&id)
        }
        self.changed();
        Ok(id)
    }
    pub fn retry_contact(&self, id: &str) {
        let held = self.waiting.lock().unwrap().get(id).cloned();
        if let Some(signal) = held {
            if self.db().status(id) == Some(Status::Delivered) {
                signal.notify_one()
            }
            return;
        }
        if let Some(stop) = self.connecting.lock().unwrap().get(id) {
            stop.notify_one()
        }
        self.routing.expedite(id);
        self.dial.notify_one();
    }
    fn invitation_data(&self) -> Option<(Routes, u8)> {
        let addresses = self.routing.addresses.lock().unwrap();
        let mut hints = addresses.clone()?;
        if self.mode.lan_only {
            hints.udp.retain(private);
            hints.tcp.retain(private);
        }
        let via = if self.mode.direct_only || self.mode.lan_only || !self.mode.relay.is_empty() {
            0
        } else {
            self.routing
                .home
                .lock()
                .unwrap()
                .iter()
                .map(invite::relay_code)
                .find(|i| *i != 0)
                .unwrap_or_default()
        };
        (via != 0 || !hints.udp.is_empty() || !hints.tcp.is_empty()).then_some((hints, via))
    }
    pub fn invite_status(&self) -> (&'static str, bool) {
        let Some(data) = self.invitation_data() else {
            return (
                if self.routing.started.lock().unwrap().is_some() {
                    crate::i18n::t("invite_no_address")
                } else {
                    crate::i18n::t("network_still_starting")
                },
                false,
            );
        };
        let status = if self
            .routing
            .last_shared
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|last| *last != data)
        {
            crate::i18n::t("invite_changed")
        } else if self.mode.lan_only {
            crate::i18n::t("invite_lan")
        } else if data.1 != 0 {
            crate::i18n::t("invite_relay")
        } else if data.0.udp.iter().chain(&data.0.tcp).any(publishable) {
            crate::i18n::t("invite_external")
        } else if !self.mode.direct_only
            && self
                .routing
                .started
                .lock()
                .unwrap()
                .is_some_and(|t| t.elapsed() < Duration::from_secs(15))
        {
            crate::i18n::t("invite_discovering")
        } else {
            crate::i18n::t("invite_private")
        };
        (status, true)
    }
    #[cfg(any(test, feature = "ui-audit", target_os = "android"))]
    pub fn route_link(&self) -> Result<String> {
        self.share_invitation(|value| Ok(value.to_owned()))
    }
    pub fn share_invitation<T>(&self, deliver: impl FnOnce(&str) -> Result<T>) -> Result<T> {
        let (mut hints, via) = self
            .invitation_data()
            .context(crate::i18n::t("invite_no_address"))?;
        hints.until = chrono::Utc::now().timestamp() + 3600;
        let signed = invite::route_link(&self.db().keys.secret, &hints, via)?;
        let result = deliver(&signed)?;
        hints.until = 0;
        *self.routing.last_shared.lock().unwrap() = Some((hints, via));
        Ok(result)
    }
    #[allow(dead_code)] // older CLI interop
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
        self.routing.modify(id, |a| {
            a.lookup = "";
            a.checked = None;
            a.check = crate::i18n::t("checking_routes")
        });
        self.dial.notify_one();
        Ok(())
    }
    fn diagnostic_steps(&self, id: &str, status: Status, timeline: &str) -> String {
        use crate::i18n::t;
        let publication = if self.mode.lan_only {
            t("disabled")
        } else if self
            .routing
            .services
            .lock()
            .unwrap()
            .iter()
            .any(discovery::Service::has_submission)
        {
            t("route_submitted")
        } else {
            t("route_no_submission")
        };
        let latest = timeline
            .lines()
            .rev()
            .filter_map(|l| l.split_once(' ').map(|v| v.1))
            .take_while(|code| !code.starts_with("ATTEMPT_"))
            .collect::<Vec<_>>();
        let transport = self.route(id);
        let lookup = if latest.contains(&"RESOLVE_NO_ADDRESS") {
            t("lookup_unconfirmed")
        } else if latest.iter().any(|code| {
            matches!(
                *code,
                "RESOLVE_WITH_HINTS" | "QUIC_START" | "TCP_CANDIDATE" | "CHECK_ROUTE_FOUND"
            )
        }) {
            t("route_candidate")
        } else {
            t("unconfirmed")
        };
        let relay = if self.mode.direct_only || self.mode.lan_only {
            t("disabled")
        } else if self.routing.home.lock().unwrap().is_empty() {
            t("unconfirmed")
        } else if latest
            .iter()
            .any(|code| !code.starts_with("SELF_") && code.ends_with("_RELAY_MATCH"))
        {
            t("route_home_match")
        } else {
            t("route_local_relay")
        };
        let confirmation = match status {
            Status::Friend => t("request_accepted"),
            Status::Pending => t("route_unacknowledged"),
            _ => self.request_status(id, status),
        };
        tf!(
            "diagnostic_steps",
            publication,
            lookup,
            relay,
            transport,
            confirmation
        )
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
        } else if self.routing.has_dht() {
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
        let timeline = self.timeline(id);
        if let Some(x) = db.contacts.get(id) {
            s.push_str(&self.diagnostic_steps(id, x.status, &timeline));
            let seen = chrono::DateTime::from_timestamp(x.sync.last_seen, 0)
                .filter(|d| d.timestamp() > 0)
                .map(|v| v.format("%FT%TZ").to_string())
                .unwrap_or_else(|| crate::i18n::t("never").into());
            let status = self.request_status(id, x.status);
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
        drop(db);
        if let Some(link) = self.online(id)
            && let Some(path) = link.conn.paths().iter().find(|p| p.is_selected())
        {
            s.push_str(&format!("\nQUIC_RTT_MS {}", path.rtt().as_millis()));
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
            timeline
        ));
        s
    }
    pub(super) fn remember(&self, id: &str, conn: &Connection) {
        let mut ips = Vec::new();
        let mut via = None;
        for path in conn.paths().iter() {
            if path.is_selected()
                && let TransportAddr::Relay(url) = path.remote_addr()
                && !self.mode.lan_only
                && !self.mode.direct_only
                && self.mode.relay.is_empty()
            {
                let code = invite::relay_code(url);
                if code != 0 {
                    via = Some(code)
                }
            }
            if let TransportAddr::Ip(a) = path.remote_addr()
                && Routes::allowed(a)
            {
                ips.push(*a);
            }
        }
        self.trace(
            id,
            if is_direct(conn) {
                "QUIC_DIRECT_SELECTED"
            } else if conn
                .paths()
                .iter()
                .any(|p| p.is_selected() && matches!(p.remote_addr(), TransportAddr::Relay(_)))
            {
                "QUIC_RELAY_SELECTED"
            } else {
                "QUIC_PATH_PENDING"
            },
        );
        if ips.is_empty() && via.is_none() {
            return;
        }
        let mut db = self.db();
        if let Some(mut x) = db
            .contacts
            .get(id)
            .cloned()
            .filter(|x| !matches!(x.status, Status::Blocked | Status::Removed))
        {
            if let Some(code) = via {
                let now = chrono::Utc::now().timestamp();
                if !x
                    .sync
                    .relay_hint
                    .is_some_and(|(v, t)| v == code && t > now + 1800)
                {
                    x.sync.relay_hint = Some((code, now + 3600));
                    let _ = db.set(id, x.clone());
                }
            }
            if ips.is_empty() {
                return;
            }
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
fn unique_nearby(mut matches: impl Iterator<Item = iroh::EndpointId>) -> Result<iroh::EndpointId> {
    let key = matches.next().context(crate::i18n::t("nearby_missing"))?;
    ensure!(matches.next().is_none(), crate::i18n::t("nearby_ambiguous"));
    Ok(key)
}

async fn watch_local(c: &Shared, e: &Endpoint) -> Result<()> {
    use iroh_mdns_address_lookup::{DiscoveryEvent, MdnsAddressLookup};
    let service = MdnsAddressLookup::builder().build(e.id())?;
    let mut events = service.subscribe().await;
    e.address_lookup()?.add(service);
    let c = c.clone();
    let e = e.clone();
    tokio::spawn(async move {
        loop {
            let event = tokio::select! {v=events.next()=>v,_=e.closed()=>break};
            match event {
                Some(DiscoveryEvent::Discovered { endpoint_info, .. }) => {
                    let info = endpoint_info.into_endpoint_addr();
                    let key = info.id;
                    if key == e.id() {
                        continue;
                    }
                    let mut addr = EndpointAddr::new(key);
                    for ip in info
                        .ip_addrs()
                        .filter(|ip| private(ip) && Routes::allowed(ip))
                        .take(8)
                    {
                        addr = addr.with_ip_addr(*ip);
                    }
                    if addr.addrs.is_empty() {
                        continue;
                    }
                    {
                        let mut local = c.routing.local.lock().unwrap();
                        if local.get(&key) == Some(&addr)
                            || (local.len() >= 256 && !local.contains_key(&key))
                        {
                            continue;
                        }
                        local.insert(key, addr.clone());
                    }
                    let id = display(key);
                    if c.db().status(&id).is_some_and(Status::consent)
                        && !c.waiting.lock().unwrap().contains_key(&id)
                        && !c.connected(&id)
                    {
                        c.trace(&id, "MDNS_MATCH");
                        c.route_update(&id, addr);
                    }
                    c.changed();
                }
                Some(DiscoveryEvent::Expired { endpoint_id }) => {
                    if c.routing
                        .local
                        .lock()
                        .unwrap()
                        .remove(&endpoint_id)
                        .is_some()
                    {
                        c.changed()
                    }
                }
                None => break,
                Some(_) => (),
            }
        }
    });
    Ok(())
}
pub(super) async fn watch(c: &Shared, e: &Endpoint, forced: bool) -> Result<()> {
    *c.routing.started.lock().unwrap() = Some(Instant::now());
    discovery::install(c, e)?;
    *c.routing.ready.lock().unwrap() = true;
    *c.routing.bootstrap.lock().unwrap() = crate::i18n::t("no_data");
    *c.routing.probe.lock().unwrap() = crate::i18n::t("no_data");
    if c.mode.lan && !forced && watch_local(c, e).await.is_err() {
        c.trace("", "MDNS_UNAVAILABLE")
    } else if c.mode.lan && !forced {
        c.trace("", "MDNS_LISTENING")
    }
    let ports = if forced {
        vec![]
    } else {
        c.trace("", "TCP_LISTENER_START");
        let ports = tcp::listen(c, e).await.unwrap_or_default();
        c.trace(
            "",
            if ports.is_empty() {
                "TCP_LISTENER_UNAVAILABLE"
            } else {
                "TCP_LISTENER_READY"
            },
        );
        ports
    };
    if c.mode.dht && !c.mode.lan_only {
        discovery::start_dht(c, e)?;
    }
    let e = e.clone();
    let c = c.clone();
    tokio::spawn(async move {
        let mut addr = e.watch_addr();
        let mut report = e.net_report();
        let mut previous = SystemTime::now();
        let mut prev = addr.get();
        let mut last_probe = None;
        let mut local_ports: Option<(Vec<SocketAddr>, Vec<SocketAddr>, Instant)> = None;
        loop {
            let now = addr.get();
            let mut udp: Vec<_> = now
                .ip_addrs()
                .copied()
                .filter(Routes::allowed)
                .take(8)
                .collect();
            if let Some(r) = report.get() {
                let observation = (
                    r.udp_v4,
                    r.udp_v6,
                    r.mapping_varies_by_dest_ipv4,
                    r.mapping_varies_by_dest_ipv6,
                    r.preferred_relay.is_some(),
                );
                if last_probe != Some(observation) {
                    last_probe = Some(observation);
                    c.trace(
                        "",
                        match (r.udp_v4, r.udp_v6) {
                            (true, true) => "NODE_UDP_V4_V6",
                            (true, false) => "NODE_UDP_V4",
                            (false, true) => "NODE_UDP_V6",
                            _ => "NODE_UDP_UNCONFIRMED",
                        },
                    );
                    if !c.mode.direct_only && !c.mode.lan_only {
                        c.trace(
                            "",
                            if r.preferred_relay.is_some() {
                                "RELAY_PROBE_SELECTED"
                            } else {
                                "RELAY_PROBE_NO_PREFERENCE"
                            },
                        );
                    }
                    if r.mapping_varies_by_dest_ipv4 == Some(true) {
                        c.trace("", "NODE_NAT_V4_VARIES")
                    }
                    if r.mapping_varies_by_dest_ipv6 == Some(true) {
                        c.trace("", "NODE_NAT_V6_VARIES")
                    }
                }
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
            // The global address reported by QUIC may belong to a NAT. Do
            // not advertise a local TCP port on an unassigned external IP.
            let tcp = if let Some((known, cached, when)) = &local_ports
                && known == &udp
                && when.elapsed() < Duration::from_secs(60)
            {
                cached.clone()
            } else {
                let result = tcp_hints(udp.iter().copied().filter(local_candidate), &ports);
                local_ports = Some((udp.clone(), result.clone(), Instant::now()));
                result
            };
            if prev != now || c.routing.addresses.lock().unwrap().is_none() {
                c.trace(
                    "",
                    if now.relay_urls().next().is_some() {
                        "PUBLISH_RELAY_CANDIDATE"
                    } else if udp.is_empty() {
                        "PUBLISH_NO_ADDRESS"
                    } else {
                        "LOCAL_IP_CANDIDATE"
                    },
                );
            }
            let hints = Routes { udp, tcp, until: 0 };
            let old = c.routing.addresses.lock().unwrap().replace(hints.clone());
            if old.as_ref() != Some(&hints) {
                c.trace(
                    "",
                    if hints.udp.iter().any(publishable) {
                        "EXTERNAL_UDP_CANDIDATE"
                    } else {
                        "ADDRESS_SET_CHANGED"
                    },
                );
                c.changed();
            }
            let resumed = previous
                .elapsed()
                .is_ok_and(|t| t > Duration::from_secs(40));
            if resumed {
                e.network_change().await;
            }
            // Learning an additional NAT mapping during startup is routine.
            // Don't cancel the connection this new address can help finish.
            if resumed
                || prev
                    .ip_addrs()
                    .any(|old| !now.ip_addrs().any(|new| new == old))
            {
                c.trace("", "NETWORK_PATH_REMOVED");
                c.routing.local.lock().unwrap().clear();
                c.refresh_routes();
            } else if prev.ip_addrs().ne(now.ip_addrs()) {
                c.trace("", "NETWORK_PATH_ADDED");
                c.path_available();
            }
            prev = now;
            previous = SystemTime::now();
            tokio::select! {v=addr.updated()=>if v.is_err(){break},v=report.updated()=>if v.is_err(){break},_=e.closed()=>break,_=sleep(Duration::from_secs(15))=>()}
        }
    });
    Ok(())
}

async fn inspect(c: Shared, e: Endpoint, id: String) {
    let Ok(pk) = parse(&id) else { return };
    let mut generation = c.generation.subscribe();
    c.trace(&id, "CHECK_BEGIN");
    let bootstrap = async {
        if !c.routing.has_dht() {
            return;
        }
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
        let count = dns.into_iter().filter(|v| *v).count();
        c.trace(
            &id,
            match count {
                0 => "BOOTSTRAP_DNS_NONE",
                4 => "BOOTSTRAP_DNS_OK",
                _ => "BOOTSTRAP_DNS_PARTIAL",
            },
        );
        *c.routing.bootstrap_dns.lock().unwrap() = Some(count);
    };
    let lookup = async {
        tokio::join!(bootstrap, discovery::probe(&c, &e, &id, pk));
    };
    let link_check = async {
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
    };
    tokio::select! {
        _=async{tokio::join!(lookup,link_check);}=>c.trace(&id,"CHECK_COMPLETE"),
        _=generation.changed()=>{
            c.routing.modify(&id,|a|{
                a.checked=None;
                a.lookup="";
                a.check=crate::i18n::t("check_network_changed");
            });
            c.trace(&id,"CHECK_NETWORK_CHANGED");
        },
        _=e.closed()=>c.trace(&id,"CHECK_STOPPED"),
    }
    if !c.connected(&id) {
        c.routing.modify(&id, |a| {
            if a.check == crate::i18n::t("checking_connection_2") {
                a.check = crate::i18n::t("no_response_from_peer");
            }
        });
    }
    c.routing.checks.lock().unwrap().remove(&id);
    c.changed();
}

fn local_candidate(a: &SocketAddr) -> bool {
    // Bind only, no packets. This establishes local assignment, not remote reachability.
    std::net::UdpSocket::bind(SocketAddr::new(a.ip(), 0)).is_ok()
}
fn tcp_hints(udp: impl IntoIterator<Item = SocketAddr>, ports: &[(bool, u16)]) -> Vec<SocketAddr> {
    // Two QUIC ports on the same interface map to one TCP listener.
    // A ticket containing the same socket twice is rejected by the decoder.
    let mut hints = Vec::new();
    for a in udp {
        if let Some((_, port)) = ports.iter().find(|(v, _)| *v == a.is_ipv4()) {
            let addr = SocketAddr::new(a.ip(), *port);
            if !hints.contains(&addr) {
                hints.push(addr);
            }
        }
    }
    hints
}
const TCP_PARALLEL: usize = 4;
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
        let offset = (failures as usize * TCP_PARALLEL) % tcp.len();
        tcp.rotate_left(offset);
    }
    (udp, tcp)
}
enum Selected<S> {
    Quic(Connection, Negotiated),
    Tcp(S, sync::Stage),
}
pub(super) async fn scheduler(c: Shared, e: Endpoint) {
    let permits = Arc::new(Semaphore::new(6));
    let priority = Arc::new(Semaphore::new(2));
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
                        x.status != Status::Friend
                            && (x.sync.outstanding || x.status == Status::Pending),
                        x.sync.relay_hint,
                    )
                })
                .collect()
        };
        let now = Instant::now();
        due.sort_by_key(|r| (r.0 > now || !r.3, r.0));
        let mut delay = due
            .iter()
            .filter(|r| r.3 && r.0 > now)
            .map(|r| r.0.saturating_duration_since(now))
            .min()
            .unwrap_or(Duration::from_secs(300));
        for (when, id, hints, urgent, via) in due {
            if c.online(&id).is_some()
                || c.waiting.lock().unwrap().contains_key(&id)
                || c.connecting.lock().unwrap().contains_key(&id)
            {
                continue;
            }
            if when > Instant::now() {
                delay = delay.min(when.saturating_duration_since(Instant::now()));
                break;
            }
            let Ok(slot) = permits.clone().try_acquire_owned().or_else(|err| {
                if urgent {
                    priority.clone().try_acquire_owned()
                } else {
                    Err(err)
                }
            }) else {
                // The completing task signals dial. Avoid periodic wakeups under load.
                break;
            };
            let Ok(pk) = parse(&id) else { continue };
            let attempt_id = Arc::new(Notify::new());
            let mut generation = c.generation.subscribe();
            c.connecting
                .lock()
                .unwrap()
                .insert(id.clone(), attempt_id.clone());
            let tcp_lost = c.tcp.lock().unwrap().get(&id).map(|t| t.lost.clone());
            let upgrade = tcp_lost.is_some();
            let mut checked = None;
            let mut failures = 0;
            let mut attempt_no = 0;
            c.routing.modify(&id, |a| {
                a.attempt = a.attempt.saturating_add(1);
                attempt_no = a.attempt;
                a.urgent = urgent;
                a.retry_on_failure = false;
                c.trace_code(&id, &format!("ATTEMPT_{}", a.attempt));
                failures = a.fails;
                checked = a
                    .checked
                    .take()
                    .filter(|(at, _)| at.elapsed() < Duration::from_secs(30));
                a.phase = if upgrade {
                    ""
                } else {
                    if urgent {
                        if failures > 0 {
                            crate::i18n::t("request_now")
                        } else {
                            crate::i18n::t("request_search")
                        }
                    } else {
                        crate::i18n::t("connecting")
                    }
                };
                a.due = None;
            });
            let skip_cache = !c.mode.lan_only && failures % 3 == 2;
            let mut target = if skip_cache {
                EndpointAddr::new(pk)
            } else {
                c.routes
                    .lock()
                    .unwrap()
                    .get(&id)
                    .cloned()
                    .unwrap_or_else(|| EndpointAddr::new(pk))
            };
            if !skip_cache
                && let Some((_, addr)) = checked
                && addr.id == pk
            {
                target.addrs.extend(addr.addrs);
                c.trace(&id, "CHECK_ROUTE_USED");
            }
            if !skip_cache && let Some(local) = c.routing.local.lock().unwrap().get(&pk) {
                for ip in local.ip_addrs() {
                    target = target.with_ip_addr(*ip)
                }
            }
            if !skip_cache
                && !c.mode.direct_only
                && !c.mode.lan_only
                && c.mode.relay.is_empty()
                && let Some((code, until)) = via
                && until > chrono::Utc::now().timestamp()
                && let Some(relay) = invite::relay(code)
            {
                target = target.with_relay_url(relay)
            }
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
            let (tx, mut replacements) = tokio::sync::watch::channel(None);
            let (tcp_tx, mut tcp_rx) = tokio::sync::watch::channel(Vec::new());
            c.routing.modify(&id, |a| {
                a.hinted = !target.addrs.is_empty();
                a.initial_lookups = (urgent && !a.hinted && failures == 0)
                    .then(|| tokio::sync::watch::channel(()).0);
                a.updates = Some(tx);
                a.tcp_updates = (!upgrade).then_some(tcp_tx);
            });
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
                let prefer_udp = target.ip_addrs().next().is_some();
                let no_address = std::sync::atomic::AtomicBool::new(false);
                let quic = async {
                    if skip_cache {
                        // Iroh may reuse a cached path even for a bare EndpointId.
                        // Query providers directly; don't claim eviction inside Iroh.
                        let answer = tokio::select! {
                            answer = discovery::fresh(&c, &id, pk) => answer,
                            Some(()) = async {replacements.changed().await.ok()} => replacements.borrow_and_update().clone(),
                        };
                        let Some(fresh) = answer else {
                            no_address.store(true, std::sync::atomic::Ordering::Relaxed);
                            c.trace(&id, "FRESH_NO_ADDRESS");
                            return Err(anyhow!(crate::i18n::t("lookup_unconfirmed")));
                        };
                        target = fresh;
                    }
                    c.trace(
                        &id,
                        if target.addrs.is_empty() {
                            "RESOLVE_ID_START"
                        } else {
                            "RESOLVE_WITH_HINTS"
                        },
                    );
                    let options = ConnectOptions::new().with_additional_alpns(vec![
                        MESH.to_vec(),
                        ALPN.to_vec(),
                        LEGACY.to_vec(),
                    ]);
                    // A bare-ID lookup may still be awaiting DNS when mDNS or
                    // a signed invitation supplies the address. No handshake
                    // has started in that case and TCP is independent.
                    let setup = tokio::select! {
                        biased;
                        result=e.connect_with_opts(target.clone(), LIVE, options.clone())=>result,
                        Some(())=async {replacements.changed().await.ok()}, if target.addrs.is_empty()=>{
                            if let Some(addr)=replacements.borrow_and_update().clone().filter(|a| a.id==pk) {
                                target=addr;
                                c.trace(&id,"ROUTE_DURING_LOOKUP");
                            }
                            e.connect_with_opts(target.clone(), LIVE, options.clone()).await
                        }
                    };
                    let pending = match setup {
                        Ok(pending) => pending,
                        Err(error) => {
                            c.trace(
                                &id,
                                if matches!(
                                    &error,
                                    iroh::endpoint::ConnectWithOptsError::NoAddress { .. }
                                ) {
                                    no_address.store(true, std::sync::atomic::Ordering::Relaxed);
                                    "RESOLVE_NO_ADDRESS"
                                } else {
                                    "QUIC_SETUP_FAILED"
                                },
                            );
                            return Err(error.into());
                        }
                    };
                    c.trace(&id, "QUIC_START");
                    if urgent {
                        c.routing
                            .modify(&id, |a| a.phase = crate::i18n::t("request_connect"));
                        c.changed()
                    }
                    // Iroh learns new paths from Updates immediately, but the
                    // original QUIC Initial may already be in exponential PTO.
                    // Only re-arm an unauthenticated dial once, after a genuinely
                    // new path and a grace period. Never interrupt TLS or a proposal.
                    let replace = async {
                        let mut rx = replacements;
                        while rx.changed().await.is_ok() {
                            let Some(addr) = rx.borrow_and_update().clone() else {
                                continue;
                            };
                            if addr.id != pk || addr.addrs.is_subset(&target.addrs) {
                                continue;
                            }
                            // A newly discovered relay may itself need seconds
                            // to establish its session. Keep that handshake.
                            if addr.relay_urls().next().is_some()
                                || target.relay_urls().next().is_some()
                            {
                                continue;
                            }
                            sleep(Duration::from_millis(350)).await;
                            return addr;
                        }
                        std::future::pending().await
                    };
                    let mut pending = Box::pin(pending);
                    let outcome = tokio::select! {
                        biased;
                        result=&mut pending=>result,
                        addr=replace=>{
                            drop(pending);
                            c.trace(&id,"QUIC_NEW_PATH");
                            target.addrs.extend(addr.addrs);
                            e.connect_with_opts(target,LIVE,options).await?.await
                        }
                    };
                    let link = outcome.inspect_err(|err| {
                        use iroh::endpoint::ConnectingError;
                        c.trace(
                            &id,
                            match err {
                                ConnectingError::HandshakeFailure { .. } => "QUIC_AUTH_FAILED",
                                ConnectingError::LocallyRejected { .. } => "QUIC_REJECTED",
                                ConnectingError::ConnectionError {
                                    source: iroh::endpoint::ConnectionError::TimedOut,
                                    ..
                                } => "QUIC_TIMEOUT",
                                _ => "QUIC_TRANSPORT_FAILED",
                            },
                        );
                    })?;
                    ensure!(link.remote_id() == pk, crate::i18n::t("key_mismatch"));
                    Ok::<_, anyhow::Error>(link)
                };
                let has_tcp = !alt.is_empty();
                let quic_failed = Notify::new();
                let tcp = async {
                    if has_tcp && prefer_udp {
                        sleep(Duration::from_millis(300)).await;
                    }
                    // Fill vacant slots on every completion and every signed
                    // update. A silent TLS socket must not block other paths.
                    let mut tried = std::collections::HashSet::new();
                    let mut queue = std::collections::VecDeque::from(std::mem::take(&mut alt));
                    let mut jobs = futures_util::stream::FuturesUnordered::new();
                    loop {
                        let idle = jobs.is_empty();
                        while jobs.len() < TCP_PARALLEL && tried.len() < 16 {
                            let Some(addr) = queue.pop_front() else { break };
                            if tried.insert(addr) {
                                jobs.push(tcp::connect(&c, pk, addr));
                            }
                        }
                        if idle && !jobs.is_empty() {
                            if urgent {
                                c.routing
                                    .modify(&id, |a| a.phase = crate::i18n::t("request_connect"));
                                c.changed()
                            }
                            c.trace(&id, "TCP_TLS_START");
                        }
                        tokio::select! {
                            biased;
                            Some(result) = jobs.next(), if !jobs.is_empty() => {
                                if let Ok(s) = result {
                                    c.trace(&id, "TCP_TLS_AUTH_OK");
                                    return Some(s);
                                }
                                if jobs.is_empty() && (queue.is_empty() || tried.len() == 16) {
                                    c.trace(&id, "TCP_TLS_FAILED");
                                }
                            }
                            Ok(()) = tcp_rx.changed() => {
                                for &addr in tcp_rx.borrow_and_update().iter().rev() {
                                    if !tried.contains(&addr) {
                                        queue.retain(|a| *a != addr);
                                        queue.push_front(addr);
                                    }
                                }
                                queue.truncate(16 - tried.len());
                                c.trace(&id,"TCP_ROUTE_UPDATE");
                            }
                            _ = quic_failed.notified(), if jobs.is_empty() => return None,
                        }
                    }
                };
                // Race only transport authentication. Never send two simultaneous
                // proposals. A hold/decline is conclusive, a broken exchange isn't.
                let negotiate_tcp =
                    async |s: tokio_rustls::client::TlsStream<tokio::net::TcpStream>| {
                        let live = s.get_ref().1.alpn_protocol() == Some(tcp::TCP_LIVE);
                        tcp::handshake(&c, &id, s, true, live)
                            .await
                            .map(|(s, stage)| Selected::Tcp(s, stage))
                    };
                let attempt = async {
                    tokio::pin!(quic, tcp);
                    let link = tokio::select! {
                        result=&mut quic=>match result {
                            Ok(link)=>link,
                            Err(err)=>{
                                quic_failed.notify_one();
                                let Some(s) = tcp.await else {return Err(err)};
                                c.trace(&id,"QUIC_FALLBACK_TCP");
                                return negotiate_tcp(s).await;
                            }
                        },
                        result=&mut tcp=>{
                            if let Some(s)=result {
                                match negotiate_tcp(s).await{
                                    Ok(chosen)=>return Ok(chosen),
                                    Err(_)=>c.trace(&id,"TCP_CONTACT_FALLBACK_QUIC"),
                                }
                            }
                            let link=quic.await?;
                            let stage=negotiate(&c,&link,true).await?;
                            return Ok(Selected::Quic(link,stage));
                        }
                    };
                    // Keep polling TCP/TLS, but never send concurrent proposals.
                    let exchange = negotiate(&c, &link, true);
                    tokio::pin!(exchange);
                    let (result, standby) = tokio::select! {
                        r=&mut exchange=>(r,None),
                        s=&mut tcp=>(exchange.await,Some(s)),
                    };
                    match result {
                        Ok(stage) => Ok(Selected::Quic(link.clone(), stage)),
                        Err(err) => {
                            quic_failed.notify_one();
                            let stream = match standby {
                                Some(r) => r,
                                None => tcp.await,
                            }
                            .ok_or(err)?;
                            c.trace(&id, "QUIC_FALLBACK_TCP");
                            negotiate_tcp(stream).await
                        }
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
                    _=generation.changed()=>{c.trace(&id,"DIAL_CANCELLED_NETWORK_CHANGE");None},
                    // This upgrade omitted TCP only while that exact session
                    // was alive. Let the normal scheduler use both paths again.
                    _=async { if let Some(signal) = tcp_lost { signal.notified().await } }, if upgrade => {
                        c.trace(&id,"QUIC_UPGRADE_TCP_LOST");
                        None
                    },
                    _=attempt_id.notified()=>{c.trace(&id,"DIAL_ACTION_CHANGED");None},
                    _=e.closed()=>None,
                };
                let mut slot = Some(slot);
                if !matches!(result, Some(Ok(Ok(Selected::Tcp(..))))) {
                    slot.take();
                    c.dial.notify_one();
                }
                let cancelled = result.is_none();
                let ok = match result {
                    Some(Ok(Ok(Selected::Quic(link, stage)))) => {
                        after_negotiation(c.clone(), link, true, stage)
                            .await
                            .is_ok()
                    }
                    Some(Ok(Ok(Selected::Tcp(s, stage)))) => {
                        let live = s.get_ref().1.alpn_protocol() == Some(tcp::TCP_LIVE);
                        tcp::run(
                            c.clone(),
                            e.clone(),
                            id.clone(),
                            s,
                            Some(stage),
                            slot.take(),
                            live,
                        )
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
                    None => false,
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
                        if urgent
                            && !has_tcp
                            && no_address.load(std::sync::atomic::Ordering::Relaxed)
                        {
                            crate::i18n::t("request_no_route")
                        } else if urgent {
                            if has_tcp {
                                crate::i18n::t("request_failure")
                            } else {
                                crate::i18n::t("request_retrying")
                            }
                        } else if direct {
                            crate::i18n::t("direct_path_not_found")
                        } else {
                            crate::i18n::t("peer_unavailable")
                        },
                    );
                }
                c.routing.modify(&id, |a| {
                    if a.attempt != attempt_no {
                        return;
                    }
                    a.updates = None;
                    a.tcp_updates = None;
                    a.initial_lookups = None;
                    if a.retry_on_failure && !ok && !cancelled {
                        a.due = None;
                    }
                });
                c.connecting
                    .lock()
                    .unwrap()
                    .retain(|key, v| key != &id || !Arc::ptr_eq(v, &attempt_id));
                c.dial.notify_one();
                c.changed();
            });
        }
        tokio::select! {_=sleep(delay)=>(),_=c.dial.notified()=>(),_=c.retry.notified()=>{e.network_change().await;},_=e.closed()=>break}
    }
}
#[cfg(test)]
#[path = "contact_lab.rs"]
mod contact_lab;
#[cfg(test)]
#[path = "tcp_recovery_tests.rs"]
mod tcp_recovery_tests;
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refresh_requires_signature_preserves_operation_and_expires_on_network_change() -> Result<()>
    {
        let dir = std::env::temp_dir().join(format!("pt-refresh-{}", uid()));
        let mut db = Db::load(&dir)?;
        db.profile.direct_only = true;
        db.profile.lan = false;
        let c = Core::new(db, |_| {});
        let key = iroh::SecretKey::from_bytes(&random());
        let id = c.request(&invite::link(key.public()), "")?;
        let op = c.db().contacts[&id].sync.op.clone();
        assert!(!c.invite_status().1 && c.route_link().is_err());
        let mut h = Routes {
            udp: vec!["192.168.1.2:4100".parse()?],
            tcp: vec![],
            until: 0,
        };
        *c.routing.addresses.lock().unwrap() = Some(h.clone());
        let my_ticket = c.route_link()?;
        assert_eq!(invite::decode(&my_ticket)?.0, c.db().id());
        assert_eq!(c.invite_status(), (crate::i18n::t("invite_private"), true));
        h.udp[0].set_port(4200);
        *c.routing.addresses.lock().unwrap() = Some(h.clone());
        assert_eq!(c.invite_status().0, crate::i18n::t("invite_changed"));
        h.until = chrono::Utc::now().timestamp() + 300;
        let valid = invite::route_link(&key, &h, 1)?;
        let mut bad = valid.as_bytes().to_vec();
        let i = bad.len() - 5;
        bad[i] = if bad[i] == b'A' { b'B' } else { b'A' };
        assert!(c.request(std::str::from_utf8(&bad)?, "").is_err());
        assert!(c.db().contacts[&id].sync.route.is_none());
        let (tx, rx) = tokio::sync::watch::channel(None);
        c.routing.modify(&id, |a| a.updates = Some(tx));
        assert_eq!(c.request(&valid, "")?, id);
        assert_eq!(c.db().contacts[&id].sync.op, op);
        assert_eq!(c.db().contacts.len(), 1);
        let updated = rx.borrow().clone().unwrap();
        assert_eq!(updated.ip_addrs().next(), h.udp.first());
        assert!(updated.relay_urls().next().is_none());
        c.refresh_routes();
        assert!(rx.has_changed().is_err());
        drop(c);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }
    #[test]
    fn tcp_hints_require_local_ip() {
        assert!(local_candidate(&"127.0.0.1:12345".parse().unwrap()));
        assert!(!local_candidate(&"192.0.2.222:23456".parse().unwrap()));
    }
    #[test]
    fn ambiguous_matches_are_rejected() {
        let a = iroh::SecretKey::from_bytes(&random::<32>()).public();
        let b = iroh::SecretKey::from_bytes(&random::<32>()).public();
        assert!(unique_nearby([a, b].into_iter()).is_err());
        assert!(unique_nearby(std::iter::empty()).is_err());
        assert_eq!(unique_nearby([a].into_iter()).unwrap(), a);
    }
    #[test]
    fn two_udp_ports_share_one_signed_tcp_hint() -> Result<()> {
        let udp = vec!["192.0.2.1:4001".parse()?, "192.0.2.1:4002".parse()?];
        let tcp = tcp_hints(udp.iter().copied(), &[(true, 4010)]);
        ensure!(tcp.len() == 1);
        let routes = Routes {
            udp,
            tcp,
            until: chrono::Utc::now().timestamp() + 60,
        };
        let secret = iroh::SecretKey::from_bytes(&random());
        let ticket = invite::route_link(&secret, &routes, 0)?;
        ensure!(invite::decode(&ticket)?.1 == Some(routes));
        Ok(())
    }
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
                && first.len() == 8
                && second.len() == 8
                && first[..4] == second[4..]
                && first[4..] == second[..4]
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
