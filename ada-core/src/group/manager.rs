use crate::error::{ADAError, Result};
use crate::group::sender_keys::{SenderKeyDistribution, SenderKeyMessage, SenderKeySession};
use crate::group::types::Group;
use crate::identity::{Identity, PeerId};
use crate::storage::IdentityStore;
use parking_lot::RwLock;
use std::collections::HashMap;
use std::sync::Arc;
use zeroize::Zeroizing;

const GROUP_META_PREFIX: &str = "group.meta.";
const GROUP_SESSION_PREFIX: &str = "group.session.";

/// Manages all group chats and encrypted SenderKey session persistence.
pub struct GroupManager {
    groups: RwLock<HashMap<[u8; 16], Group>>,
    sessions: RwLock<HashMap<[u8; 16], SenderKeySession>>,
    identity: Arc<Identity>,
    storage: Option<Arc<IdentityStore>>,
}

impl GroupManager {
    /// In-memory group manager (used in unit tests).
    pub fn new(identity: Arc<Identity>) -> Self {
        GroupManager {
            groups: RwLock::new(HashMap::new()),
            sessions: RwLock::new(HashMap::new()),
            identity,
            storage: None,
        }
    }

    /// Persistent group manager backed by encrypted `keys.db`.
    /// Automatically restores saved groups and SenderKey sessions on startup.
    pub fn new_with_storage(identity: Arc<Identity>, store: Arc<IdentityStore>) -> Self {
        let mut groups = HashMap::new();
        let mut sessions = HashMap::new();

        for key in store.kv().keys_with_prefix(GROUP_META_PREFIX) {
            if let Ok(Some(group)) = store.kv().get_json::<Group>(&key) {
                let gid = group.id;
                groups.insert(gid, group);
                let sess_key = Self::session_kv_key(&gid);
                match store.kv().load_secret_blob(&sess_key) {
                    Ok(Some(plain)) => {
                        match bincode::deserialize::<SenderKeySession>(&plain) {
                            Ok(session) => {
                                sessions.insert(gid, session);
                            }
                            Err(e) => {
                                tracing::warn!(
                                    "[group] failed to deserialize SenderKeySession for {}: {}",
                                    hex::encode(gid),
                                    e
                                );
                            }
                        }
                    }
                    Ok(None) => {}
                    Err(e) => {
                        tracing::warn!(
                            "[group] failed to load SenderKeySession for {}: {}",
                            hex::encode(gid),
                            e
                        );
                    }
                }
            }
        }
        if !groups.is_empty() {
            tracing::info!(
                "[group] restored {} persisted group(s) and {} SenderKey session(s)",
                groups.len(),
                sessions.len()
            );
        }

        GroupManager {
            groups: RwLock::new(groups),
            sessions: RwLock::new(sessions),
            identity,
            storage: Some(store),
        }
    }

    fn meta_kv_key(group_id: &[u8; 16]) -> String {
        format!("{}{}", GROUP_META_PREFIX, hex::encode(group_id))
    }

    fn session_kv_key(group_id: &[u8; 16]) -> String {
        format!("{}{}", GROUP_SESSION_PREFIX, hex::encode(group_id))
    }

    fn persist_group(&self, group: &Group) {
        if let Some(store) = &self.storage {
            if let Err(e) = store.kv().set_json(&Self::meta_kv_key(&group.id), group) {
                tracing::warn!(
                    "[group] failed to persist group {}: {}",
                    hex::encode(group.id),
                    e
                );
            }
        }
    }

    fn persist_session(&self, group_id: &[u8; 16], session: &SenderKeySession) {
        if let Some(store) = &self.storage {
            match bincode::serialize(session) {
                Ok(bytes) => {
                    let bytes = Zeroizing::new(bytes);
                    if let Err(e) = store
                        .kv()
                        .save_secret_blob(&Self::session_kv_key(group_id), &bytes)
                    {
                        tracing::warn!(
                            "[group] failed to persist SenderKeySession for {}: {}",
                            hex::encode(group_id),
                            e
                        );
                    }
                }
                Err(e) => {
                    tracing::warn!(
                        "[group] failed to serialize SenderKeySession for {}: {}",
                        hex::encode(group_id),
                        e
                    );
                }
            }
        }
    }

    fn ensure_local_membership(&self, group: &mut Group) {
        if let Some(member) = group
            .members
            .iter_mut()
            .find(|member| member.peer_id == self.identity.peer_id)
        {
            member.has_sender_key = true;
            return;
        }

        group.add_member(self.identity.peer_id.clone(), String::new());
        if let Some(member) = group
            .members
            .iter_mut()
            .find(|member| member.peer_id == self.identity.peer_id)
        {
            member.has_sender_key = true;
        }
    }

