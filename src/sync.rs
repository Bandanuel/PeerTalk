//! Persist consent before acknowledging it. Messages never create contacts.
use super::*;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Intent {
    Offer,
    Decline,
    Cancel,
    Wait,
}
impl Intent {
    fn local(s: Status) -> Self {
        match s {
            Status::Declined => Self::Decline,
            Status::Cancelled | Status::Removed | Status::Rejected => Self::Cancel,
            Status::Incoming | Status::Blocked => Self::Wait,
            _ => Self::Offer,
        }
    }
}
#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(super) struct Proposal {
    pub version: u16,
    pub op: String,
    pub revision: u64,
    pub intent: Intent,
    pub name: String,
    pub avatar: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    ack: String,
    reply: Option<Proposal>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Commit {
    sender: String,
    receiver: String,
}
fn proposal(db: &Db, c: &Contact) -> Proposal {
    let intent = Intent::local(c.status);
    Proposal {
        version: 2,
        op: c.sync.op.clone(),
        revision: c.sync.revision,
        intent,
        name: if intent == Intent::Offer {
            db.profile.name.clone()
        } else {
            String::new()
        },
        avatar: if intent == Intent::Offer {
            db.profile.avatar.clone()
        } else {
            String::new()
        },
    }
}
pub(super) fn register(
    c: &Core,
    id: &str,
    p: &Proposal,
    expected: Option<&str>,
) -> Result<Option<Proposal>> {
    ensure!(
        p.version == 2 && valid_uid(&p.op) && p.revision > 0,
        crate::i18n::t("invalid_operation")
    );
    if p.intent == Intent::Offer {
        check_profile(&p.name, &p.avatar)?;
    }
    let mut db = c.db();
    db.remote(id)?;
    let old = db.contacts.get(id).cloned();
    if let Some(op) = expected {
        ensure!(
            old.as_ref().is_some_and(|x| x.sync.op == op),
            crate::i18n::t("request_already_changed_2")
        );
    }
    if p.intent == Intent::Wait {
        ensure!(
            expected.is_some(),
            crate::i18n::t("no_operation_acknowledgement")
        )
    }
    if old.is_none() && p.intent != Intent::Offer {
        db.withdrawn(id, p.revision, true)?;
        return Ok(None);
    }
    if p.intent == Intent::Offer && old.as_ref().is_none_or(|x| x.sync.remote_revision == 0) {
        db.withdrawn(id, p.revision, false)?;
    }
    let mut contact = old.clone().unwrap_or_else(|| {
        let mut sync = SyncState::default();
        sync.advance();
        sync.outstanding = false;
        Contact {
            status: Status::Incoming,
            name: p.name.clone(),
            avatar: p.avatar.clone(),
            verified: false,
            sync,
        }
    });
    ensure!(contact.status != Status::Blocked, crate::i18n::t("blocked"));
    let newer = p.revision > contact.sync.remote_revision;
    ensure!(
        (newer && contact.sync.remote != p.op)
            || (contact.sync.remote == p.op && p.revision == contact.sync.remote_revision),
        crate::i18n::t("outdated_action")
    );
    let was = contact.status;
    contact.sync.remote = p.op.clone();
    contact.sync.remote_revision = p.revision;
    match p.intent {
        Intent::Offer => {
            if matches!(was, Status::Rejected | Status::Cancelled)
                && newer
                && !contact.sync.outstanding
            {
                contact.status = Status::Incoming;
                contact.sync.advance();
                contact.sync.outstanding = false;
            }
            if contact.status.consent() || contact.status == Status::Incoming {
                contact.name = p.name.clone();
                contact.avatar = p.avatar.clone();
            }
            if was.pending() {
                ensure!(
                    newer || expected.is_some(),
                    crate::i18n::t("outdated_action")
                );
                contact.status = Status::Accepting;
                contact.sync.outstanding = true;
            }
        }
        Intent::Wait => {
            if was.pending() || was == Status::Accepting {
                contact.status = Status::Delivered;
            }
        }
        Intent::Decline | Intent::Cancel => {
            if !matches!(was, Status::Declined | Status::Removed | Status::Cancelled) {
                contact.status = if p.intent == Intent::Decline {
                    Status::Rejected
                } else {
                    Status::Cancelled
                };
                contact.sync.outstanding = false;
            }
        }
    }
    // The same local operation may be retried on either connection.
    if expected.is_some() && contact.status != Status::Accepting {
        contact.sync.outstanding = false;
    }
    let notify = contact.status == Status::Incoming && (old.is_none() || was != Status::Incoming);
    if notify {
        ensure!(
            db.contacts
                .values()
                .filter(|x| x.status == Status::Incoming)
                .count()
                < 20,
            crate::i18n::t("too_many_requests")
        );
        // Only new inbox transitions consume a slot. Replays and answers remain idempotent.
        let mut recent = c.incoming_requests.lock().unwrap();
        recent.retain(|time| time.elapsed() < Duration::from_secs(60));
        ensure!(recent.len() < 12, crate::i18n::t("request_limit_reached"));
        recent.push(Instant::now());
    }
    let duplicate = notify
        && db
            .contacts
            .iter()
            .any(|(k, x)| k != id && x.name == contact.name);
    let answer = proposal(&db, &contact);
    let changed = old.as_ref() != Some(&contact);
    db.set(id, contact)?;
    drop(db);
    if duplicate {
        c.notice(crate::i18n::t("known_name_with_a_different_key"));
    }
    if notify {
        c.trace(id, "CONTACT_REQUEST_RECEIVED");
        (c.emit)(Event::Alert(crate::i18n::t("new_contact_request")));
    }
    if changed {
        c.changed();
    }
    Ok(Some(answer))
}
pub(super) fn commit(c: &Core, id: &str, local: &str, remote: &str) -> Result<()> {
    let mut db = c.db();
    let mut x = db
        .contacts
        .get(id)
        .context(crate::i18n::t("no_contact"))?
        .clone();
    ensure!(
        x.sync.op == local && x.sync.remote == remote && x.status.consent(),
        crate::i18n::t("state_changed")
    );
    let confirmed = x.status != Status::Friend;
    x.status = Status::Friend;
    x.sync.outstanding = false;
    x.sync.last_seen = chrono::Utc::now().timestamp();
    db.set(id, x)?;
    drop(db);
    c.trace(id, "CONTACT_CONFIRMED");
    if confirmed {
        (c.emit)(Event::Alert(crate::i18n::t("request_accepted")));
    }
    c.changed();
    Ok(())
}
#[derive(PartialEq, Eq)]
pub(super) enum Stage {
    Ready,
    Hold,
    Done,
}

