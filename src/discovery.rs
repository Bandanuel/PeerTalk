//! The built-in Pkarr, DNS and Mainline resolvers each yield at most one
//! result. Observe them at the service boundary, before Iroh merges the streams.
//! Never log endpoint IDs, URLs, error strings or socket addresses.
use super::*;
use futures_util::stream::{self, BoxStream};
use iroh::{
    EndpointId,
    address_lookup::{self as lookup, AddressLookupBuilder, DnsAddressLookup, EndpointData, Item},
};
use std::sync::Weak;

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub(super) enum Source {
    Dns,
    Pkarr,
    Custom,
    Dht,
}
impl Source {
    fn name(self) -> &'static str {
        match self {
            Self::Dns => "DNS",
            Self::Pkarr => "PKARR",
            Self::Custom => "CUSTOM",
            Self::Dht => "DHT",
        }
    }
}
#[derive(Clone, Debug)]
pub(super) struct Service {
    core: Weak<Core>,
    pub(super) source: Source,
    resolver: Arc<dyn AddressLookup>,
    publisher: Option<Arc<dyn AddressLookup>>,
    filter: AddrFilter,
    last: Arc<Mutex<Option<Arc<EndpointData>>>>,
}

pub(super) fn defaults(p: &Profile) -> bool {
    !p.lan_only && (p.discovery.is_empty() || p.public_lookup)
}
pub(super) fn dht_filter(p: &Profile) -> AddrFilter {
    if !p.lan_only && p.direct_only && p.publish_direct && p.dht {
        AddrFilter::new(|addrs| {
            std::borrow::Cow::Owned(
                addrs
                    .iter()
                    .filter(|a| matches!(a,TransportAddr::Ip(ip) if publishable(ip)))
                    .cloned()
                    .collect(),
            )
        })
    } else if p.direct_only || p.lan_only || !p.dht {
        AddrFilter::new(|_| std::borrow::Cow::Owned(Default::default()))
    } else {
        AddrFilter::relay_only()
    }
}
fn attach(
    c: &Shared,
    e: &Endpoint,
    source: Source,
    resolver: Arc<dyn AddressLookup>,
    publisher: Option<Arc<dyn AddressLookup>>,
    filter: AddrFilter,
) -> Result<()> {
    let svc = Service {
        core: Arc::downgrade(c),
        source,
        resolver,
        publisher,
        filter,
        last: Default::default(),
    };
    e.address_lookup()?.add(svc.clone());
    c.routing.services.lock().unwrap().push(svc);
    Ok(())
}

pub(super) fn install(c: &Shared, e: &Endpoint) -> Result<()> {
    c.routing.services.lock().unwrap().clear();
    e.address_lookup()?.add(Updates(Arc::downgrade(c)));
    if c.mode.lan_only {
        c.trace("", "LOOKUP_LAN_ONLY");
        return Ok(());
    }
    if defaults(&c.mode) {
        attach(
            c,
            e,
            Source::Dns,
            Arc::new(DnsAddressLookup::n0_dns().into_address_lookup(e)?),
            None,
            AddrFilter::relay_only(),
        )?;
        attach(
            c,
            e,
            Source::Pkarr,
            Arc::new(PkarrResolver::n0_dns().into_address_lookup(e)?),
            Some(Arc::new(PkarrPublisher::n0_dns().into_address_lookup(e)?)),
            AddrFilter::relay_only(),
        )?;
        c.trace("", "LOOKUP_DEFAULTS_ENABLED");
    }
    if !c.mode.discovery.is_empty() {
        let publisher = PkarrPublisher::builder(
            c.mode
                .discovery
                .parse()
                .context(crate::i18n::t("invalid_pkarr_address"))?,
        );
        attach(
            c,
            e,
            Source::Custom,
            Arc::new(PkarrResolver::builder(c.mode.discovery.parse()?).into_address_lookup(e)?),
            Some(Arc::new(publisher.into_address_lookup(e)?)),
            AddrFilter::relay_only(),
        )?;
        c.trace(
            "",
            if defaults(&c.mode) {
                "LOOKUP_CUSTOM_PLUS_DEFAULTS"
            } else {
                "LOOKUP_CUSTOM_NO_DEFAULTS"
            },
        );
    }
    Ok(())
}
// Iroh takes a snapshot of the resolvers at the start of each lookup.
// Register before the scheduler starts, without blocking the endpoint on
// bootstrap. Keep only the latest filtered publication during construction.
type Lookup = Arc<dyn AddressLookup>;
#[derive(Debug)]
struct Opening {
    ready: tokio::sync::watch::Receiver<Option<Lookup>>,
    queued: Mutex<Option<EndpointData>>,
}
impl AddressLookup for Opening {
    fn publish(&self, data: &EndpointData) {
        let mut queued = self.queued.lock().unwrap();
        if let Some(service) = self.ready.borrow().as_ref() {
            service.publish(data);
        } else {
            *queued = Some(data.clone());
        }
    }
    fn resolve(&self, pk: EndpointId) -> Option<BoxStream<'static, Result<Item, lookup::Error>>> {
        let mut ready = self.ready.clone();
        Some(
            stream::once(async move {
                let service = ready.wait_for(Option::is_some).await.ok()?.clone()?;
                service.resolve(pk)?.next().await
            })
            .filter_map(std::future::ready)
            .boxed(),
        )
    }
}
pub(super) fn start_dht(c: &Shared, e: &Endpoint) -> Result<()> {
    let (tx, ready) = tokio::sync::watch::channel(None);
    let service = Arc::new(Opening {
        ready,
        queued: Mutex::new(None),
    });
    attach(
        c,
        e,
        Source::Dht,
        service.clone(),
        Some(service.clone()),
        dht_filter(&c.mode),
    )?;
    let core = c.clone();
    let ep = e.clone();
    core.trace("", "DHT_INIT_START");
    tokio::spawn(async move {
        let b = DhtAddressLookup::builder()
            .secret_key(ep.secret_key().clone())
            .addr_filter(dht_filter(&core.mode));
        if let Ok(Ok(dht)) = tokio::task::spawn_blocking(move || b.build()).await {
            if ep.is_closed() {
                return;
            }
            let dht: Lookup = Arc::new(dht);
            let mut queued = service.queued.lock().unwrap();
            tx.send_replace(Some(dht.clone()));
            core.trace("", "DHT_PUBLISHER_ATTACHED");
            if let Some(data) = queued.take() {
                dht.publish(&data);
                core.trace("", "DHT_QUEUED_SUBMITTED");
            }
        } else {
            core.trace("", "DHT_INIT_FAILED");
            core.log("DHT_UNAVAILABLE");
        }
    });
    Ok(())
}

