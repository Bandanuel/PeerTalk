#[path = "room.rs"]
mod room;
use crate::vault::*;
use anyhow::{Context, Result, bail, ensure};
use iroh::EndpointId;
pub use room::*;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering::Relaxed},
};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};
pub const CHUNK: usize = 65536;
pub fn stored_size(n: u64) -> u64 {
    n.saturating_add(n.div_ceil(CHUNK as u64) * 40)
}
pub const MAX_FILE: u64 = 32 * 1024 * 1024;
pub const MAX_TEXT: usize = 8192;
#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(default)]
pub struct Profile {
    pub audio: crate::sound::Options,
    pub prefs: BTreeMap<String, ChatPrefs>,
    pub presence: u8,
    pub name: String,
    pub avatar: String,
    pub history: bool,
    pub sound: bool,
    pub tray: bool,
    pub notifications: bool,
    pub lan_only: bool,
    pub direct_only: bool,
    pub dht: bool,
    // Explicit opt-ins. Old private discovery profiles stay private.
    pub public_lookup: bool,
    pub publish_direct: bool,
    pub tcp_port: u16,
    pub relay: String,
    pub discovery: String,
    pub lan: bool,
}
impl Default for Profile {
    fn default() -> Self {
        Self {
            name: crate::i18n::t("my_profile").into(),
            audio: Default::default(),
            prefs: Default::default(),
            presence: 0,
            avatar: String::new(),
            history: true,
            sound: true,
            tray: true,
            notifications: true,
            lan_only: false,
            direct_only: false,
            dht: true,
            public_lookup: false,
            publish_direct: false,
            tcp_port: 0,
            relay: String::new(),
            discovery: String::new(),
            lan: true,
        }
    }
}
#[derive(Serialize, Deserialize, PartialEq, Eq, Clone, Copy, Debug)]
pub enum Status {
    Incoming,
    Pending,
    Friend,
    Blocked,
    Declined,
    Rejected,
    Delivered,
    Accepting,
    Cancelled,
    Removed,
}
impl Status {
    pub fn consent(self) -> bool {
        matches!(
            self,
            Self::Pending | Self::Delivered | Self::Accepting | Self::Friend
        )
    }
    pub fn pending(self) -> bool {
        matches!(self, Self::Pending | Self::Delivered)
    }
}
#[derive(Default, Serialize, Deserialize, Clone, PartialEq)]
#[serde(default)]
pub struct SyncState {
    pub op: String,
    pub revision: u64,
    pub remote: String,
    pub remote_revision: u64,
    pub outstanding: bool,
    pub alias: String,
    pub last_seen: i64,
    pub route: Option<Routes>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relay_hint: Option<(u8, i64)>,
}
impl SyncState {
    pub fn advance(&mut self) {
        self.op = uid();
        self.revision = self
            .revision
            .saturating_add(1)
            .max(chrono::Utc::now().timestamp_millis() as u64);
        self.outstanding = true;
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub struct Contact {
    pub name: String,
    pub avatar: String,
    pub status: Status,
    pub verified: bool,
    #[serde(default)]
    pub sync: SyncState,
}
#[derive(Clone, Serialize, Deserialize, Default, Debug)]
#[serde(deny_unknown_fields)]
pub struct Body {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub room: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<String>,
    pub uid: String,
    pub text: String,
    pub rev: u32,
    pub deleted: bool,
    pub quote: String,
    pub file: String,
    pub size: u64,
    pub voice: bool,
}
impl Body {
    pub fn new(text: String) -> Self {
        Self {
            text,
            uid: uid(),
            ..Default::default()
        }
    }
    pub fn summary(&self) -> String {
        if self.deleted {
            crate::i18n::t("message_deleted").into()
        } else if self.voice {
            crate::i18n::t("voice_message").into()
        } else if !self.file.is_empty() {
            tf!("file", self.file)
        } else {
            self.text.clone()
        }
    }
    pub fn check(&self) -> Result<()> {
        ensure!(
            valid_uid(&self.uid)
                && self.rev < 10000
                && self.quote.len() <= 600
                && self.text.len() <= MAX_TEXT
                && self.size <= MAX_FILE,
            crate::i18n::t("message_or_file_size_limit")
        );
        ensure!(
            (self.file.is_empty() || portable_filename(&self.file))
                && self.file.chars().count() <= 180
                && !self
                    .file
                    .contains(['\\', '/', ':', '<', '>', '|', '?', '*', '"'])
                && safe_label(&self.file),
            crate::i18n::t("invalid_file_name")
        );
        ensure!(
            !self.voice || self.file == "voice.ptv",
            crate::i18n::t("invalid_audio")
        );
        ensure!(
            !self.file.is_empty() || self.size == 0,
            crate::i18n::t("unnamed_file")
        );
        ensure!(
            !self.deleted
                || (self.text.is_empty() && self.file.is_empty() && self.quote.is_empty()),
            crate::i18n::t("invalid_deletion_format")
        );
        ensure!(
            self.deleted || !self.text.trim().is_empty() || !self.file.is_empty(),
            crate::i18n::t("empty_message")
        );
        ensure!(
            self.file.is_empty() || (self.rev == 0 && self.text.is_empty()),
            crate::i18n::t("cannot_edit_attachment")
        );
        Ok(())
    }
}
// File names are suggestions only. Stored attachments use independent random tokens.
fn portable_filename(s: &str) -> bool {
    let stem = s
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    let device = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["LPT", "COM"].iter().any(|p| {
        stem.strip_prefix(p)
            .is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n))
    });
    !device
        && !s.ends_with([' ', '.'])
        && !s.starts_with('.')
        && !s.contains(['\u{061c}', '\u{200e}', '\u{200f}', '\u{200b}', '\u{feff}'])
}
pub fn valid_uid(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|c| c.is_ascii_hexdigit())
}
pub fn safe_label(s: &str) -> bool {
    !s.chars()
        .any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
}
pub fn valid_name(s: &str) -> bool {
    safe_label(s) && !s.trim().is_empty() && s.chars().count() <= 40
}
pub fn short(s: &str, n: usize) -> String {
    s.chars()
        .take(n)
        .collect::<String>()
        .replace(['\r', '\n'], " ")
}
#[derive(Clone)]
pub struct Entry {
    pub rowid: i64,
    pub body: Body,
    pub own: bool,
    pub stamp: i64,
    pub state: u8,
    pub token: String,
}
pub struct Db {
    pub dir: PathBuf,
    pub keys: Keys,
    pub profile: Profile,
    pub rooms: BTreeMap<String, Room>,
    pub contacts: BTreeMap<String, Contact>,
    sql: Connection,
    _lock: fs::File,
    reserved: Arc<AtomicU64>,
    volatile: bool,
}
#[cfg(not(target_os = "android"))]
#[path = "archive.rs"]
pub mod archive;
#[path = "profiles.rs"]
pub mod profiles;
type SignedRouteUpdate = (EndpointId, Routes, u8);
impl Db {
    pub fn load(dir: &Path) -> Result<Self> {
        Self::open_profile(dir, false)
    }
    // Only the two import paths may intentionally create a new database for
    // a preinstalled key. Reopening an existing profile must not do that.
    fn open_profile(dir: &Path, importing: bool) -> Result<Self> {
        let damaged = crate::i18n::t("damaged_profile_database_restore_a_backup");
        let files = dir.join("files");
        fs::create_dir_all(&files)?;
        let metadata = files.symlink_metadata()?;
        ensure!(metadata.is_dir() && !metadata.is_symlink(), damaged);
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            // Directory junctions can redirect orphan cleanup outside the profile.
            ensure!(metadata.file_attributes() & 0x400 == 0, damaged);
        }
        let lock = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(dir.join("lock"))?;
        fs2::FileExt::try_lock_exclusive(&lock)
            .context(crate::i18n::t("this_profile_is_already_open_check"))?;
        // SQLite's Unix NOFOLLOW checks every path component. Resolve the
        // application directory first, but never follow a database symlink.
        #[cfg(unix)]
        let path = dir.canonicalize()?.join("peertalk.db");
        #[cfg(not(unix))]
        let path = dir.join("peertalk.db");
        let existing = match path.symlink_metadata() {
            Ok(meta) => {
                ensure!(
                    meta.is_file() && meta.len() > 0,
                    crate::i18n::t("empty_database_restore_your_original_data")
                );
                true
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => return Err(e.into()),
        };
        ensure!(!importing || !existing, damaged);
        if !existing {
            ensure!(
                (importing || !dir.join("keys.dpapi").try_exists()?)
                    && fs::read_dir(&files)?.next().is_none()
                    && !dir.join("peertalk.db-wal").try_exists()?
                    && !dir.join("peertalk.db-journal").try_exists()?,
                damaged
            );
        }
        let keys = if importing {
            Keys::existing(dir)?
        } else {
            Keys::load(dir)?
        };
        let mut flags =
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW;
        if !existing {
            flags |= rusqlite::OpenFlags::SQLITE_OPEN_CREATE;
        }
        let sql = Connection::open_with_flags(&path, flags)
            .context(crate::i18n::t("cannot_open_profile_database"))?;
        sql.execute_batch("PRAGMA trusted_schema=OFF")?;
        let integrity = sql
            .query_row("PRAGMA quick_check(1)", [], |r| r.get::<_, String>(0))
            .context(crate::i18n::t("damaged_profile_database_restore_a_backup"))?;
        ensure!(
            integrity == "ok",
            crate::i18n::t("damaged_profile_database_restore_a_backup")
        );
        // A well-formed SQLite file can still be the wrong database. Check
        // before CREATE IF NOT EXISTS can mask missing tables and before GC.
        sql.execute_batch(
            "PRAGMA secure_delete=ON; PRAGMA temp_store=MEMORY; PRAGMA cache_size=-768;",
        )?;
        let mut rooms = BTreeMap::new();
        let mut contacts = BTreeMap::new();
        let mut migrated = Vec::new();
        let mut profile = if existing {
            let mut profile = None;
            let mut s = sql
                .prepare("SELECT id,data FROM objects")
                .context(damaged)?;
            let mut rows = s.query([])?;
            while let Some(row) = rows.next()? {
                let id: String = row.get(0)?;
                let data = open(&keys.key, &id, &row.get::<_, Vec<u8>>(1)?)?;
                if id == "me" {
                    profile = Some(serde_json::from_slice::<Profile>(&data)?);
                } else if id.strip_prefix("g-").is_some_and(valid_uid) {
                    rooms.insert(id, serde_json::from_slice(&data)?);
                } else {
                    // Keep legacy self records and their messages on disk, never route them.
                    let public = parse(&id)?;
                    if public == keys.secret.public() || display(public) != id {
                        continue;
                    }
                    let mut contact: Contact = serde_json::from_slice(&data)?;
                    if contact.sync.op.is_empty() {
                        migrated.push(id.clone());
                        contact.sync.advance();
                        // 0.1.x could persist Friend before the other end received consent.
                        if contact.status == Status::Friend {
                            contact.status = Status::Accepting;
                        }
                        contact.sync.outstanding = contact.status.consent();
                    }
                    contacts.insert(id, contact);
                }
            }
            profile.context(damaged)?
        } else {
            Profile::default()
        };
        if profile.tcp_port < 1024 {
            profile.tcp_port = 49152 + (u16::from_le_bytes(random()) % 16384);
        }
        let volatile = !profile.history;
        if existing {
            let present = |name: &str| {
                sql.query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?)",
                    [name],
                    |r| r.get::<_, bool>(0),
                )
            };
            // 0.1.x used only TEMP messages in private mode, before spool.
            // Profiles with the newer withdrawn table must have BOTH tables.
            let spool = present("spool")?;
            ensure!(spool || !present("withdrawn")?, damaged);
            ensure!(present("msgs")? || (volatile && !spool), damaged);
        }
        // A TEMP table hides history in private mode. Its triggers mirror only the
        // encrypted, as yet undelivered outbox in the same SQLite transaction.
        sql.execute_batch("BEGIN IMMEDIATE;
            CREATE TABLE IF NOT EXISTS objects(id TEXT PRIMARY KEY, data BLOB NOT NULL);
            CREATE TABLE IF NOT EXISTS withdrawn(peer BLOB PRIMARY KEY,revision BLOB NOT NULL);
            CREATE TABLE IF NOT EXISTS msgs(peer TEXT,uid TEXT,own INTEGER,stamp INTEGER,rev INTEGER,state INTEGER,token TEXT,data BLOB,UNIQUE(peer,uid,own));
            CREATE INDEX IF NOT EXISTS timeline ON msgs(peer);
            CREATE INDEX IF NOT EXISTS msgidx ON msgs(peer,own,state);
            CREATE TABLE IF NOT EXISTS spool AS SELECT * FROM main.msgs WHERE 0;
            CREATE UNIQUE INDEX IF NOT EXISTS spool_key ON spool(peer,uid,own);")?;
        if volatile {
            sql.execute_batch("INSERT OR REPLACE INTO spool SELECT * FROM main.msgs WHERE own=1 AND state=0;
                DELETE FROM main.msgs WHERE own=1 AND state=0;
                CREATE TEMP TABLE msgs(peer TEXT,uid TEXT,own INTEGER,stamp INTEGER,rev INTEGER,state INTEGER,token TEXT,data BLOB,UNIQUE(peer,uid,own));
                CREATE INDEX temp.timeline ON msgs(peer);
                CREATE INDEX temp.session_idx ON msgs(peer,own,state);
                INSERT INTO temp.msgs SELECT * FROM spool;
                CREATE TEMP TRIGGER unsent_insert AFTER INSERT ON temp.msgs WHEN NEW.own=1 AND NEW.state=0 BEGIN
                    INSERT INTO spool VALUES(NEW.peer,NEW.uid,1,NEW.stamp,NEW.rev,0,NEW.token,NEW.data);
                END;
                CREATE TEMP TRIGGER unsent_update AFTER UPDATE ON temp.msgs WHEN NEW.own=1 BEGIN
                    DELETE FROM spool WHERE peer=OLD.peer AND uid=OLD.uid;
                    INSERT INTO spool SELECT NEW.peer,NEW.uid,1,NEW.stamp,NEW.rev,0,NEW.token,NEW.data WHERE NEW.state=0;
                END;
                CREATE TEMP TRIGGER unsent_delete AFTER DELETE ON temp.msgs WHEN OLD.own=1 BEGIN
                    DELETE FROM spool WHERE peer=OLD.peer AND uid=OLD.uid;
                END;")?;
        } else {
            sql.execute_batch(
                "INSERT OR REPLACE INTO main.msgs SELECT * FROM spool; DELETE FROM spool;",
            )?;
        }
        let db = Self {
            dir: dir.into(),
            keys,
            profile,
            contacts,
            rooms,
            sql,
            _lock: lock,
            reserved: Default::default(),
            volatile,
        };
        db.put("me", &db.profile)?;
        // Persist migration before any network task can observe the operation IDs.
        for id in migrated {
            db.put(&id, &db.contacts[&id])?;
        }
        db.sql.execute_batch("COMMIT;")?;
        // Reconcile a crash between persisting a departure and pruning its queue.
        for (id, room) in &db.rooms {
            if !room.left.is_empty() {
                db.prune_room(id)?;
            }
        }
        let mut q = db.sql.prepare(
            "SELECT 1 FROM main.msgs WHERE token=?1 UNION ALL SELECT 1 FROM spool WHERE token=?1",
        )?;
        for item in fs::read_dir(dir.join("files"))?.flatten() {
            let n = item.file_name().to_string_lossy().to_string();
            if valid_uid(&n) && !q.exists([&n])? {
                let _ = fs::remove_file(item.path());
            }
        }
        drop(q);
        Ok(db)
    }
    pub fn id(&self) -> EndpointId {
        self.keys.secret.public()
    }
    fn put(&self, id: &str, v: &impl Serialize) -> Result<()> {
        self.sql.execute(
            "INSERT OR REPLACE INTO objects VALUES(?,?)",
            params![id, seal(&self.keys.key, id, &serde_json::to_vec(v)?)?],
        )?;
        Ok(())
    }
    pub fn configure(&mut self, p: Profile) -> Result<()> {
        ensure!(
            valid_name(&p.name),
            crate::i18n::t("name_must_be_1_40_characters")
        );
        self.put("me", &p)?;
        self.profile = p;
        Ok(())
    }
    // A cancellation can win a race against the first Offer on another path.
    // Keep a bounded, profile-private watermark outside the 300-contact quota.
    pub fn withdrawn(&self, id: &str, revision: u64, record: bool) -> Result<()> {
        use rusqlite::OptionalExtension;
        let peer = blake3::keyed_hash(&self.keys.key, id.as_bytes());
        let prev = self
            .sql
            .query_row(
                "SELECT revision FROM withdrawn WHERE peer=?",
                [peer.as_bytes().as_slice()],
                |r| r.get::<_, Vec<u8>>(0),
            )
            .optional()?;
        if let Some(data) = prev {
            let last = u64::from_be_bytes(
                open(&self.keys.key, &format!("withdrawn/{id}"), &data)?
                    .as_slice()
                    .try_into()?,
            );
            if record && revision <= last {
                return Ok(());
            }
            ensure!(revision > last, crate::i18n::t("outdated_action"));
        }
        if record {
            let tx = self.sql.unchecked_transaction()?;
            let sealed = seal(
                &self.keys.key,
                &format!("withdrawn/{id}"),
                &revision.to_be_bytes(),
            )?;
            tx.execute(
                "INSERT OR REPLACE INTO withdrawn VALUES(?,?)",
                params![peer.as_bytes().as_slice(), sealed],
            )?;
            tx.execute("DELETE FROM withdrawn WHERE rowid IN (SELECT rowid FROM withdrawn ORDER BY rowid DESC LIMIT -1 OFFSET 256)",[])?;
            tx.commit()?;
        }
        Ok(())
    }
    pub fn set(&mut self, id: &str, c: Contact) -> Result<()> {
        self.remote(id)?;
        ensure!(
            self.contacts.contains_key(id) || self.contacts.len() < 300,
            crate::i18n::t("contact_limit_reached")
        );
        if self.contacts.get(id) != Some(&c) {
            self.put(id, &c)?;
            self.contacts.insert(id.into(), c);
        }
        Ok(())
    }
    pub fn remote(&self, id: &str) -> Result<()> {
        let pk = parse(id)?;
        ensure!(pk != self.id(), crate::i18n::t("this_is_your_own_id"));
        ensure!(
            display(pk) == id,
            crate::i18n::t("full_contact_id_required")
        );
        Ok(())
    }
    pub fn status(&self, id: &str) -> Option<Status> {
        if id == display(self.id()) {
            return None;
        }
        self.contacts.get(id).map(|c| c.status)
    }
    pub fn change(&mut self, id: &str, status: Status) -> Result<()> {
        let mut c = self
            .contacts
            .get(id)
            .context(crate::i18n::t("no_contact"))?
            .clone();
        if c.status == status {
            return Ok(());
        }
        c.sync.advance();
        c.sync.outstanding = !matches!(status, Status::Blocked | Status::Friend);
        if status == Status::Removed {
            c.sync.alias.clear();
            c.sync.route = None;
            c.sync.relay_hint = None;
            c.verified = false;
        }
        c.status = status;
        self.set(id, c)
    }
    pub fn copy_id(&self, contact: Option<&str>) -> Result<String> {
        let Some(id) = contact else {
            return Ok(display(self.id()));
        };
        self.remote(id)?;
        ensure!(
            self.contacts.contains_key(id),
            crate::i18n::t("contact_unavailable")
        );
        Ok(id.to_owned())
    }
    pub fn preview_target(&self, s: &str) -> Result<String> {
        let (key, route, _) = invite::decode(s)?;
        let id = display(key);
        self.remote(&id)?;
        match self.status(&id) {
            Some(Status::Blocked) => bail!(crate::i18n::t("unblock_this_contact_first")),
            Some(Status::Incoming) => Ok(tf!("accept_request", brief(&id))),
            Some(status) if status.consent() && route.is_some() => {
                Ok(tf!("refresh_route", brief(&id)))
            }
            Some(Status::Pending) => bail!(crate::i18n::t("request_queued")),
            Some(status) if status.consent() || status == Status::Rejected => {
                bail!(crate::i18n::t("contact_already_added"))
            }
            _ if route.is_some() => Ok(tf!("signed_invitation", brief(&id))),
            _ => Ok(id),
        }
    }
    #[cfg(any(test, feature = "ui-audit"))]
    pub fn add(&mut self, s: &str) -> Result<String> {
        self.add_with_update(s).map(|(id, _)| id)
    }
    pub(crate) fn add_with_update(
        &mut self,
        s: &str,
    ) -> Result<(String, Option<SignedRouteUpdate>)> {
        let (key, route, via) = invite::decode(s)?;
        let id = display(key);
        ensure!(key != self.id(), crate::i18n::t("this_is_your_own_id"));
        let update = route
            .as_ref()
            .filter(|_| self.status(&id).is_some_and(Status::pending))
            .map(|r| (key, r.clone(), via));
        let mut contact = self.contacts.get(&id).cloned().unwrap_or_else(|| Contact {
            name: id[..17].into(),
            status: Status::Pending,
            avatar: String::new(),
            verified: false,
            sync: SyncState::default(),
        });
        if !contact.sync.op.is_empty() {
            ensure!(
                contact.status != Status::Blocked,
                crate::i18n::t("unblock_this_contact_first_2")
            );
            match contact.status {
                Status::Incoming => {
                    contact.status = Status::Accepting;
                    contact.sync.advance();
                }
                Status::Removed | Status::Cancelled | Status::Declined => {
                    contact.status = Status::Pending;
                    contact.sync.advance();
                }
                _ => ensure!(
                    route.is_some(),
                    crate::i18n::t("contact_already_added_open_the_chat")
                ),
            }
        } else {
            contact.sync.advance();
        }
        if let Some(r) = route {
            contact.sync.relay_hint = (via != 0).then_some((via, r.until));
            contact.sync.route = Some(r);
        }
        self.set(&id, contact)?;
        Ok((id, update))
    }
    pub fn count(&self, id: &str, own: bool, state: u8) -> Result<usize> {
        Ok(self
            .sql
            .prepare_cached("SELECT count(*) FROM msgs WHERE peer=? AND own=? AND state=?")?
            .query_row(params![id, own, state], |r| r.get::<_, i64>(0))? as usize)
    }
    pub fn query(
        &self,
        id: &str,
        condition: &str,
        limit: usize,
        needle: &str,
    ) -> Result<Vec<Entry>> {
        self.query_match(id, condition, limit, needle, |_| true)
    }
    fn query_match(
        &self,
        id: &str,
        condition: &str,
        limit: usize,
        needle: &str,
        accept: impl Fn(&Body) -> bool,
    ) -> Result<Vec<Entry>> {
        let mut s = self.sql.prepare_cached(&format!(
            "SELECT uid,own,stamp,rev,state,token,data,rowid FROM msgs WHERE peer=? AND {condition}"
        ))?;
        let mut rows = s.query([id])?;
        let mut res = Vec::new();
        let needle = needle.to_lowercase();
        while let Some(row) = rows.next()? {
            let own: bool = row.get(1)?;
            let uid: String = row.get(0)?;
            let rev: u32 = row.get(3)?;
            let aad = format!("{id}:{own}:{uid}:{rev}");
            let body: Body =
                serde_json::from_slice(&open(&self.keys.key, &aad, &row.get::<_, Vec<u8>>(6)?)?)?;
            if accept(&body)
                && (needle.is_empty() || body.summary().to_lowercase().contains(&needle))
            {
                let token: String = row.get(5)?;
                ensure!(
                    token.is_empty() || valid_uid(&token),
                    crate::i18n::t("invalid_attachment_reference")
                );
                res.push(Entry {
                    rowid: row.get(7)?,
                    body,
                    own,
                    stamp: row.get(2)?,
                    state: row.get(4)?,
                    token,
                });
                if res.len() >= limit {
                    break;
                }
            }
        }
        Ok(res)
    }
    pub fn get(&self, id: &str, uid: &str, own: bool) -> Result<Option<Entry>> {
        ensure!(valid_uid(uid), crate::i18n::t("invalid_message"));
        Ok(self
            .query(id, &format!("uid='{uid}' AND own={}", own as i32), 1, "")?
            .pop())
    }
    pub fn history(&self, id: &str, limit: usize, needle: &str) -> Result<Vec<Entry>> {
        self.history_before(id, None, limit, needle)
    }
    pub fn history_before(
        &self,
        id: &str,
        before: Option<i64>,
        limit: usize,
        needle: &str,
    ) -> Result<Vec<Entry>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let condition = before.map_or_else(
            || "1 ORDER BY rowid DESC".into(),
            |cursor| format!("rowid<{cursor} ORDER BY rowid DESC"),
        );
        let mut rows = self.query(id, &condition, limit, needle)?;
        rows.reverse();
        Ok(rows)
    }
    pub fn next(&self, id: &str) -> Result<Option<Entry>> {
        Ok(self
            .query(
                id,
                // Two index probes avoid scanning the entire chat for every empty poll.
                "rowid=(SELECT min(n) FROM (
                 SELECT min(rowid) n FROM msgs WHERE peer=?1 AND own=1 AND state=0
                 UNION ALL SELECT min(rowid) FROM msgs WHERE peer=?1 AND own=0 AND state=1))",
                1,
                "",
            )?
            .pop())
    }
    pub fn record(&self, id: &str, b: &Body, own: bool, token: &str) -> Result<bool> {
        if let Some(r) = self.rooms.get(id) {
            let me = display(self.id());
            ensure!(own && r.active(&me), crate::i18n::t("join_the_group"));
            let mut body = b.clone();
            body.room = id.into();
            body.author = me.clone();
            body.targets = r
                .members
                .iter()
                .filter(|k| **k != me && self.room_access(id, k))
                .cloned()
                .collect();
            ensure!(
                !body.targets.is_empty(),
                crate::i18n::t("wait_for_your_friends_to_join")
            );
            return self.record_at(id, &body, own, token, chrono::Utc::now().timestamp());
        }
        self.record_at(id, b, own, token, chrono::Utc::now().timestamp())
    }
    pub fn record_at(
        &self,
        id: &str,
        b: &Body,
        own: bool,
        token: &str,
        stamp: i64,
    ) -> Result<bool> {
        ensure!(
            (b.room.is_empty()
                && self.status(id) == Some(Status::Friend)
                && b.author.is_empty()
                && b.targets.is_empty())
                || (b.room == id
                    && self
                        .rooms
                        .get(id)
                        .is_some_and(|r| r.active(&display(self.id())) && r.active(&b.author))),
            crate::i18n::t("add_this_person_to_your_contacts")
        );
        b.check()?;
        let old = self.get(id, &b.uid, own)?;
        if let Some(ref e) = old {
            if e.body.rev >= b.rev || e.body.deleted {
                return Ok(false);
            }
            ensure!(
                b.deleted || (b.file.is_empty() && e.body.file.is_empty()),
                crate::i18n::t("cannot_edit_a_file")
            );
        } else if own {
            ensure!(self.count(id, true, 0)? < 256, crate::i18n::t("queue_full"))
        }
        let aad = format!("{id}:{own}:{}:{}", b.uid, b.rev);
        let data = seal(&self.keys.key, &aad, &serde_json::to_vec(b)?)?;
        ensure!(
            self.sql
                .query_row("PRAGMA page_count", [], |r| r.get::<_, i64>(0))?
                < 131072
                || b.deleted,
            crate::i18n::t("database_limit_reached")
        );
        let clock = chrono::Utc::now().timestamp();
        let now = if (946684800..=clock + 300).contains(&stamp) {
            stamp
        } else {
            clock
        };
        self.sql.execute("INSERT INTO msgs VALUES(?,?,?,?,?,0,?,?) ON CONFLICT(peer,uid,own) DO UPDATE SET data=excluded.data,state=0,rev=excluded.rev,token=excluded.token",params![id,b.uid,own,now,b.rev,token,data])?;
        if let Some(e) = old
            && valid_uid(&e.token)
        {
            let _ = fs::remove_file(self.file(&e.token));
        }
        Ok(true)
    }
    pub fn read(&self, id: &str) -> Result<usize> {
        Ok(self.sql.execute(
            "UPDATE msgs SET state=1 WHERE peer=? AND own=0 AND state=0",
            [id],
        )?)
    }
    pub fn ack(&self, id: &str, uid: &str, rev: u32, own: bool, state: u8) -> Result<bool> {
        Ok(self.sql.execute(
            "UPDATE msgs SET state=? WHERE peer=? AND uid=? AND rev=? AND own=? AND state<?",
            params![state, id, uid, rev, own, state],
        )? > 0)
    }
    pub fn file(&self, token: &str) -> PathBuf {
        self.dir.join("files").join(token)
    }
    // Serialized by the database mutex. Concurrent transfers must see
    // one another's reservations even before the first chunk reaches disk.
    pub fn reserve(&self, size: u64) -> Result<Reservation> {
        ensure!(
            size <= MAX_FILE,
            crate::i18n::t("attachment_limit_exceeded")
        );
        let bytes = stored_size(size).max(4096);
        let pending = self.reserved.load(Relaxed).saturating_add(bytes);
        ensure!(
            fs2::available_space(&self.dir)? >= pending.saturating_add(32 * 1024 * 1024),
            crate::i18n::t("insufficient_free_space")
        );
        let mut used = self
            .dir
            .join("peertalk.db")
            .metadata()?
            .len()
            .saturating_add(pending);
        for item in fs::read_dir(self.dir.join("files"))? {
            used = used.saturating_add(item?.metadata()?.len().max(4096));
        }
        ensure!(
            used <= 1024 * 1024 * 1024,
            crate::i18n::t("1_gb_storage_limit_free_up")
        );
        self.reserved.fetch_add(bytes, Relaxed);
        Ok(Reservation(self.reserved.clone(), bytes))
    }
    pub fn cancel_attachment(&self, id: &str, uid: &str) -> Result<()> {
        let e = self
            .get(id, uid, true)?
            .context(crate::i18n::t("attachment_already_deleted"))?;
        ensure!(
            e.state == 0 && !e.body.file.is_empty() && valid_uid(&e.token),
            crate::i18n::t("transfer_already_complete")
        );
        ensure!(
            self.sql.execute(
                "DELETE FROM msgs WHERE peer=? AND uid=? AND own=1 AND state=0",
                params![id, uid]
            )? == 1,
            crate::i18n::t("cannot_cancel_transfer")
        );
        let _ = fs::remove_file(self.file(&e.token));
        Ok(())
    }
    pub fn prepare_file(&self, name: String, voice: bool, size: u64) -> Result<Attachment> {
        let body = Body {
            file: name,
            voice,
            size,
            ..Body::new(String::new())
        };
        body.check()?;
        let reservation = self.reserve(size)?;
        let token = uid();
        let path = self.file(&token);
        let file = fs::File::create_new(&path)?;
        Ok(Attachment {
            path,
            body,
            token,
            file: Some(file),
            key: self.keys.key.clone(),
            committed: false,
            _reservation: reservation,
        })
    }
    pub fn attach(
        &self,
        id: &str,
        name: String,
        voice: bool,
        size: u64,
        r: impl Read,
    ) -> Result<()> {
        let mut pending = self.prepare_file(name, voice, size)?;
        pending.write(r)?;
        pending.commit(self, id)
    }
    pub fn extract(&self, e: &Entry, mut w: impl Write) -> Result<()> {
        ensure!(
            valid_uid(&e.token),
            crate::i18n::t("attachment_unavailable")
        );
        let mut f = fs::File::open(self.file(&e.token))?;
        ensure!(
            e.body.size <= MAX_FILE && f.metadata()?.len() == stored_size(e.body.size),
            crate::i18n::t("invalid_attachment_size")
        );
        let mut left = e.body.size;
        let mut buffer = vec![0; left.min(CHUNK as u64) as usize + 40];
        while left > 0 {
            let n = left.min(CHUNK as u64);
            let data = &mut buffer[..n as usize + 40];
            f.read_exact(data)?;
            w.write_all(&open(&self.keys.key, &format!("{}:{left}", e.token), data)?)?;
            left -= n
        }
        Ok(())
    }
    pub fn clear(&self, id: &str) -> Result<()> {
        let mut s = self.sql.prepare("SELECT token FROM msgs WHERE peer=?")?;
        let tokens = s
            .query_map([id], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        self.sql.execute("DELETE FROM msgs WHERE peer=?", [id])?;
        for t in tokens {
            if valid_uid(&t) {
                let _ = fs::remove_file(self.file(&t));
            }
        }
        Ok(())
    }
}
impl Drop for Db {
    fn drop(&mut self) {
        if self.volatile
            && let Ok(mut stmt) = self
                .sql
                .prepare("SELECT token FROM temp.msgs WHERE token!='' AND (own=0 OR state>0)")
            && let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0))
        {
            for token in rows.flatten().filter(|t| valid_uid(t)) {
                let _ = fs::remove_file(self.file(&token));
            }
        }
    }
}