pub(super) async fn first<W: tokio::io::AsyncWrite + Unpin, R: tokio::io::AsyncRead + Unpin>(
    c: &Core,
    id: &str,
    outbound: bool,
    w: &mut W,
    r: &mut R,
) -> Result<Stage> {
    if outbound {
        let p = {
            let db = c.db();
            let x = db.contacts.get(id).context(crate::i18n::t("no_contact"))?;
            ensure!(
                x.status != Status::Blocked && (x.status.consent() || x.sync.outstanding),
                crate::i18n::t("no_outgoing_action")
            );
            proposal(&db, x)
        };
        send(w, &p).await?;
        if c.db().status(id).is_some_and(Status::pending) {
            c.trace(id, "CONTACT_REQUEST_SENT");
            c.routing.sent(id);
            c.changed();
        }
        let a: Answer = recv(r).await?;
        ensure!(
            a.ack == p.op,
            crate::i18n::t("no_operation_acknowledgement")
        );
        if p.intent != Intent::Offer {
            let mut db = c.db();
            let mut x = db
                .contacts
                .get(id)
                .context(crate::i18n::t("no_contact"))?
                .clone();
            if x.sync.op == p.op {
                x.sync.outstanding = false;
                db.set(id, x)?;
            }
            drop(db);
            c.changed();
            return Ok(Stage::Done);
        }
        let other = a.reply.context(crate::i18n::t("no_response"))?;
        register(c, id, &other, Some(&p.op))?;
        if other.intent == Intent::Wait {
            c.trace(id, "CONTACT_RECEIPT");
            return Ok(Stage::Hold);
        }
        if other.intent != Intent::Offer {
            return Ok(Stage::Done);
        }
        send(
            w,
            &Commit {
                sender: p.op.clone(),
                receiver: other.op.clone(),
            },
        )
        .await?;
        let ack: Commit = recv(r).await?;
        ensure!(
            ack.receiver == p.op && ack.sender == other.op,
            crate::i18n::t("invalid_acknowledgement")
        );
        commit(c, id, &p.op, &other.op)?;
    } else {
        let p: Proposal = recv(r).await?;
        let response = register(c, id, &p, None)?;
        let hold = p.intent == Intent::Offer
            && response.as_ref().is_some_and(|a| a.intent == Intent::Wait);
        let both = p.intent == Intent::Offer
            && response.as_ref().is_some_and(|a| a.intent == Intent::Offer);
        let local = response.as_ref().map(|x| x.op.clone()).unwrap_or_default();
        send(
            w,
            &Answer {
                ack: p.op.clone(),
                reply: response,
            },
        )
        .await?;
        if hold {
            return Ok(Stage::Hold);
        }
        if !both {
            return Ok(Stage::Done);
        }
        let proof: Commit = recv(r).await?;
        ensure!(
            proof.receiver == local && proof.sender == p.op,
            crate::i18n::t("outdated_acknowledgement")
        );
        commit(c, id, &local, &p.op)?;
        send(
            w,
            &Commit {
                sender: local,
                receiver: p.op,
            },
        )
        .await?;
    }
    Ok(Stage::Ready)
}