fn outcome(err: &lookup::Error) -> &'static str {
    use std::error::Error;
    let mut cause = err.source();
    while let Some(e) = cause {
        if let Some(err) = e.downcast_ref::<lookup::PkarrError>() {
            return match err {
                lookup::PkarrError::Verify { .. } => "VERIFY_FAILED",
                lookup::PkarrError::HttpRequest { status, .. } if status.as_u16() == 404 => {
                    "NOT_FOUND"
                }
                lookup::PkarrError::HttpRequest { .. } => "HTTP_ERROR",
                lookup::PkarrError::HttpSend { .. } => "SEND_FAILED",
                _ => "ERROR",
            };
        }
        cause = e.source();
    }
    "ERROR"
}

fn allowed(
    c: &Core,
    pk: EndpointId,
    item: &Item,
) -> std::result::Result<EndpointAddr, &'static str> {
    if item.endpoint_id() != pk {
        return Err("KEY_MISMATCH");
    }
    if !item.has_addrs() {
        return Err("EMPTY_RECORD");
    }
    let mut addr = item.to_endpoint_addr();
    addr.addrs.retain(|a| match a {
        TransportAddr::Ip(ip) => Routes::allowed(ip) && (!c.mode.lan_only || private(ip)),
        TransportAddr::Relay(_) => !c.mode.lan_only && !c.mode.direct_only,
        _ => false,
    });
    if addr.addrs.is_empty() {
        return Err("FILTERED");
    }
    Ok(addr)
}

impl Service {
    pub(super) fn has_submission(&self) -> bool {
        self.last
            .lock()
            .unwrap()
            .as_deref()
            .is_some_and(EndpointData::has_addrs)
    }
    fn event(&self, id: &str, scope: &'static str, code: &'static str) {
        if let Some(c) = self.core.upgrade() {
            c.trace_code(id, &format!("{}{}_{}", scope, self.source.name(), code))
        }
    }

    // Probe calls use the actual configured service with the same TLS and DNS
    // settings. A self read-back is not proof that a different network sees it.
    async fn one(
        &self,
        pk: EndpointId,
        id: &str,
        scope: &'static str,
    ) -> Option<Result<Item, lookup::Error>> {
        self.read(pk, id, scope).await.0
    }

