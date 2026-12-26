//! Android JSON contract, also tested against the desktop core.
use crate::{db::*, net::Shared, vault::*};
use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};
use std::{collections::VecDeque, sync::Mutex, sync::atomic::Ordering::Relaxed};

pub struct Notices(Mutex<VecDeque<String>>);
impl Notices {
    pub const fn new() -> Self {
        Self(Mutex::new(VecDeque::new()))
    }
    pub fn push(&self, s: String) {
        if s.trim().is_empty() || s.trim().eq_ignore_ascii_case("null") {
            return;
        }
        let mut queue = self.0.lock().unwrap();
        if queue.len() >= 16 {
            queue.pop_front();
        }
        queue.push_back(s);
    }
    pub fn pop(&self) -> Value {
        match self.0.lock().unwrap().pop_front() {
            Some(s) => json!({"notice":s}),
            None => json!({}),
        }
    }
}
pub fn service(c: &Shared) -> Value {
    let mut r = json!({"stage":0,"sharing":c.sound.sharing.load(Relaxed)});
    if let Some((target, stage, ticket)) = c.sound.identity() {
        r["stage"] = json!(stage);
        r["ticket"] = json!(ticket);
        r["callId"] = json!(target);
    }
    r
}
fn label(db: &Db, id: &str) -> String {
    if let Some(r) = db.rooms.get(id) {
        return r.name.clone();
    }
    if !db.contacts.contains_key(id) || db.remote(id).is_err() {
        return crate::i18n::t("contact_unavailable").into();
    }
    let name = db.label(id);
    let name = if name.trim().is_empty()
        || crate::i18n::placeholder(&name)
        || name.eq_ignore_ascii_case("null")
    {
        crate::i18n::t("contact_2")
    } else {
        &name
    };
    format!("{name} · {}", brief(id))
}
pub fn call(c: &Shared, cmd: &str, id: &str, ticket: &str) -> Result<Value> {
    let s = &c.sound;
    match cmd {
        "check-call" => {
            s.targets(c, id, false)?;
            return Ok(json!({}));
        }
        "check-answer" => {
            s.answer_exact(c, id, ticket, false)?;
            return Ok(json!({}));
        }
        "call" => s.dial(c, id, false)?,
        "answer" => s.answer_exact(c, id, ticket, true)?,
        "end" => {
            ensure!(!ticket.is_empty(), crate::i18n::t("call_already_ended"));
            s.end_if(c, Some(ticket));
            return Ok(json!({}));
        }
        _ => bail!(crate::i18n::t("unknown_action")),
    }
    Ok(service(c))
}
pub fn state(c: &Shared, id: &str, revision: usize, rev: usize) -> Result<Value> {
    let s = &c.sound;
    let info = s.identity();
    let stage = info.as_ref().map_or(0, |v| v.1);
    let peers = s.peers();

    let stat = if stage == 3 {
        s.diagnostics(c)
    } else {
        String::new()
    };
    let viewing = s.share_owner().is_some();
    let mut v = json!({"stage":stage,"muted":s.muted.load(Relaxed),"sharing":s.sharing.load(Relaxed),
        "viewing":viewing,"stats":stat,"rev":rev});
    let db = c.db();
    if stage != 0 {
        let (target, _, ticket) = info.unwrap();
        v["callId"] = json!(target);
        v["ticket"] = json!(ticket);
        v["call"] = json!(label(&db, &target));
        v["peers"] = json!(
            peers
                .iter()
                .map(
                    |(k, p)| json!({"id":k,"name":label(&db,k),"joined":p.joined,
            "volume":db.profile.prefs.get(k).and_then(|p|p.volume).unwrap_or(100)})
                )
                .collect::<Vec<_>>()
        );
    }
    if rev == revision || revision == i64::MAX as usize {
        return Ok(v);
    }
    let me = db.copy_id(None)?;
    let mut rows = Vec::new();
    for (k, t) in &db.contacts {
        if t.status == Status::Removed {
            continue;
        }
        rows.push(
            json!({"id":k,"name":label(&db,k),"status":format!("{:?}",t.status),
            "route":if c.connected(k)&&!c.voice_path(k){crate::sound::text_only()}else{c.request_status(k,t.status)},"unread":db.count(k,false,0)?,"online":c.voice_path(k)}),
        )
    }
    for (k, r) in &db.rooms {
        if r.left.contains(&me) {
            continue;
        }
        rows.push(
            json!({"id":k,"name":r.name,"status":if r.active(&me){"Group"}else{"Join"},
        "route":tf!("group",r.members.len()),"unread":db.count(k,false,0)?}),
        )
    }
    rows.sort_by_key(|v| v["status"] != "Incoming");
    v["rows"] = json!(rows);
    v["me"] = json!(me);
    v["name"] = json!(db.profile.name);
    v["quality"] = json!(db.profile.audio.quality);
    v["echo"] = json!(db.profile.audio.echo);
    v["noise"] = json!(if db.profile.audio.suppress {
        db.profile.audio.noise
    } else {
        0
    });
    v["agc"] = json!(db.profile.audio.agc);
    v["network"] = json!(c.network.lock().unwrap().clone());
    if !id.is_empty() && (db.contacts.contains_key(id) || db.rooms.contains_key(id)) {
        let entries = db.history(id, 80, "")?;
        v["messages"]=json!(entries.iter().map(|e|json!({"me":e.own,"text":e.body.summary(),
            "author":if e.own{crate::i18n::t("me").into()}else if e.body.author.is_empty(){db.label(id)}else{db.label(&e.body.author)},
            "time":e.stamp,"state":e.state})).collect::<Vec<_>>());
    }
    Ok(v)
}