#[cfg(test)]
async fn handshake<W: tokio::io::AsyncWrite + Unpin, R: tokio::io::AsyncRead + Unpin>(
    c: &Core,
    id: &str,
    outbound: bool,
    w: &mut W,
    r: &mut R,
) -> Result<bool> {
    Ok(first(c, id, outbound, w, r).await? == Stage::Ready)
}

// Only negotiated on /4 or tcp/3. No chat frames or media until both commits.
// One idle read per request. A local decision wakes it without polling or redialing.
struct Held<'a>(&'a Core, &'a str);
impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.0.waiting.lock().unwrap().remove(self.1);
        self.0.dial.notify_one();
    }
}
pub(super) async fn follow<W: tokio::io::AsyncWrite + Unpin, R: tokio::io::AsyncRead + Unpin>(
    c: &Core,
    id: &str,
    outbound: bool,
    w: &mut W,
    r: &mut R,
) -> Result<bool> {
    let mut generation = c.generation.subscribe();
    let signal = Arc::new(Notify::new());
    {
        let mut held = c.waiting.lock().unwrap();
        if held.len() >= 32 || held.contains_key(id) {
            return Ok(false);
        }
        held.insert(id.to_owned(), signal.clone());
    }
    let _held = Held(c, id);
    c.trace(id, "CONTACT_CHANNEL_READY");
    if !matches!(
        c.db().status(id),
        Some(Status::Incoming | Status::Delivered)
    ) {
        signal.notify_one();
    }
    // Manual retries reuse the same operation and stream, with bounded turns.
    for _ in 0..8 {
        let initiate = tokio::select! {
            _=signal.notified()=>true,
            received=r.read_u8()=>{if received.ok()!=Some(1){return Ok(false)} false}
            _=generation.changed()=>return Ok(false),
            _=sleep(Duration::from_secs(120))=>return Ok(false),
        };
        if c.db().status(id) == Some(Status::Blocked) {
            return Ok(false);
        }
        let decision = async {
            w.write_u8(if initiate { 1 } else { 2 }).await?;
            w.flush().await?;
            let sender = if initiate {
                match r.read_u8().await? {
                    1 => outbound, // simultaneous decisions have exactly one initiator
                    2 => true,
                    _ => anyhow::bail!(crate::i18n::t("invalid_acknowledgement")),
                }
            } else {
                false
            };
            c.trace(id, "CONTACT_CHANNEL_REUSED");
            first(c, id, sender, w, r).await
        };
        match timeout(Duration::from_secs(15), decision).await?? {
            Stage::Ready => return Ok(true),
            Stage::Done => return Ok(false),
            Stage::Hold => continue,
        }
    }
    Ok(false)
}