    // The flag identifies a negative answer that may precede publication.
    // Never retry a rejected record or a transport error on this timer.
    async fn read(
        &self,
        pk: EndpointId,
        id: &str,
        scope: &'static str,
    ) -> (Option<Result<Item, lookup::Error>>, bool) {
        self.event(id, scope, "START");
        let Some(mut stream) = self.resolver.resolve(pk) else {
            self.event(id, scope, "UNAVAILABLE");
            return (None, false);
        };
        let seconds = if self.source == Source::Dht { 10 } else { 7 };
        let answer = timeout(Duration::from_secs(seconds), stream.next()).await;
        let result = match answer {
            Err(_) => {
                self.event(id, scope, "TIMEOUT");
                return (None, false);
            }
            Ok(None) => {
                self.event(id, scope, "NO_RESULT");
                return (None, true);
            }
            Ok(Some(Err(err))) => {
                let code = outcome(&err);
                self.event(id, scope, code);
                return (Some(Err(err)), code == "NOT_FOUND");
            }
            Ok(Some(Ok(item))) => item,
        };
        let Some(c) = self.core.upgrade() else {
            return (None, false);
        };
        let addr = match allowed(&c, pk, &result) {
            Err(code) => {
                self.event(id, scope, code);
                return (None, code == "EMPTY_RECORD");
            }
            Ok(a) => a,
        };
        let common = c
            .routing
            .home
            .lock()
            .unwrap()
            .iter()
            .any(|url| addr.relay_urls().any(|other| other == url));
        self.event(
            id,
            scope,
            match (
                addr.ip_addrs().next().is_some(),
                addr.relay_urls().next().is_some(),
                common,
            ) {
                (true, true, _) => "IP_AND_RELAY",
                (true, false, _) => "IP",
                (_, _, true) => "RELAY_MATCH",
                _ => "RELAY_HINT",
            },
        );
        // Never pass a filtered-out transport back to Iroh.
        if addr.addrs.len() == result.addrs().count() {
            return (Some(Ok(result)), false);
        }
        let mut data = EndpointData::default();
        data.add_addrs(addr.addrs);
        (
            Some(Ok(Item::new(
                lookup::EndpointInfo::from_parts(pk, data),
                result.provenance(),
                result.last_updated(),
            ))),
            false,
        )
    }
}
/// Data supplied while a dial with stale hints is already in flight. Keeping
/// this stream open for bare IDs would mask a genuine NoAddress.
#[derive(Debug)]
struct Updates(Weak<Core>);
impl AddressLookup for Updates {
    fn resolve(&self, pk: EndpointId) -> Option<BoxStream<'static, Result<Item, lookup::Error>>> {
        let weak = self.0.clone();
        let id = display(pk);
        let core = weak.upgrade()?;
        let rx = core
            .routing
            .attempts
            .lock()
            .unwrap()
            .get(&id)
            .filter(|a| a.hinted)?
            .updates
            .as_ref()?
            .subscribe();
        let until = tokio::time::Instant::now() + Duration::from_secs(30);
        Some(
            stream::unfold((rx, weak, true), move |(mut rx, weak, first)| async move {
                if (!first || rx.borrow().is_none())
                    && !matches!(
                        tokio::time::timeout_at(until, rx.changed()).await,
                        Ok(Ok(()))
                    )
                {
                    return None;
                }
                let addr = rx.borrow_and_update().clone()?;
                if addr.id != pk || addr.addrs.is_empty() {
                    return None;
                }
                let mut data = EndpointData::default();
                data.add_addrs(addr.addrs);
                let item = Item::new(
                    lookup::EndpointInfo::from_parts(pk, data),
                    "peertalk-update",
                    None,
                );
                weak.upgrade()?.trace(&display(pk), "ROUTE_UPDATE_APPLIED");
                Some((Ok(item), (rx, weak, false)))
            })
            .boxed(),
        )
    }
}