    fn mark_member_has_sender_key(&self, group_id: [u8; 16], peer: &PeerId) {
        let mut groups = self.groups.write();
        let Some(group) = groups.get_mut(&group_id) else {
            return;
        };
        if let Some(member) = group
            .members
            .iter_mut()
            .find(|member| member.peer_id == *peer)
        {
            member.has_sender_key = true;
            let snapshot = group.clone();
            drop(groups);
            self.persist_group(&snapshot);
        }
    }

    /// Create a new group
    pub fn create_group(&self, name: impl Into<String>) -> ([u8; 16], SenderKeyDistribution) {
        let group = Group::new(name, self.identity.peer_id.clone());
        let id = group.id;
        let group_snapshot = group.clone();

        self.groups.write().insert(id, group);
        self.persist_group(&group_snapshot);

        let mut sessions = self.sessions.write();
        let session = sessions
            .entry(id)
            .or_insert_with(|| SenderKeySession::new(id));
        let dist = session.init_sender_key(self.identity.peer_id.clone());
        self.persist_session(&id, session);

        (id, dist)
    }

    /// Join an existing group
    pub fn join_group(&self, mut group: Group, our_dist: SenderKeyDistribution) -> Result<()> {
        if our_dist.group_id != group.id {
            return Err(ADAError::Group("Group ID mismatch on join_group".into()));
        }
        self.ensure_local_membership(&mut group);
        let id = group.id;
        let snapshot = group.clone();
        self.groups.write().insert(id, group);
        self.persist_group(&snapshot);

        let mut sessions = self.sessions.write();
        let session = sessions
            .entry(id)
            .or_insert_with(|| SenderKeySession::new(id));
        session.install_sender_key(our_dist)?;
        self.persist_session(&id, session);
        Ok(())
    }

    /// Join a group from an invite: refuses to overwrite an already-existing group,
    /// verifies `inviter_dist.group_id == group.id`, installs inviter's key, and
    /// generates & persists our own SenderKey.
    pub fn join_group_and_init(
        &self,
        mut group: Group,
        inviter_dist: SenderKeyDistribution,
    ) -> Result<SenderKeyDistribution> {
        let id = group.id;
        if inviter_dist.group_id != id {
            return Err(ADAError::Group(
                "Inviter SenderKeyDistribution group_id mismatch".into(),
            ));
        }
        {
            let groups = self.groups.read();
            if groups.contains_key(&id) {
                return Err(ADAError::Group(
                    "Refusing to overwrite already-joined group via invite".into(),
                ));
            }
        }

        self.ensure_local_membership(&mut group);
        let mut session = SenderKeySession::new(id);
        session.install_sender_key(inviter_dist)?;
        let our_dist = session.init_sender_key(self.identity.peer_id.clone());

        let snapshot = group.clone();
        self.groups.write().insert(id, group);
        self.persist_group(&snapshot);

        let mut sessions = self.sessions.write();
        self.persist_session(&id, &session);
        sessions.insert(id, session);
        Ok(our_dist)
    }

    /// Install a peer's sender key for a group (validating group_id and anti-rollback epoch).
    pub fn install_peer_key(&self, group_id: [u8; 16], dist: SenderKeyDistribution) -> Result<()> {
        if dist.group_id != group_id {
            return Err(ADAError::Group(
                "SenderKeyDistribution group_id does not match target group".into(),
            ));
        }
        let sender = dist.sender.clone();
        let mut sessions = self.sessions.write();
        let session = sessions
            .get_mut(&group_id)
            .ok_or(ADAError::Group("Group not found".into()))?;
        session.install_sender_key(dist)?;
        self.persist_session(&group_id, session);
        drop(sessions);
        self.mark_member_has_sender_key(group_id, &sender);
        Ok(())
    }

    /// Install a peer's sender key received over an authenticated pairwise DM channel.
    /// Enforces `dist.sender == authenticated_sender`, `dist.group_id == group_id`,
    /// optional membership check, and anti-rollback epoch validation.
    pub fn install_peer_key_authenticated(
        &self,
        group_id: [u8; 16],
        authenticated_sender: &PeerId,
        dist: SenderKeyDistribution,
        require_member: bool,
    ) -> Result<()> {
        if dist.group_id != group_id {
            return Err(ADAError::Group(
                "SenderKeyDistribution group_id mismatch".into(),
            ));
        }
        if dist.sender != *authenticated_sender {
            return Err(ADAError::InvalidSignature);
        }
        if require_member && !self.is_member(&group_id, authenticated_sender) {
            return Err(ADAError::Group(
                "Sender is not a member of this group".into(),
            ));
        }
        self.install_peer_key(group_id, dist)
    }