#[cfg(test)]
mod checks {
    use super::*;
    fn new(dir: &std::path::Path) -> Shared {
        Core::new(Db::load(dir).unwrap(), |_| {})
    }
    #[test]
    fn request_burst_preserves_retries() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("pt-rate-{}", uid()));
        let c = new(&dir);
        for i in 0..13 {
            let peer = display(iroh::SecretKey::from_bytes(&random()).public());
            let p = Proposal {
                version: 2,
                op: uid(),
                revision: 1,
                intent: Intent::Offer,
                name: "Tea".into(),
                avatar: String::new(),
            };
            if i == 12 {
                assert!(register(&c, &peer, &p, None).is_err());
                assert!(c.db().status(&peer).is_none());
                c.incoming_requests.lock().unwrap().clear();
            }
            register(&c, &peer, &p, None)?;
            register(&c, &peer, &p, None)?;
        }
        drop(c);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }
    async fn talk(a: &Core, b: &Core) -> Result<(bool, bool)> {
        let ia = display(a.db().id());
        let ib = display(b.db().id());
        let (x, y) = tokio::io::duplex(256);
        let ((mut rx, mut wx), (mut ry, mut wy)) = (tokio::io::split(x), tokio::io::split(y));
        let (l, r) = timeout(Duration::from_secs(2), async {
            tokio::join!(
                handshake(a, &ib, true, &mut wx, &mut rx),
                handshake(b, &ia, false, &mut wy, &mut ry)
            )
        })
        .await?;
        Ok((l?, r?))
    }
    #[tokio::test]
    async fn durable_decision_drop_final_ack_restart() -> Result<()> {
        let base = std::env::temp_dir().join(uid());
        let a = new(&base.join("a"));
        let b = new(&base.join("b"));
        let ia = display(a.db().id());
        let ib = display(b.db().id());
        a.db().add(&ib)?;
        assert_eq!(talk(&a, &b).await?, (false, false));
        assert_eq!(a.db().status(&ib), Some(Status::Delivered));
        assert_eq!(b.db().status(&ia), Some(Status::Incoming));
        b.update(&ia, Status::Friend)?;
        assert_eq!(b.db().status(&ia), Some(Status::Accepting));
        // Deliberately discard the final confirmation after the responder commits.
        let (x, y) = tokio::io::duplex(4096);
        let ((mut rx, mut wx), (mut ry, mut wy)) = (tokio::io::split(x), tokio::io::split(y));
        let request = async {
            let p = {
                let d = a.db();
                proposal(&d, &d.contacts[&ib])
            };
            send(&mut wx, &p).await?;
            let ack: Answer = recv(&mut rx).await?;
            let offer = ack.reply.unwrap();
            register(&a, &ib, &offer, Some(&p.op))?;
            sleep(Duration::from_millis(70)).await;
            send(
                &mut wx,
                &Commit {
                    sender: p.op,
                    receiver: offer.op,
                },
            )
            .await
        };
        let (r, s) = tokio::join!(request, handshake(&b, &ia, false, &mut wy, &mut ry));
        r?;
        assert!(s?);
        drop(rx);
        drop(wx);
        assert_eq!(a.db().status(&ib), Some(Status::Accepting));
        assert_eq!(b.db().status(&ia), Some(Status::Friend));
        drop(a);
        drop(b);
        let a = new(&base.join("a"));
        let b = new(&base.join("b"));
        assert_eq!(talk(&a, &b).await?, (true, true));
        assert_eq!(talk(&b, &a).await?, (true, true));
        assert_eq!(a.db().status(&ib), Some(Status::Friend));
        assert_eq!(b.db().status(&ia), Some(Status::Friend));
        drop(a);
        drop(b);
        std::fs::remove_dir_all(base)?;
        Ok(())
    }
    #[tokio::test]
    async fn crossed_requests_cancel_reordered_and_block() -> Result<()> {
        let base = std::env::temp_dir().join(uid());
        let a = new(&base.join("a"));
        let b = new(&base.join("b"));
        let ia = display(a.db().id());
        let ib = display(b.db().id());
        a.db().add(&ib)?;
        let stale = {
            let db = a.db();
            proposal(&db, &db.contacts[&ib])
        };
        assert_eq!(talk(&a, &b).await?, (false, false));
        a.update(&ib, Status::Cancelled)?;
        assert_eq!(talk(&a, &b).await?, (false, false));
        assert_eq!(b.db().status(&ia), Some(Status::Cancelled));
        assert!(register(&b, &ia, &stale, None).is_err());
        a.db().add(&ib)?;
        b.db().add(&ia)?;
        let (ab, ba) = tokio::join!(talk(&a, &b), talk(&b, &a));
        assert_eq!(ab?, (true, true));
        assert_eq!(ba?, (true, true));
        assert_eq!(a.db().contacts.len(), 1);
        assert_eq!(b.db().contacts.len(), 1);
        assert!(register(&b, &ia, &stale, None).is_err());
        b.update(&ia, Status::Blocked)?;
        let offer = {
            let d = a.db();
            proposal(&d, &d.contacts[&ib])
        };
        assert!(register(&b, &ia, &offer, None).is_err());
        assert_eq!(b.db().status(&ia), Some(Status::Blocked));
        drop(a);
        drop(b);
        std::fs::remove_dir_all(base)?;
        Ok(())
    }
    #[tokio::test]
    async fn cancellation_before_offer_survives_restart_and_decline() -> Result<()> {
        let base = std::env::temp_dir().join(uid());
        let a = new(&base.join("a"));
        let b = new(&base.join("b"));
        let ia = display(a.db().id());
        let ib = display(b.db().id());
        a.db().add(&ib)?;
        let stale = {
            let db = a.db();
            proposal(&db, &db.contacts[&ib])
        };
        a.update(&ib, Status::Cancelled)?;
        assert_eq!(talk(&a, &b).await?, (false, false));
        assert!(b.db().contacts.is_empty());
        drop(b);
        let b = new(&base.join("b"));
        assert!(register(&b, &ia, &stale, None).is_err());
        assert!(b.db().contacts.is_empty());
        a.db().add(&ib)?;
        assert_eq!(talk(&a, &b).await?, (false, false));
        let op = a.db().contacts[&ib].sync.op.clone();
        assert_eq!(talk(&a, &b).await?, (false, false));
        assert_eq!(a.db().contacts[&ib].sync.op, op);
        assert_eq!(b.db().status(&ia), Some(Status::Incoming));
        b.update(&ia, Status::Declined)?;
        assert_eq!(talk(&b, &a).await?, (false, false));
        assert_eq!(a.db().status(&ib), Some(Status::Rejected));
        b.update(&ia, Status::Removed)?;
        assert!(register(&b, &ia, &stale, None).is_err());
        assert_eq!(b.db().status(&ia), Some(Status::Removed));
        drop((a, b));
        std::fs::remove_dir_all(base)?;
        Ok(())
    }

    #[tokio::test]
    async fn lost_message_receipt_replay() -> Result<()> {
        let base = std::env::temp_dir().join(uid());
        let a = new(&base.join("a"));
        let b = new(&base.join("b"));
        let ia = display(a.db().id());
        let ib = display(b.db().id());
        a.db().add(&ib)?;
        b.db().add(&ia)?;
        talk(&a, &b).await?;
        let mut msg = Body::new("unique".into());
        a.db().record(&ib, &msg, true, "")?;
        let (x, y) = tokio::io::duplex(4096);
        let ((mut rx, mut wx), (mut ry, wy)) = (tokio::io::split(x), tokio::io::split(y));
        let next = a.db().next(&ib)?;
        let (l, r) = tokio::join!(transmit(&a, &ib, next, &mut wx, &mut rx), async {
            let result = process(&b, &ia, &mut tokio::io::sink(), &mut ry).await;
            drop(wy);
            drop(ry);
            result
        });
        assert!(l.is_err() && r.is_ok());
        drop(a);
        let a = new(&base.join("a"));
        let next = a.db().next(&ib)?;
        assert!(next.is_some());
        let (x, y) = tokio::io::duplex(4096);
        let ((mut rx, mut wx), (mut ry, mut wy)) = (tokio::io::split(x), tokio::io::split(y));
        let (l, r) = tokio::join!(
            transmit(&a, &ib, next, &mut wx, &mut rx),
            process(&b, &ia, &mut wy, &mut ry)
        );
        l?;
        r?;
        assert!(a.db().next(&ib)?.is_none());
        assert_eq!(b.db().history(&ia, 10, "")?.len(), 1);
        msg.rev = 2;
        msg.text = "edited".into();
        b.db().record(&ia, &msg, false, "")?;
        msg.rev = 1;
        assert!(!b.db().record(&ia, &msg, false, "")?);
        drop(a);
        drop(b);
        std::fs::remove_dir_all(base)?;
        Ok(())
    }
}