impl AddressLookup for Service {
    fn publish(&self, data: &EndpointData) {
        let Some(publisher) = &self.publisher else {
            return;
        };
        let data = data.apply_filter(&self.filter);
        // A transient empty address set must not replace a usable relay
        // record. Remember the gap so recovery with the same data is seen.
        let mut last = self.last.lock().unwrap();
        if last.as_deref() == Some(data.as_ref()) {
            return;
        }
        let data = Arc::new(data.into_owned());
        let prior = last.replace(data.clone());
        if !data.has_addrs() {
            self.event("", "PUB_", "NO_ROUTE_SKIPPED");
            // Pkarr periodically republishes its last value even while offline.
            // After two default TTLs, withdraw it if this very gap persists.
            // Mainline ignores empty records. Never start a publisher on an
            // empty profile or keep an endpoint alive just for the timer.
            if self.source != Source::Dht
                && prior.is_some_and(|p| p.has_addrs())
                && let Ok(runtime) = tokio::runtime::Handle::try_current()
            {
                let state = Arc::downgrade(&self.last);
                let sink = Arc::downgrade(publisher);
                let core = self.core.clone();
                let source = self.source;
                let gap = Arc::downgrade(&data);
                runtime.spawn(async move {
                    sleep(Duration::from_secs(60)).await;
                    if let (Some(state), Some(sink)) = (state.upgrade(), sink.upgrade())
                        && withdraw_if_current(&state, &gap, sink.as_ref())
                        && let Some(c) = core.upgrade()
                    {
                        c.trace_code("", &format!("PUB_{}_WITHDRAW_SUBMITTED", source.name()));
                    }
                });
            }
            return;
        }
        let code = if data.relay_urls().next().is_some() {
            "RELAY_SUBMITTED"
        } else {
            "IP_SUBMITTED"
        };
        self.event("", "PUB_", code);
        publisher.publish(&data);
    }
    fn resolve(&self, pk: EndpointId) -> Option<BoxStream<'static, Result<Item, lookup::Error>>> {
        let service = self.clone();
        let core = self.core.upgrade()?;
        let mut available = core.available.subscribe();
        let generation = core.generation.subscribe();
        let id = display(pk);
        let active = core
            .routing
            .attempts
            .lock()
            .unwrap()
            .get(&id)
            .filter(|a| a.urgent && a.updates.is_some() && a.fails < 3)
            .map(|a| {
                let group = a.initial_lookups.clone();
                let initial_read = group.as_ref().map(|tx| tx.subscribe());
                (a.hinted, a.fails == 0, a.attempt, group, initial_read)
            });
        drop(core);
        Some(
            stream::once(async move {
                let (initial, negative) = service.read(pk, &id, "").await;
                if generation.has_changed().unwrap_or(true) {
                    return None;
                }
                let Some((hinted, first, attempt, group, initial_read)) = active else {
                    return initial;
                };
                drop(initial_read);
                if matches!(initial, Some(Ok(_))) {
                    return initial;
                }
                // Iroh constructs every service stream before polling. For
                // a bare ID, keep an early miss alive only while another
                // initial read is running. If all miss, return immediately.
                let mut remote = first && negative && (hinted || group.is_some());
                let recheck = tokio::time::Instant::now() + Duration::from_secs(3);
                let until = tokio::time::Instant::now() + Duration::from_secs(12);
                let mut answer = initial;
                for pass in 0..2 {
                    if !hinted && !remote && !available.has_changed().unwrap_or(false) {
                        break;
                    }
                    let delayed = tokio::select! {
                        biased;
                        result = available.changed() => if result.is_err() { break; } else { false },
                        _ = async { if let Some(tx) = &group { tx.closed().await } }, if group.is_some() => break,
                        _ = tokio::time::sleep_until(recheck), if remote => true,
                        _ = tokio::time::sleep_until(until) => break,
                    };
                    let core = service.core.upgrade()?;
                    if generation.has_changed().unwrap_or(true)
                        || core.connected(&id)
                        || !core.routing.attempts.lock().unwrap().get(&id)
                            .is_some_and(|a| a.attempt == attempt && a.updates.is_some())
                        || !core.connecting.lock().unwrap().contains_key(&id)
                        || core.db().status(&id) != Some(Status::Pending)
                    {
                        return None;
                    }
                    let relay = !core.routing.home.lock().unwrap().is_empty();
                    if pass == 1 && !relay && !delayed {
                        break;
                    }
                    drop(core);
                    let (update, still_negative) = service.read(pk, &id, "UPDATE_").await;
                    answer = update.or(answer);
                    remote &= !delayed && still_negative && tokio::time::Instant::now() < recheck;
                    if generation.has_changed().unwrap_or(true) {
                        return None;
                    }
                    // An external UDP address can appear before either relay is
                    // online. Allow one later relay event within the same window.
                    if let Some(Ok(item)) = &answer {
                        // Iroh learns this path from the stream, but an Initial
                        // sent to the stale hint may still be in backoff. Also
                        // wake the scheduler's one-shot direct-path retry.
                        // Preserve any newer ticket supplied by the user.
                        if hinted && item.ip_addrs().next().is_some() {
                            let core = service.core.upgrade()?;
                            let attempts = core.routing.attempts.lock().unwrap();
                            let current = attempts.get(&id).filter(|a| a.attempt == attempt)?;
                            if let Some(tx) = &current.updates {
                                tx.send_if_modified(|latest| {
                                    if latest.is_some() {
                                        return false;
                                    }
                                    *latest = Some(item.to_endpoint_addr());
                                    true
                                });
                            }
                        }
                        break;
                    }
                    if (!hinted || relay) && !remote {
                        break;
                    }
                }
                answer
            })
            .filter_map(std::future::ready)
            .boxed(),
        )
    }
}

fn withdraw_if_current(
    state: &Mutex<Option<Arc<EndpointData>>>,
    gap: &Weak<EndpointData>,
    sink: &dyn AddressLookup,
) -> bool {
    let last = state.lock().unwrap();
    if let Some(current) = last.as_ref()
        && !current.has_addrs()
        && Weak::ptr_eq(gap, &Arc::downgrade(current))
    {
        sink.publish(current);
        return true;
    }
    false
}