    /// Encrypt a message for a group and persist the advanced SenderKey ratchet state.
    pub fn encrypt_group_message(
        &self,
        group_id: [u8; 16],
        plaintext: &[u8],
    ) -> Result<SenderKeyMessage> {
        let aad = group_id.as_slice();
        let mut sessions = self.sessions.write();
        let session = sessions
            .get_mut(&group_id)
            .ok_or(ADAError::Group("No session for group".into()))?;
        let msg = session.encrypt(plaintext, aad)?;
        self.persist_session(&group_id, session);
        Ok(msg)
    }

    /// Decrypt a group message and persist the advanced SenderKey ratchet state.
    pub fn decrypt_group_message(&self, msg: &SenderKeyMessage) -> Result<Vec<u8>> {
        let aad = msg.group_id.as_slice();
        let mut sessions = self.sessions.write();
        let session = sessions
            .get_mut(&msg.group_id)
            .ok_or(ADAError::Group("No session for group".into()))?;
        let pt = session.decrypt(msg, aad)?;
        self.persist_session(&msg.group_id, session);
        Ok(pt)
    }

    /// Add a member to a group (admin only)
    pub fn add_member(
        &self,
        group_id: [u8; 16],
        peer: PeerId,
        display_name: String,
        requestor: &PeerId,
    ) -> Result<()> {
        let snapshot = {
            let mut groups = self.groups.write();
            let group = groups
                .get_mut(&group_id)
                .ok_or(ADAError::Group("Group not found".into()))?;

            if !group.is_admin(requestor) {
                return Err(ADAError::Group("Not authorized to add members".into()));
            }

            group.add_member(peer, display_name);
            group.clone()
        };
        self.persist_group(&snapshot);
        Ok(())
    }

    /// Remove a member (admin only, or self-leave), purge the departed member's
    /// received SenderKey state (zeroized on drop), rotate our own SenderKey to a
    /// new epoch, and persist.
    pub fn remove_member(
        &self,
        group_id: [u8; 16],
        peer: &PeerId,
        requestor: &PeerId,
    ) -> Result<SenderKeyDistribution> {
        let snapshot = {
            let mut groups = self.groups.write();
            let group = groups
                .get_mut(&group_id)
                .ok_or(ADAError::Group("Group not found".into()))?;

            if peer != requestor && !group.is_admin(requestor) {
                return Err(ADAError::Group("Not authorized to remove members".into()));
            }

            group.remove_member(peer);
            group.clone()
        };
        self.persist_group(&snapshot);

        // Purge departed peer's SenderKey and rotate our own SenderKey to a fresh epoch.
        let mut sessions = self.sessions.write();
        let session = sessions
            .get_mut(&group_id)
            .ok_or(ADAError::Group("No session for group".into()))?;
        session.remove_peer_key(peer);
        let dist = session.rotate_sender_key(self.identity.peer_id.clone());
        self.persist_session(&group_id, session);
        Ok(dist)
    }

    /// Purge a group and its SenderKey session completely from RAM and `keys.db`
    /// (called after `leave_group`).
    pub fn purge_group(&self, group_id: [u8; 16]) {
        self.groups.write().remove(&group_id);
        self.sessions.write().remove(&group_id);
        if let Some(store) = &self.storage {
            store.kv().delete(&Self::meta_kv_key(&group_id));
            store.kv().delete(&Self::session_kv_key(&group_id));
        }
    }

    pub fn is_member(&self, group_id: &[u8; 16], peer: &PeerId) -> bool {
        self.groups
            .read()
            .get(group_id)
            .map(|g| g.is_member(peer))
            .unwrap_or(false)
    }

    pub fn is_admin(&self, group_id: &[u8; 16], peer: &PeerId) -> bool {
        self.groups
            .read()
            .get(group_id)
            .map(|g| g.is_admin(peer))
            .unwrap_or(false)
    }

    pub fn get_group(&self, id: &[u8; 16]) -> Option<Group> {
        self.groups.read().get(id).cloned()
    }

    pub fn list_groups(&self) -> Vec<Group> {
        self.groups.read().values().cloned().collect()
    }

    pub fn group_topic(&self, id: &[u8; 16]) -> Option<String> {
        self.groups.read().get(id).map(|g| g.topic.clone())
    }

    pub fn our_distribution(&self, group_id: [u8; 16]) -> Option<SenderKeyDistribution> {
        self.sessions.read().get(&group_id)?.our_distribution()
    }
}
