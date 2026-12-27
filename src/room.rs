//! Membership is granted by the owner and confirmed independently on every
//! authenticated edge. A roster alone cannot consent on another user's behalf.
use super::*;
use std::collections::{BTreeSet, HashSet};

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Room {
    pub name: String,
    pub avatar: String,
    pub owner: String,
    pub revision: u64,
    pub members: BTreeSet<String>,
    pub joined: BTreeSet<String>,
    pub left: BTreeSet<String>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Roster {
    pub id: String,
    pub revision: u64,
    pub state: u8,
    pub description: Option<(String, String, BTreeSet<String>)>,
}
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ChatPrefs {
    pub pinned: bool,
    pub quiet: bool,
    pub volume: Option<u16>,
}
impl Room {
    pub fn active(&self, id: &str) -> bool {
        self.members.contains(id) && self.joined.contains(id) && !self.left.contains(id)
    }
    pub fn roster(&self, id: &str, me: &str, details: bool) -> Roster {
        Roster {
            id: id.into(),
            revision: self.revision,
            state: if self.left.contains(me) {
                2
            } else {
                self.active(me) as u8
            },
            description: (self.owner == me && details)
                .then(|| (self.name.clone(), self.avatar.clone(), self.members.clone())),
        }
    }
}
impl Db {
    pub fn label(&self, id: &str) -> String {
        if let Some(r) = self.rooms.get(id) {
            return r.name.clone();
        }
        if let Some(x) = self.contacts.get(id) {
            return if x.sync.alias.is_empty() {
                x.name.clone()
            } else {
                x.sync.alias.clone()
            };
        }
        if display(self.id()) == id {
            return self.profile.name.clone();
        }
        short(id, 14)
    }
    pub fn quiet(&self, id: &str) -> bool {
        self.profile.presence != 0 || self.profile.prefs.get(id).is_some_and(|v| v.quiet)
    }
    pub fn write_room(&mut self, id: &str, r: Room) -> Result<()> {
        ensure!(
            self.rooms.contains_key(id) || self.rooms.len() < 48,
            crate::i18n::t("group_limit")
        );
        self.put(id, &r)?;
        self.rooms.insert(id.into(), r);
        Ok(())
    }
    pub fn new_room(&mut self, name: String, avatar: String, peers: Vec<String>) -> Result<String> {
        ensure!(
            valid_name(&name) && !peers.is_empty(),
            crate::i18n::t("enter_a_name_and_select_friends")
        );
        let me = display(self.id());
        let id = format!("g-{}", uid());
        let mut r = Room {
            name,
            avatar,
            owner: me.clone(),
            revision: 1,
            ..Default::default()
        };
        r.joined.insert(me.clone());
        r.members.insert(me);
        for p in peers {
            ensure!(
                self.status(&p) == Some(Status::Friend),
                crate::i18n::t("choose_a_confirmed_contact")
            );
            r.members.insert(p);
        }
        ensure!(r.members.len() <= 8, crate::i18n::t("up_to_eight_members"));
        self.write_room(&id, r)?;
        Ok(id)
    }
    pub fn room_action(&mut self, id: &str, action: &str, who: &str) -> Result<()> {
        let me = display(self.id());
        let mut r = self
            .rooms
            .get(id)
            .context(crate::i18n::t("no_group"))?
            .clone();
        ensure!(!r.left.contains(&me), crate::i18n::t("you_left_this_group"));
        match action {
            "join" => {
                r.joined.insert(me);
            }
            "leave" => {
                r.joined.remove(&me);
                r.left.insert(me);
            }
            "invite" => {
                ensure!(
                    me == r.owner
                        && self.status(who) == Some(Status::Friend)
                        && r.members.len() < 8
                        && r.members.insert(who.into()),
                    crate::i18n::t("invitation_unavailable")
                );
                r.revision += 1;
            }
            _ => anyhow::bail!(crate::i18n::t("unknown_action")),
        }
        self.write_room(id, r)?;
        if action == "leave" {
            self.prune_room(id)?;
        }
        Ok(())
    }
    pub fn apply_roster(&mut self, peer: &str, ad: &Roster) -> Result<bool> {
        ensure!(
            self.status(peer) == Some(Status::Friend)
                && ad.id.strip_prefix("g-").is_some_and(valid_uid)
                && ad.state <= 2,
            crate::i18n::t("invalid_group")
        );
        let me = display(self.id());
        let old = self.rooms.get(&ad.id);
        let mut r = old.cloned().unwrap_or_default();
        if let Some((name, avatar, members)) = &ad.description {
            ensure!(
                valid_name(name)
                    && (avatar.is_empty()
                        || avatar.len() == 16384
                            && data_encoding::BASE64.decode(avatar.as_bytes()).is_ok())
                    && members.len() <= 8
                    && members.contains(peer)
                    && members.contains(&me)
                    && members
                        .iter()
                        .all(|k| parse(k).is_ok_and(|pk| display(pk) == *k)),
                crate::i18n::t("invalid_membership")
            );
            if old.is_none()
                && (self.rooms.len() >= 48
                    || self
                        .rooms
                        .values()
                        .filter(|x| !x.joined.contains(&me) && !x.left.contains(&me))
                        .count()
                        >= 10)
            {
                return Ok(false);
            }
            ensure!(
                old.is_none() || r.owner == peer,
                crate::i18n::t("cannot_change_group_owner")
            );
            if ad.revision > r.revision {
                ensure!(
                    r.members.is_subset(members),
                    crate::i18n::t("invalid_revision")
                );
                r.name = name.clone();
                r.avatar = avatar.clone();
                r.owner = peer.into();
                r.members = members.clone();
                r.revision = ad.revision;
            }
        }
        if !r.members.contains(peer) {
            return Ok(false);
        }
        if ad.state == 2 {
            r.joined.remove(peer);
            r.left.insert(peer.into());
        }
        if ad.state == 1 && !r.left.contains(peer) {
            r.joined.insert(peer.into());
        }
        if old == Some(&r) {
            return Ok(false);
        }
        self.write_room(&ad.id, r)?;
        Ok(true)
    }
    pub fn room_access(&self, id: &str, peer: &str) -> bool {
        self.status(peer) == Some(Status::Friend)
            && self
                .rooms
                .get(id)
                .is_some_and(|r| r.active(peer) && r.active(&display(self.id())))
    }
    pub fn next_room(&self, peer: &str, grants: &HashSet<String>) -> Result<Option<Entry>> {
        for id in grants {
            if !self.room_access(id, peer) {
                continue;
            }
            let mut pending =
                self.query_match(id, "own=1 AND state=0 ORDER BY rowid", 1, "", |b| {
                    b.targets.iter().any(|k| k == peer)
                })?;
            if let Some(e) = pending.pop() {
                return Ok(Some(e));
            }
        }
        Ok(None)
    }
    pub fn group_ack(&self, peer: &str, b: &Body) -> Result<()> {
        let Some(e) = self.get(&b.room, &b.uid, true)? else {
            return Ok(());
        };
        if e.body.rev != b.rev || !e.body.targets.iter().any(|k| k == peer) {
            return Ok(());
        }
        let mut data = e.body;
        // Only a real acknowledgement removes a recipient. Preserve departed
        // recipients in the encrypted list so a later ACK cannot mask a loss.
        data.targets.retain(|k| k != peer);
        let state = self.group_state(&data)?;
        let aad = format!("{}:true:{}:{}", b.room, b.uid, b.rev);
        let ct = seal(&self.keys.key, &aad, &serde_json::to_vec(&data)?)?;
        self.sql.execute(
            "UPDATE msgs SET state=?,data=? WHERE peer=? AND uid=? AND own=1 AND rev=?",
            params![state, ct, b.room, b.uid, b.rev],
        )?;
        Ok(())
    }
    fn group_state(&self, b: &Body) -> Result<u8> {
        let room = self
            .rooms
            .get(&b.room)
            .context(crate::i18n::t("no_group"))?;
        Ok(if b.targets.is_empty() {
            1
        } else if !room.active(&display(self.id()))
            || b.targets.iter().all(|p| room.left.contains(p))
        {
            3
        } else {
            0
        })
    }
    pub fn prune_room(&self, id: &str) -> Result<()> {
        let tx = self.sql.unchecked_transaction()?;
        for e in self.query(id, "own=1 AND state=0", 256, "")? {
            if self.group_state(&e.body)? == 3 {
                tx.execute(
                    "UPDATE msgs SET state=3 WHERE peer=? AND uid=? AND own=1 AND state=0",
                    params![id, e.body.uid],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }
}