#[cfg(test)]
pub(super) async fn readback(c: &Shared, id: &str, pk: EndpointId) {
    let services = c.routing.services.lock().unwrap().clone();
    let mut jobs = stream::FuturesUnordered::new();
    for service in &services {
        jobs.push(service.one(pk, id, "READBACK_"));
    }
    while jobs.next().await.is_some() {}
    c.trace(id, "READBACK_DONE");
}
pub(super) async fn fresh(c: &Shared, id: &str, pk: EndpointId) -> Option<EndpointAddr> {
    let services = c.routing.services.lock().unwrap().clone();
    let mut jobs = stream::FuturesUnordered::new();
    for service in &services {
        jobs.push(service.one(pk, id, "FRESH_"));
    }
    while let Some(answer) = jobs.next().await {
        if let Some(Ok(item)) = answer {
            return Some(item.into_endpoint_addr());
        }
    }
    None
}
pub(super) async fn probe(c: &Shared, e: &Endpoint, id: &str, pk: EndpointId) {
    let services = c.routing.services.lock().unwrap().clone();
    let mut tasks = stream::FuturesUnordered::new();
    for service in &services {
        for own in [false, true] {
            let key = if own { e.id() } else { pk };
            tasks.push(async move {
                let answer = service
                    .one(key, id, if own { "SELF_" } else { "CHECK_" })
                    .await;
                (service.source, own, answer)
            })
        }
    }
    let mut found = EndpointAddr::new(pk);
    while let Some((source, own, answer)) = tasks.next().await {
        if own {
            continue;
        }
        let valid = match answer {
            Some(Ok(item)) => {
                found.addrs.extend(item.into_endpoint_addr().addrs);
                true
            }
            _ => false,
        };
        if source == Source::Dht {
            *c.routing.bootstrap.lock().unwrap() = if valid {
                crate::i18n::t("signed_dht_record_received")
            } else {
                crate::i18n::t("unconfirmed")
            };
        }
        if valid && !c.connected(id) {
            c.routing
                .modify(id, |a| a.checked = Some((Instant::now(), found.clone())));
            c.route_update(id, found.clone());
        }
    }
    let any = !found.addrs.is_empty() || c.routing.local.lock().unwrap().contains_key(&pk);
    c.trace(
        id,
        if any {
            "CHECK_ROUTE_FOUND"
        } else {
            "CHECK_NO_USABLE_ROUTE"
        },
    );
    c.routing.modify(id, |a| {
        a.lookup = if any {
            crate::i18n::t("id_lookup_address_found")
        } else {
            crate::i18n::t("lookup_unconfirmed")
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key() -> EndpointId {
        iroh::SecretKey::from_bytes(&random()).public()
    }
    #[derive(Debug, Default)]
    struct Changing(Mutex<Option<EndpointData>>);
    impl AddressLookup for Changing {
        fn resolve(
            &self,
            pk: EndpointId,
        ) -> Option<BoxStream<'static, Result<Item, lookup::Error>>> {
            let data = self.0.lock().unwrap().clone().unwrap_or_default();
            Some(
                stream::once(async move {
                    Ok(Item::new(
                        lookup::EndpointInfo::from_parts(pk, data),
                        "fixture",
                        None,
                    ))
                })
                .boxed(),
            )
        }
    }
    #[derive(Clone, Copy, PartialEq)]
    enum Late {
        Signal,
        Remote,
        Id,
        RetryId,
        Tcp,
        BusyTls,
        Fifth,
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    async fn late_record_reaches_existing_dial() -> Result<()> {
        late_path(Late::Signal).await
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    async fn remote_publication_without_local_event() -> Result<()> {
        late_path(Late::Remote).await
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    async fn refreshed_tcp_reaches_pending_dial() -> Result<()> {
        late_path(Late::Tcp).await
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    async fn bare_id_late_publication_while_another_source_stalls() -> Result<()> {
        late_path(Late::Id).await
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    async fn manual_id_retry_restores_discovery_window_after_failures() -> Result<()> {
        late_path(Late::RetryId).await
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    async fn updated_tcp_does_not_wait_for_stalled_tls() -> Result<()> {
        late_path(Late::BusyTls).await
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    async fn fifth_tcp_after_four_refusals_in_same_dial() -> Result<()> {
        late_path(Late::Fifth).await
    }
    async fn late_path(case: Late) -> Result<()> {
        // No public service and no mDNS. The only initial UDP destination is
        // a silent socket we own. The same signed ID becomes reachable later.
        let root = std::env::temp_dir().join(format!("pt-late-{}", uid()));
        let make = |tag: &str| -> Result<Shared> {
            let mut db = Db::load(&root.join(tag))?;
            db.profile.direct_only = true;
            db.profile.lan = false;
            db.profile.dht = false;
            db.profile.discovery = "https://127.0.0.1:1/".into();
            Ok(Core::new(db, |_| {}))
        };
        let a = make("a")?;
        let b = make("b")?;
        let (ea, eb) = tokio::try_join!(start(a.clone()), start(b.clone()))?;
        let late = Arc::new(Changing::default());
        let bare_id = matches!(case, Late::Id | Late::RetryId);
        if bare_id {
            attach(
                &a,
                &ea,
                Source::Dns,
                Arc::new(Stalled),
                None,
                AddrFilter::relay_only(),
            )?;
        }
        attach(
            &a,
            &ea,
            Source::Custom,
            late.clone(),
            None,
            AddrFilter::relay_only(),
        )?;
        let ip = timeout(Duration::from_secs(3), async {
            loop {
                if let Some(v) = eb
                    .addr()
                    .ip_addrs()
                    .copied()
                    .find(|ip| ip.is_ipv4() && Routes::allowed(ip) && local_candidate(ip))
                {
                    break v;
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await?;
        let silent = std::net::UdpSocket::bind(SocketAddr::new(ip.ip(), 0))?;
        let mut r = Routes {
            udp: vec![silent.local_addr()?],
            tcp: vec![],
            until: chrono::Utc::now().timestamp() + 120,
        };
        let tcp_case = matches!(case, Late::BusyTls | Late::Tcp | Late::Fifth);
        let listener = || std::net::TcpListener::bind(SocketAddr::new(ip.ip(), 0));
        let stalled = listener()?;
        if case == Late::BusyTls {
            r.tcp.push(stalled.local_addr()?);
        }
        let mut closed = Vec::new();
        if case == Late::Fifth {
            for _ in 0..4 {
                let socket = listener()?;
                r.tcp.push(socket.local_addr()?);
                closed.push(socket);
            }
            let port = tcp::listen(&b, &eb)
                .await?
                .into_iter()
                .find(|p| p.0)
                .context("IPv4 listener")?
                .1;
            r.tcp.push(SocketAddr::new(ip.ip(), port));
        }
        drop(closed);
        if case == Late::RetryId {
            a.routing.modify(&display(eb.id()), |prior| {
                prior.attempt = 5;
                prior.fails = 5;
                prior.due = Some(Instant::now() + Duration::from_secs(60));
            });
        }
        let signed = if bare_id {
            display(eb.id())
        } else {
            invite::route_link(&b.db().keys.secret, &r, 0)?
        };
        let id = a.request(&signed, "")?;
        let started = Instant::now();
        timeout(Duration::from_secs(3), async {
            while !a.timeline(&id).contains("CUSTOM_EMPTY_RECORD")
                || (case == Late::BusyTls && !a.timeline(&id).contains("TCP_CONNECTED"))
            {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        sleep(Duration::from_millis(500)).await;
        if matches!(case, Late::Tcp | Late::BusyTls) {
            let port = tcp::listen(&b, &eb)
                .await?
                .into_iter()
                .find(|p| p.0)
                .context("IPv4 listener")?
                .1;
            let mut updated = r;
            updated.tcp.push(SocketAddr::new(ip.ip(), port));
            let signed = invite::route_link(&b.db().keys.secret, &updated, 0)?;
            ensure!(a.request(&signed, "")? == id);
        } else if !tcp_case {
            let mut data = EndpointData::default();
            data.add_ip_addrs(vec![ip]);
            *late.0.lock().unwrap() = Some(data);
            if case == Late::Signal {
                a.path_available();
            }
        }
        let delivered = timeout(Duration::from_secs(5), async {
            while a.db().status(&id) != Some(Status::Delivered) {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .is_ok();
        let log = a.timeline(&id);
        let received = b.db().status(&display(a.db().id())) == Some(Status::Incoming);
        println!(
            "late record elapsed_ms={}\n{log}",
            started.elapsed().as_millis()
        );
        tokio::join!(ea.close(), eb.close());
        drop((a, b));
        for _ in 0..100 {
            if std::fs::remove_dir_all(&root).is_ok() {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
        ensure!(
            !root.exists()
                && delivered
                && received
                && (!tcp_case || log.contains("TCP_TLS_AUTH_OK"))
                && (tcp_case || log.contains("UPDATE_CUSTOM_IP"))
                && (case != Late::BusyTls || !log.contains("TLS_TIMEOUT"))
                && log.contains("CONTACT_RECEIPT")
                && log.matches("ATTEMPT_").count() == 1
                && (case != Late::RetryId || log.contains("ATTEMPT_6"))
                && !log.contains("DIAL_ACTION_CHANGED")
        );
        Ok(())
    }
    fn mixed() -> EndpointData {
        let mut d = EndpointData::default();
        d.add_ip_addrs(vec![
            "10.0.0.4:4200".parse().unwrap(),
            "100.64.0.1:4200".parse().unwrap(),
            "8.8.8.8:4200".parse().unwrap(),
        ]);
        d.add_relay_url(invite::relay(2).unwrap());
        d
    }
    #[test]
    fn legacy_profile_is_private_and_direct_ip_requires_consent() -> Result<()> {
        let mut p: Profile =
            serde_json::from_str(r#"{"discovery":"https://example.invalid/","direct_only":true}"#)?;
        assert!(!defaults(&p) && !p.public_lookup && !p.publish_direct && p.dht);
        let data = mixed();
        assert!(!data.apply_filter(&dht_filter(&p)).has_addrs());
        p.publish_direct = true;
        let d = data.apply_filter(&dht_filter(&p));
        assert_eq!(d.addrs().count(), 1);
        assert_eq!(d.ip_addrs().next().unwrap().ip().to_string(), "8.8.8.8");
        p.direct_only = false;
        p.public_lookup = true;
        assert!(defaults(&p));
        let d = data.apply_filter(&dht_filter(&p));
        assert!(d.relay_urls().next().is_some() && d.ip_addrs().next().is_none());
        p.lan_only = true;
        assert!(!defaults(&p) && !data.apply_filter(&dht_filter(&p)).has_addrs());
        Ok(())
    }
    #[derive(Debug, Default)]
    struct Memory {
        record: EndpointData,
        writes: Mutex<Vec<EndpointData>>,
    }
    impl AddressLookup for Memory {
        fn publish(&self, data: &EndpointData) {
            self.writes.lock().unwrap().push(data.clone());
        }
        fn resolve(
            &self,
            pk: EndpointId,
        ) -> Option<BoxStream<'static, Result<Item, lookup::Error>>> {
            let item = Item::new(
                lookup::EndpointInfo::from_parts(pk, self.record.clone()),
                "memory",
                None,
            );
            Some(stream::once(async move { Ok(item) }).boxed())
        }
    }
    fn service(source: Source, m: &Arc<Memory>, core: Weak<Core>) -> Service {
        Service {
            core,
            source,
            resolver: m.clone(),
            publisher: Some(m.clone()),
            filter: AddrFilter::relay_only(),
            last: Default::default(),
        }
    }
    #[tokio::test]
    async fn empty_id_finishes_as_soon_as_all_sources_finish_or_cancel() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("pt-all-missed-{}", uid()));
        let c = Core::new(Db::load(&dir)?, |_| {});
        let pk = key();
        let id = display(pk);
        c.routing.modify(&id, |a| {
            a.urgent = true;
            a.attempt = 1;
            a.updates = Some(tokio::sync::watch::channel(None).0);
            a.initial_lookups = Some(tokio::sync::watch::channel(()).0);
        });
        let empty = service(
            Source::Dht,
            &Arc::new(Memory::default()),
            Arc::downgrade(&c),
        );
        for cancel in [false, true] {
            let mut first = empty.resolve(pk).unwrap();
            let mut second = empty.resolve(pk).unwrap();
            assert!(
                timeout(Duration::from_millis(30), first.next())
                    .await
                    .is_err()
            );
            if !cancel {
                assert!(
                    timeout(Duration::from_millis(500), second.next())
                        .await?
                        .is_none()
                );
            }
            drop(second);
            assert!(
                timeout(Duration::from_millis(500), first.next())
                    .await?
                    .is_none()
            );
        }
        assert!(!c.timeline(&id).contains("UPDATE_DHT_START"));
        drop(c);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }
    #[tokio::test]
    async fn pkarr_only_not_found_is_a_publication_miss() -> Result<()> {
        // Exercise iroh's HTTP error chain, not a mock error string.
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let url = format!("http://{}/", listener.local_addr()?).parse()?;
        let ep = Endpoint::builder(presets::Minimal).bind().await?;
        let mut svc = service(Source::Pkarr, &Arc::new(Memory::default()), Weak::new());
        svc.resolver = Arc::new(PkarrResolver::builder(url).into_address_lookup(&ep)?);
        for (status, expected, retry) in [
            ("404 Not Found", "NOT_FOUND", true),
            ("503 Unavailable", "HTTP_ERROR", false),
            ("200 OK", "VERIFY_FAILED", false),
        ] {
            let respond = async {
                let (mut socket, _) = listener.accept().await?;
                let mut request = [0u8; 2048];
                let mut n = 0;
                while !request[..n].ends_with(b"\r\n\r\n") {
                    let size = socket.read(&mut request[n..]).await?;
                    ensure!(size > 0);
                    n += size;
                }
                let response =
                    format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                socket.write_all(response.as_bytes()).await?;
                Ok::<_, anyhow::Error>(())
            };
            let (server, (reply, negative)) = timeout(Duration::from_secs(3), async {
                tokio::join!(respond, svc.read(key(), "", ""))
            })
            .await?;
            server?;
            let Some(Err(err)) = reply else {
                anyhow::bail!("expected a Pkarr error")
            };
            assert_eq!((outcome(&err), negative), (expected, retry));
        }
        ep.close().await;
        Ok(())
    }
    #[tokio::test]
    async fn dht_lookup_subscribed_before_initialization() -> Result<()> {
        let (tx, ready) = tokio::sync::watch::channel(None);
        let opening = Opening {
            ready,
            queued: Mutex::new(None),
        };
        let pk = key();
        let mut first = opening.resolve(pk).unwrap();
        assert!(
            timeout(Duration::from_millis(10), first.next())
                .await
                .is_err()
        );
        opening.publish(&EndpointData::default());
        opening.publish(&mixed());
        assert!(opening.queued.lock().unwrap().as_ref().unwrap().has_addrs());
        let m = Arc::new(Memory {
            record: mixed(),
            ..Default::default()
        });
        tx.send_replace(Some(m));
        drop(tx);
        for mut stream in [first, opening.resolve(pk).unwrap()] {
            let item = timeout(Duration::from_secs(1), stream.next())
                .await?
                .unwrap()
                .unwrap();
            assert!(item.endpoint_id() == pk && item.has_addrs());
        }
        Ok(())
    }
    #[derive(Debug)]
    struct Stalled;
    impl AddressLookup for Stalled {
        fn resolve(
            &self,
            _: EndpointId,
        ) -> Option<BoxStream<'static, Result<Item, lookup::Error>>> {
            Some(stream::pending().boxed())
        }
    }
    #[tokio::test]
    async fn stalled_source_does_not_block_next_source() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("pt-sources-{}", uid()));
        let c = Core::new(Db::load(&dir)?, |_| {});
        let pk = key();
        let fast = Arc::new(Memory {
            record: mixed(),
            ..Default::default()
        });
        for slow in [Source::Dns, Source::Pkarr, Source::Custom, Source::Dht] {
            let mut failed = service(slow, &fast, Arc::downgrade(&c));
            failed.resolver = Arc::new(Stalled);
            let other = if slow == Source::Dns {
                Source::Dht
            } else {
                Source::Dns
            };
            *c.routing.services.lock().unwrap() =
                vec![failed, service(other, &fast, Arc::downgrade(&c))];
            let result = timeout(Duration::from_millis(500), fresh(&c, &display(pk), pk)).await?;
            assert_eq!(result.unwrap().id, pk);
        }
        drop(c);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }
    #[test]
    fn late_withdrawal_cannot_erase_a_recovered_route() {
        let m = Arc::new(Memory::default());
        let svc = service(Source::Pkarr, &m, Weak::new());
        svc.publish(&mixed());
        svc.publish(&EndpointData::default());
        let gap = Arc::downgrade(svc.last.lock().unwrap().as_ref().unwrap());
        svc.publish(&mixed());
        assert!(!withdraw_if_current(&svc.last, &gap, m.as_ref()));
        svc.publish(&EndpointData::default());
        assert!(!withdraw_if_current(&svc.last, &gap, m.as_ref()));
        let current = Arc::downgrade(svc.last.lock().unwrap().as_ref().unwrap());
        assert!(withdraw_if_current(&svc.last, &current, m.as_ref()));
        assert_eq!(m.writes.lock().unwrap().len(), 3);
    }
    #[test]
    fn no_empty_startup_or_repeated_publication() {
        for source in [Source::Pkarr, Source::Custom, Source::Dht] {
            let m = Arc::new(Memory::default());
            let s = service(source, &m, Weak::new());
            s.publish(&EndpointData::default());
            assert!(m.writes.lock().unwrap().is_empty());
            s.publish(&mixed());
            s.publish(&mixed());
            assert!(s.has_submission());
            s.publish(&EndpointData::default());
            let sent = m.writes.lock().unwrap();
            assert_eq!(sent.len(), 1);
            assert!(sent[0].relay_urls().next().is_some() && sent[0].ip_addrs().next().is_none());
            assert!(!s.has_submission());
            drop(sent);
            s.publish(&mixed());
            assert_eq!(m.writes.lock().unwrap().len(), 2);
        }
    }
    #[tokio::test]
    async fn manual_checks_reject_empty_and_isolate_independent_sources() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("pt-discovery-{}", uid()));
        let db = Db::load(&dir)?;
        let ep = Endpoint::builder(presets::Minimal)
            .secret_key(db.keys.secret.clone())
            .bind()
            .await?;
        let pk = key();
        let id = display(pk);
        let c = Core::new(db, |_| {});
        c.db().add(&id)?;
        let empty = Arc::new(Memory::default());
        let custom = service(Source::Custom, &empty, Arc::downgrade(&c));
        c.routing.services.lock().unwrap().push(custom);
        probe(&c, &ep, &id, pk).await;
        let log = c.timeline(&id);
        assert!(log.contains("CHECK_CUSTOM_EMPTY_RECORD") && log.contains("CHECK_NO_USABLE_ROUTE"));
        assert!(c.routing.attempts.lock().unwrap()[&id].checked.is_none());
        assert!(fresh(&c, &id, pk).await.is_none());
        let dht = Arc::new(Memory {
            record: mixed(),
            ..Default::default()
        });
        c.routing
            .services
            .lock()
            .unwrap()
            .push(service(Source::Dht, &dht, Arc::downgrade(&c)));
        probe(&c, &ep, &id, pk).await;
        assert!(fresh(&c, &id, pk).await.is_some());
        let report = c.diagnostics(&id);
        assert!(
            report.contains("CHECK_DHT_IP_AND_RELAY") && report.contains("SELF_DHT_IP_AND_RELAY")
        );
        assert!(
            !report.contains(&id) && !report.contains("8.8.8.8") && !report.contains("https://")
        );
        assert_eq!(
            c.routing.attempts.lock().unwrap()[&id]
                .checked
                .as_ref()
                .unwrap()
                .1
                .id,
            pk
        );
        c.refresh_routes();
        assert!(c.routing.attempts.lock().unwrap()[&id].checked.is_none());
        // The previously checked address is gone. The independent DHT record remains.
        assert!(fresh(&c, &id, pk).await.is_some());
        c.routing.services.lock().unwrap().clear();
        assert!(fresh(&c, &id, pk).await.is_none());
        let other = Item::new(
            lookup::EndpointInfo::from_parts(key(), mixed()),
            "test",
            None,
        );
        assert_eq!(allowed(&c, pk, &other).unwrap_err(), "KEY_MISMATCH");
        ep.close().await;
        drop(c);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }
    #[tokio::test]
    async fn custom_resolver_keeps_public_services_only_when_requested() -> Result<()> {
        for (opt, lan, sources) in [
            (false, false, vec![Source::Custom]),
            (
                true,
                false,
                vec![Source::Dns, Source::Pkarr, Source::Custom],
            ),
            (true, true, vec![]),
        ] {
            let dir = std::env::temp_dir().join(format!("pt-services-{}", uid()));
            let mut db = Db::load(&dir)?;
            db.profile.discovery = "https://example.invalid/".into();
            db.profile.public_lookup = opt;
            db.profile.lan_only = lan;
            db.profile.direct_only = true;
            let ep = builder(&db)?.bind().await?;
            let c = Core::new(db, |_| {});
            install(&c, &ep)?;
            assert_eq!(
                c.routing
                    .services
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|s| s.source)
                    .collect::<Vec<_>>(),
                sources
            );
            let pk = key();
            let mut d = EndpointData::default();
            d.add_relay_url(invite::relay(1).unwrap());
            let item = Item::new(lookup::EndpointInfo::from_parts(pk, d), "qa", None);
            assert_eq!(allowed(&c, pk, &item).unwrap_err(), "FILTERED");
            ep.close().await;
            drop(c);
            std::fs::remove_dir_all(dir)?;
        }
        Ok(())
    }
}