pub struct Reservation(Arc<AtomicU64>, u64);
impl Drop for Reservation {
    fn drop(&mut self) {
        self.0.fetch_sub(self.1, Relaxed);
    }
}
// Encrypt large attachments without holding the contact/history database lock.
pub struct Attachment {
    path: PathBuf,
    body: Body,
    token: String,
    file: Option<fs::File>,
    key: zeroize::Zeroizing<[u8; 32]>,
    committed: bool,
    _reservation: Reservation,
}
impl Attachment {
    pub fn write(&mut self, mut input: impl Read) -> Result<()> {
        let f = self
            .file
            .as_mut()
            .context(crate::i18n::t("file_already_prepared"))?;
        let mut left = self.body.size;
        while left > 0 {
            let n = left.min(CHUNK as u64);
            let mut data = vec![0; n as usize];
            input.read_exact(&mut data)?;
            f.write_all(&seal(&self.key, &format!("{}:{left}", self.token), &data)?)?;
            left -= n;
        }
        f.sync_all()?;
        drop(self.file.take());
        Ok(())
    }
    pub fn commit(mut self, db: &Db, id: &str) -> Result<()> {
        ensure!(
            self.file.is_none(),
            crate::i18n::t("attachment_is_not_ready_yet")
        );
        self.committed = db.record(id, &self.body, true, &self.token)?;
        ensure!(self.committed, crate::i18n::t("file_already_added"));
        Ok(())
    }
}
impl Drop for Attachment {
    fn drop(&mut self) {
        if !self.committed {
            drop(self.file.take());
            let _ = fs::remove_file(&self.path);
        }
    }
}
