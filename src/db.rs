#[path = "room.rs"]
mod room;
use crate::vault::*;
use anyhow::{Context, Result, bail, ensure};
use iroh::EndpointId;
pub use room::*;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};
pub const CHUNK: usize = 65536;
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
    pub tcp_port: u16,
    pub relay: String,
    pub discovery: String,
    pub lan: bool,
}
impl Default for Profile {
    fn default() -> Self {
        Self {
            name: "Мой профиль".into(),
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
            "Сообщение удалено".into()
        } else if self.voice {
            "Голосовое сообщение".into()
        } else if !self.file.is_empty() {
            format!("Файл · {}", self.file)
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
            "Предел размера сообщения или файла"
        );
        ensure!(
            self.file.chars().count() <= 180
                && !self
                    .file
                    .contains(['\\', '/', ':', '<', '>', '|', '?', '*', '"'])
                && safe_label(&self.file),
            "Недопустимое имя файла"
        );
        ensure!(!self.voice || self.file == "voice.ptv", "Неверное аудио");
        ensure!(!self.file.is_empty() || self.size == 0, "Файл без имени");
        ensure!(
            !self.deleted
                || (self.text.is_empty() && self.file.is_empty() && self.quote.is_empty()),
            "Неверный формат удаления"
        );
        ensure!(
            self.deleted || !self.text.trim().is_empty() || !self.file.is_empty(),
            "Пустое сообщение"
        );
        ensure!(
            self.file.is_empty() || (self.rev == 0 && self.text.is_empty()),
            "Нельзя менять вложение"
        );
        Ok(())
    }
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
    volatile: bool,
}
#[path = "profiles.rs"]
pub mod profiles;
impl Db {
    pub fn load(dir: &Path) -> Result<Self> {
        fs::create_dir_all(dir.join("files"))?;
        let lock = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(dir.join("lock"))?;
        fs2::FileExt::try_lock_exclusive(&lock)
            .context("Этот профиль уже открыт. Проверьте значок PeerTalk в трее.")?;
        let keys = Keys::load(dir)?;
        let sql = Connection::open(dir.join("peertalk.db"))?;
        sql.execute_batch(
            "PRAGMA secure_delete=ON; PRAGMA trusted_schema=OFF; PRAGMA temp_store=MEMORY; PRAGMA cache_size=-768;
   CREATE TABLE IF NOT EXISTS objects(id TEXT PRIMARY KEY, data BLOB NOT NULL);",
        )?;
        let mut rooms = BTreeMap::new();
        let mut contacts = BTreeMap::new();
        let mut profile = Profile::default();
        {
            let mut s = sql.prepare("SELECT id,data FROM objects")?;
            let mut rows = s.query([])?;
            while let Some(row) = rows.next()? {
                let id: String = row.get(0)?;
                let data = open(&keys.key, &id, &row.get::<_, Vec<u8>>(1)?)?;
                if id == "me" {
                    profile = serde_json::from_slice(&data)?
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
        }
        if profile.tcp_port < 1024 {
            profile.tcp_port = 49152 + (u16::from_le_bytes(random()) % 16384);
        }
        let volatile = !profile.history;
        // A TEMP table hides history in private mode. Its triggers mirror only the
        // encrypted, as yet undelivered outbox in the same SQLite transaction.
        sql.execute_batch("BEGIN IMMEDIATE;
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
        sql.execute_batch("COMMIT;")?;
        let db = Self {
            dir: dir.into(),
            keys,
            profile,
            contacts,
            rooms,
            sql,
            _lock: lock,
            volatile,
        };
        db.put("me", &db.profile)?;
        // Persist migration before any network task can observe the operation IDs.
        for (id, c) in &db.contacts {
            if c.sync.remote.is_empty() {
                db.put(id, c)?;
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
            "Имя должно содержать от 1 до 40 символов"
        );
        self.put("me", &p)?;
        self.profile = p;
        Ok(())
    }
    pub fn set(&mut self, id: &str, c: Contact) -> Result<()> {
        self.remote(id)?;
        ensure!(
            self.contacts.contains_key(id) || self.contacts.len() < 300,
            "Достигнут лимит контактов"
        );
        if self.contacts.get(id) != Some(&c) {
            self.put(id, &c)?;
            self.contacts.insert(id.into(), c);
        }
        Ok(())
    }
    pub fn remote(&self, id: &str) -> Result<()> {
        let pk = parse(id)?;
        ensure!(pk != self.id(), "Это ваш ID");
        ensure!(display(pk) == id, "Нужен полный ID контакта");
        Ok(())
    }
    pub fn status(&self, id: &str) -> Option<Status> {
        if id == display(self.id()) {
            return None;
        }
        self.contacts.get(id).map(|c| c.status)
    }
    pub fn change(&mut self, id: &str, status: Status) -> Result<()> {
        let mut c = self.contacts.get(id).context("Нет контакта")?.clone();
        if c.status == status {
            return Ok(());
        }
        c.sync.advance();
        c.sync.outstanding = !matches!(status, Status::Blocked | Status::Friend);
        if status == Status::Removed {
            c.sync.alias.clear();
            c.sync.route = None;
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
        ensure!(self.contacts.contains_key(id), "Контакт недоступен");
        Ok(id.to_owned())
    }
    pub fn preview_target(&self, s: &str) -> Result<String> {
        let (key, route) = decode_target(s)?;
        let id = display(key);
        self.remote(&id)?;
        match self.status(&id) {
            Some(Status::Blocked) => bail!("Сначала разблокируйте контакт"),
            Some(Status::Incoming) => Ok(format!("Подтвердить запрос · {}", brief(&id))),
            Some(status) if status.consent() && route.is_some() => {
                Ok(format!("Обновить маршрут · {}", brief(&id)))
            }
            Some(Status::Pending) => bail!("Запрос в очереди"),
            Some(status) if status.consent() || status == Status::Rejected => {
                bail!("Контакт уже добавлен")
            }
            _ if route.is_some() => Ok(format!("Подписанное приглашение · {}", brief(&id))),
            _ => Ok(id),
        }
    }
    pub fn add(&mut self, s: &str) -> Result<String> {
        let (key, route) = decode_target(s)?;
        let id = display(key);
        ensure!(key != self.id(), "Это ваш ID");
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
                "Сначала разблокируйте контакт."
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
                    "Контакт уже добавлен. Откройте его или вставьте свежее приглашение."
                ),
            }
        } else {
            contact.sync.advance();
        }
        if let Some(r) = route {
            contact.sync.route = Some(r);
        }
        self.set(&id, contact)?;
        Ok(id)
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
            "SELECT uid,own,stamp,rev,state,token,data FROM msgs WHERE peer=? AND {condition}"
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
                res.push(Entry {
                    body,
                    own,
                    stamp: row.get(2)?,
                    state: row.get(4)?,
                    token: row.get(5)?,
                });
                if res.len() >= limit {
                    break;
                }
            }
        }
        Ok(res)
    }
    pub fn get(&self, id: &str, uid: &str, own: bool) -> Result<Option<Entry>> {
        ensure!(valid_uid(uid), "Неверное сообщение");
        Ok(self
            .query(id, &format!("uid='{uid}' AND own={}", own as i32), 1, "")?
            .pop())
    }
    pub fn history(&self, id: &str, limit: usize, needle: &str) -> Result<Vec<Entry>> {
        let mut rows = self.query(id, "1 ORDER BY rowid DESC", limit, needle)?;
        rows.reverse();
        Ok(rows)
    }
    pub fn next(&self, id: &str) -> Result<Option<Entry>> {
        Ok(self
            .query(
                id,
                "((own=1 AND state=0) OR (own=0 AND state=1)) ORDER BY rowid",
                1,
                "",
            )?
            .pop())
    }
    pub fn record(&self, id: &str, b: &Body, own: bool, token: &str) -> Result<bool> {
        if let Some(r) = self.rooms.get(id) {
            let me = display(self.id());
            ensure!(own && r.active(&me), "Вступите в группу");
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
                "Дождитесь вступления друзей в группу."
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
            "Сначала добавьте собеседника в контакты"
        );
        b.check()?;
        let old = self.get(id, &b.uid, own)?;
        if let Some(ref e) = old {
            if e.body.rev >= b.rev || e.body.deleted {
                return Ok(false);
            }
            ensure!(
                b.deleted || (b.file.is_empty() && e.body.file.is_empty()),
                "Нельзя изменить файл"
            );
        } else if own {
            ensure!(self.count(id, true, 0)? < 256, "Очередь заполнена")
        }
        let aad = format!("{id}:{own}:{}:{}", b.uid, b.rev);
        let data = seal(&self.keys.key, &aad, &serde_json::to_vec(b)?)?;
        ensure!(
            self.sql
                .query_row("PRAGMA page_count", [], |r| r.get::<_, i64>(0))?
                < 131072
                || b.deleted,
            "База достигла лимита"
        );
        let clock = chrono::Utc::now().timestamp();
        let now = if (946684800..=clock + 300).contains(&stamp) {
            stamp
        } else {
            clock
        };
        self.sql.execute("INSERT INTO msgs VALUES(?,?,?,?,?,0,?,?) ON CONFLICT(peer,uid,own) DO UPDATE SET data=excluded.data,state=0,rev=excluded.rev,token=excluded.token",params![id,b.uid,own,now,b.rev,token,data])?;
        if let Some(e) = old
            && !e.token.is_empty()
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
    pub fn available(&self, size: u64) -> Result<bool> {
        let used: Option<i64> = self
            .sql
            .query_row("SELECT sum(length(data)) FROM msgs", [], |r| r.get(0))
            .optional()?
            .flatten();
        let mut sum = used.unwrap_or(0) as u64 + size;
        for f in fs::read_dir(self.dir.join("files"))?.flatten() {
            sum += f.metadata()?.len();
        }
        Ok(sum < 1024 * 1024 * 1024)
    }
    pub fn cancel_attachment(&self, id: &str, uid: &str) -> Result<()> {
        let e = self.get(id, uid, true)?.context("Вложение уже удалено.")?;
        ensure!(
            e.state == 0 && !e.body.file.is_empty() && valid_uid(&e.token),
            "Передача уже завершена."
        );
        ensure!(
            self.sql.execute(
                "DELETE FROM msgs WHERE peer=? AND uid=? AND own=1 AND state=0",
                params![id, uid]
            )? == 1,
            "Не удалось отменить передачу."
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
        ensure!(
            self.available(size)?,
            "Лимит хранилища 1 ГБ. Освободите место и повторите отправку."
        );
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
        ensure!(valid_uid(&e.token), "Вложение недоступно");
        let mut f = fs::File::open(self.file(&e.token))?;
        let mut left = e.body.size;
        while left > 0 {
            let n = left.min(CHUNK as u64);
            let mut data = vec![0; n as usize + 40];
            f.read_exact(&mut data)?;
            w.write_all(&open(
                &self.keys.key,
                &format!("{}:{left}", e.token),
                &data,
            )?)?;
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

// Encrypt large attachments without holding the contact/history database lock.
pub struct Attachment {
    path: PathBuf,
    body: Body,
    token: String,
    file: Option<fs::File>,
    key: zeroize::Zeroizing<[u8; 32]>,
    committed: bool,
}
impl Attachment {
    pub fn write(&mut self, mut input: impl Read) -> Result<()> {
        let f = self.file.as_mut().context("Файл уже подготовлен")?;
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
        ensure!(self.file.is_none(), "Вложение ещё не готово");
        self.committed = db.record(id, &self.body, true, &self.token)?;
        ensure!(self.committed, "Файл уже добавлен");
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
