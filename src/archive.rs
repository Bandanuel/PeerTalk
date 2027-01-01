//! Desktop transfer. Fixed schema, bounded authenticated records, no imported SQL.
use super::*;
use rusqlite::{
    OpenFlags,
    backup::{Backup as Snapshot, StepResult},
};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

const MAGIC: &[u8; 6] = b"PTBK02";
const MAX_RECORD: usize = 2 * 1024 * 1024;
fn invalid() -> &'static str {
    crate::i18n::t("invalid_backup_format")
}
#[derive(Serialize, Deserialize)]
enum Row {
    Object(String, Vec<u8>),
    Withdrawn(Vec<u8>, Vec<u8>),
    Message(String, String, bool, i64, u32, u8, String, Vec<u8>),
    End,
}
struct Codec {
    key: Zeroizing<[u8; 32]>,
    index: u64,
}
impl Codec {
    fn new(pass: &str, salt: &[u8; 16]) -> Result<Self> {
        ensure!(
            pass.chars().count() >= 12,
            crate::i18n::t("use_at_least_12_characters_for")
        );
        Ok(Self {
            key: derive(pass, salt)?,
            index: 0,
        })
    }
    fn label(&mut self) -> String {
        self.index += 1;
        format!("PTBK02:{}", self.index)
    }
    fn send(&mut self, out: &mut fs::File, data: &[u8]) -> Result<()> {
        ensure!(data.len() <= MAX_RECORD, invalid());
        let aad = self.label();
        let frame = seal(&self.key, &aad, data)?;
        out.write_all(&(frame.len() as u32).to_le_bytes())?;
        out.write_all(&frame)?;
        Ok(())
    }
    fn receive(&mut self, input: &mut fs::File, max: usize) -> Result<Zeroizing<Vec<u8>>> {
        let mut len = [0; 4];
        input.read_exact(&mut len)?;
        let n = u32::from_le_bytes(len) as usize;
        ensure!((40..=40 + max).contains(&n), invalid());
        let mut bytes = vec![0; n];
        input.read_exact(&mut bytes)?;
        let aad = self.label();
        Ok(Zeroizing::new(open(&self.key, &aad, &bytes)?))
    }
}
fn snapshot(dir: &Path) -> Result<Connection> {
    let src =
        Connection::open_with_flags(dir.join("peertalk.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    // SQLite's private temporary database contains the existing encrypted rows.
    let mut dst = Connection::open("")?;
    let copy = Snapshot::new(&src, &mut dst)?;
    let start = Instant::now();
    loop {
        ensure!(
            start.elapsed() < Duration::from_secs(90),
            crate::i18n::t("cannot_write_backup_check_free_space")
        );
        match copy.step(128)? {
            StepResult::Done => break,
            StepResult::More => std::thread::yield_now(),
            _ => std::thread::sleep(Duration::from_millis(25)),
        }
    }
    drop(copy);
    Ok(dst)
}
fn message(key: &[u8; 32], row: &Row) -> Result<Body> {
    let Row::Message(peer, id, own, _, rev, state, token, data) = row else {
        bail!(invalid())
    };
    ensure!(
        valid_uid(id) && *state <= 3 && (token.is_empty() || valid_uid(token)),
        invalid()
    );
    let body: Body =
        serde_json::from_slice(&open(key, &format!("{peer}:{own}:{id}:{rev}"), data)?)?;
    ensure!(body.uid == *id && body.rev == *rev, invalid());
    body.check()?;
    Ok(body)
}
pub fn save(path: &Path, pass: &str, dir: &Path, seed: &[u8; 32], key: &[u8; 32]) -> Result<()> {
    let salt = random::<16>();
    let mut codec = Codec::new(pass, &salt)?;
    let snapshot = snapshot(dir)?;
    let mut out = fs::File::create_new(path).context(crate::i18n::t("choose_a_new_file_name"))?;
    let result = (|| -> Result<()> {
        out.write_all(MAGIC)?;
        out.write_all(&salt)?;
        codec.send(&mut out, seed)?;
        codec.send(&mut out, key)?;
        let mut stmt = snapshot.prepare("SELECT id,data FROM objects")?;
        let mut rows = stmt.query([])?;
        let mut profile = false;
        while let Some(r) = rows.next()? {
            let id: String = r.get(0)?;
            let data: Vec<u8> = r.get(1)?;
            let clear = Zeroizing::new(open(key, &id, &data)?);
            if id == "me" {
                profile = true;
                ensure!(
                    serde_json::from_slice::<Profile>(&clear)?.history,
                    crate::i18n::t("archive_history")
                );
            }
            codec.send(&mut out, &serde_json::to_vec(&Row::Object(id, data))?)?;
        }
        ensure!(
            profile
                && snapshot.query_row("SELECT count(*) FROM spool", [], |r| r.get::<_, i64>(0))?
                    == 0,
            invalid()
        );
        let mut stmt = snapshot.prepare("SELECT peer,revision FROM withdrawn")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            codec.send(
                &mut out,
                &serde_json::to_vec(&Row::Withdrawn(r.get(0)?, r.get(1)?))?,
            )?;
        }
        let mut stmt = snapshot
            .prepare("SELECT peer,uid,own,stamp,rev,state,token,data FROM msgs ORDER BY rowid")?;
        let mut rows = stmt.query([])?;
        let mut buf = vec![0; CHUNK + 40];
        while let Some(r) = rows.next()? {
            let row = Row::Message(
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
            );
            let body = message(key, &row)?;
            codec.send(&mut out, &serde_json::to_vec(&row)?)?;
            if let Row::Message(_, _, _, _, _, _, token, _) = row
                && !token.is_empty()
            {
                let path = dir.join("files").join(&token);
                ensure!(path.symlink_metadata()?.is_file(), invalid());
                let mut file = fs::File::open(path)?;
                ensure!(file.metadata()?.len() == stored_size(body.size), invalid());
                let mut left = body.size;
                while left > 0 {
                    let n = left.min(CHUNK as u64);
                    let part = &mut buf[..n as usize + 40];
                    file.read_exact(part)?;
                    open(key, &format!("{token}:{left}"), part)?;
                    codec.send(&mut out, part)?;
                    left -= n;
                }
            }
        }
        codec.send(&mut out, &serde_json::to_vec(&Row::End)?)?;
        out.sync_all()?;
        Ok(())
    })();
    drop(out);
    if result.is_err() {
        let _ = fs::remove_file(path);
    }
    result
}

pub enum Pending {
    Identity(Backup),
    Full(Staged),
}
pub struct Staged(Option<PathBuf>);
impl Drop for Staged {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = fs::remove_dir_all(path);
        }
    }
}
impl Pending {
    pub fn commit(&mut self, root: &Path) -> Result<()> {
        match self {
            Self::Identity(b) => profiles::create(root, Some(b)),
            Self::Full(stage) => {
                let tag = uid();
                let dest = root.join(&tag);
                ensure!(!dest.try_exists()?, invalid());
                fs::rename(stage.0.as_ref().context(invalid())?, &dest)?;
                stage.0 = Some(dest);
                profiles::activate(root, &tag)?;
                stage.0 = None;
                Ok(())
            }
        }
    }
}
pub fn prepare(root: &Path, path: &Path, pass: &str) -> Result<Pending> {
    let mut input = fs::File::open(path)?;
    let mut magic = [0; 6];
    input.read_exact(&mut magic)?;
    if &magic == b"PTBK01" {
        let mut bytes = magic.to_vec();
        input.take(100000).read_to_end(&mut bytes)?;
        let b = Backup::import(&bytes, pass)?;
        ensure!(
            valid_name(&b.name)
                && (b.avatar.is_empty()
                    || data_encoding::BASE64.decode(b.avatar.as_bytes())?.len() == 12288),
            crate::i18n::t("invalid_profile_format")
        );
        return Ok(Pending::Identity(b));
    }
    ensure!(&magic == MAGIC, invalid());
    let mut salt = [0; 16];
    input.read_exact(&mut salt)?;
    let mut codec = Codec::new(pass, &salt)?;
    let seed = codec.receive(&mut input, 32)?;
    let key = codec.receive(&mut input, 32)?;
    let key: &[u8; 32] = key.as_slice().try_into()?;
    let dir = root.join(format!(".restore-{}", uid()));
    fs::create_dir(&dir)?;
    let guard = Staged(Some(dir.clone()));
    Keys::create_with(&dir, seed.as_slice().try_into()?, key)?;
    let mut db = Db::open_profile(&dir, true)?;
    let tx = db.sql.transaction()?;
    tx.execute("DELETE FROM objects", [])?;
    let mut profile = false;
    loop {
        let data = codec.receive(&mut input, MAX_RECORD)?;
        let row: Row = serde_json::from_slice(&data)?;
        match &row {
            Row::End => break,
            Row::Object(id, bytes) => {
                let clear = Zeroizing::new(open(key, id, bytes)?);
                if id == "me" {
                    ensure!(
                        serde_json::from_slice::<Profile>(&clear)?.history,
                        invalid()
                    );
                    profile = true;
                }
                tx.execute("INSERT INTO objects VALUES(?,?)", params![id, bytes])?;
            }
            Row::Withdrawn(peer, revision) => {
                tx.execute("INSERT INTO withdrawn VALUES(?,?)", params![peer, revision])?;
            }
            Row::Message(peer, id, own, stamp, rev, state, token, bytes) => {
                let body = message(key, &row)?;
                if !token.is_empty() {
                    let mut file = fs::File::create_new(dir.join("files").join(token))?;
                    let mut left = body.size;
                    while left > 0 {
                        let n = left.min(CHUNK as u64);
                        let chunk = codec.receive(&mut input, n as usize + 40)?;
                        ensure!(chunk.len() == n as usize + 40, invalid());
                        open(key, &format!("{token}:{left}"), &chunk)?;
                        file.write_all(&chunk)?;
                        left -= n;
                    }
                    file.sync_all()?;
                }
                tx.execute(
                    "INSERT INTO msgs VALUES(?,?,?,?,?,?,?,?)",
                    params![peer, id, own, stamp, rev, state, token, bytes],
                )?;
            }
        }
    }
    ensure!(profile && input.read(&mut [0])? == 0, invalid());
    tx.commit()?;
    drop(db);
    drop(Db::load(&dir)?);
    Ok(Pending::Full(guard))
}
