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
    last: Arc<Mutex<Option<EndpointData>>>,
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
pub(super) fn attach_dht(c: &Shared, e: &Endpoint, dht: DhtAddressLookup) -> Result<()> {
    let service = Arc::new(dht);
    attach(
        c,
        e,
        Source::Dht,
        service.clone(),
        Some(service),
        dht_filter(&c.mode),
    )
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
            .as_ref()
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
        let mut stream = self.resolver.resolve(pk)?;
        let seconds = if self.source == Source::Dht { 10 } else { 7 };
        let answer = timeout(Duration::from_secs(seconds), stream.next()).await;
        let result = match answer {
            Err(_) => {
                self.event(id, scope, "TIMEOUT");
                return None;
            }
            Ok(None) => {
                self.event(id, scope, "NO_RESULT");
                return None;
            }
            Ok(Some(Err(err))) => {
                self.event(id, scope, outcome(&err));
                return Some(Err(err));
            }
            Ok(Some(Ok(item))) => item,
        };
        let c = self.core.upgrade()?;
        let addr = match allowed(&c, pk, &result) {
            Err(code) => {
                self.event(id, scope, code);
                return None;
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
            return Some(Ok(result));
        }
        let mut data = EndpointData::default();
        data.add_addrs(addr.addrs);
        Some(Ok(Item::new(
            lookup::EndpointInfo::from_parts(pk, data),
            result.provenance(),
            result.last_updated(),
        )))
    }
}
impl AddressLookup for Service {
    fn publish(&self, data: &EndpointData) {
        let Some(publisher) = &self.publisher else {
            return;
        };
        let data = data.apply_filter(&self.filter);
        // Publishing an empty key at startup can replace a still-useful
        // cached record. Withdraw a route we actually submitted, not an
        // uninitialised one. Repeated identical changes would also keep
        // cancelling Mainline's debounced publication.
        let mut last = self.last.lock().unwrap();
        if last.as_ref() == Some(data.as_ref()) {
            return;
        }
        let first = last.is_none();
        *last = Some(data.clone().into_owned());
        if !data.has_addrs() && (first || self.source == Source::Dht) {
            self.event("", "PUB_", "NO_ROUTE_SKIPPED");
            return;
        }
        let code = if data.relay_urls().next().is_some() {
            "RELAY_SUBMITTED"
        } else if data.ip_addrs().next().is_some() {
            "IP_SUBMITTED"
        } else {
            "WITHDRAW_SUBMITTED"
        };
        self.event("", "PUB_", code);
        publisher.publish(&data);
    }
    fn resolve(&self, pk: EndpointId) -> Option<BoxStream<'static, Result<Item, lookup::Error>>> {
        let service = self.clone();
        Some(
            stream::once(async move { service.one(pk, &display(pk), "").await })
                .filter_map(std::future::ready)
                .boxed(),
        )
    }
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
            if !c.connecting.lock().unwrap().contains_key(id) {
                c.routing.expedite(id);
                c.dial.notify_one();
            }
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
            assert_eq!(sent.len(), if source == Source::Dht { 1 } else { 2 });
            assert!(sent[0].relay_urls().next().is_some() && sent[0].ip_addrs().next().is_none());
            assert!(!s.has_submission());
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
