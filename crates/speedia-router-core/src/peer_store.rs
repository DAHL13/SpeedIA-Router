//! Fail-closed allowlist store for mTLS-pinned LAN peers (`paired_peers.json`).
//!
//! Enforces:
//! - Atomic persistence with owner-only permissions (`0o600` / protected Windows NTFS DACL).
//! - Decision D18 newer-schema protection (fail-closed without overwriting future schemas).
//! - Automatic `.corrupt.*.bak` quarantine and fail-closed lockout when `paired_peers.json` is corrupt.
//! - Constant-time SHA-256 certificate fingerprint matching via `subtle::ConstantTimeEq`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use ring::digest::{SHA256, digest};
use speedia_router_protocol::{
    MAX_PAIRED_PEERS, MAX_PAIRED_PEERS_BYTES, PAIRED_PEERS_SCHEMA_KIND, PAIRED_PEERS_SCHEMA_V1,
    PAIRED_PEERS_SCHEMA_VERSION, PairedPeerV1, PairedPeersV1, PeerStatus, is_lower_hex_sha256,
};
use subtle::ConstantTimeEq;

use crate::error::CoreError;
use crate::storage::{
    StateLoadOutcome, load_versioned_json, read_bounded_utf8_file, save_versioned_json,
};

/// Decodes a canonical 64-character lowercase hexadecimal SHA-256 string into 32 raw bytes.
pub fn decode_sha256_hex(hex: &str) -> Result<[u8; 32], CoreError> {
    if !is_lower_hex_sha256(hex) {
        return Err(CoreError::Validation(
            "expected a 64-character lowercase hexadecimal SHA-256 digest".to_owned(),
        ));
    }
    let bytes = hex.as_bytes();
    let mut out = [0_u8; 32];
    for (idx, slot) in out.iter_mut().enumerate() {
        let hi = hex_nibble(bytes[idx * 2])?;
        let lo = hex_nibble(bytes[idx * 2 + 1])?;
        *slot = (hi << 4) | lo;
    }
    Ok(out)
}

/// Encodes a 32-byte SHA-256 digest into its canonical 64-character lowercase hexadecimal string.
pub fn encode_sha256_hex(digest: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for &b in digest {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn hex_nibble(byte: u8) -> Result<u8, CoreError> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        _ => Err(CoreError::Validation(
            "invalid lowercase hexadecimal character in SHA-256 digest".to_owned(),
        )),
    }
}

#[derive(Debug, Clone)]
struct StoredPeer {
    record: PairedPeerV1,
    cert_sha256_bytes: [u8; 32],
}

#[derive(Debug)]
enum StoreState {
    Healthy(Vec<StoredPeer>),
    FailClosed {
        file_name: String,
        quarantine_path: Option<PathBuf>,
        reason: String,
    },
}

/// Thread-safe, fail-closed trust store for `paired_peers.json`.
#[derive(Debug)]
pub struct PeerStore {
    path: PathBuf,
    state: RwLock<StoreState>,
    last_disk_sha256: RwLock<Option<[u8; 32]>>,
}

impl PeerStore {
    fn compute_file_sha256(path: &Path) -> Option<[u8; 32]> {
        let meta = fs::symlink_metadata(path).ok()?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return None;
        }
        let raw = read_bounded_utf8_file(path, MAX_PAIRED_PEERS_BYTES as u64).ok()?;
        let hash = digest(&SHA256, raw.as_bytes());
        let mut out = [0_u8; 32];
        out.copy_from_slice(hash.as_ref());
        Some(out)
    }

    /// Opens `paired_peers.json` strictly fail-closed.
    ///
    /// - Missing file -> healthy empty allowlist.
    /// - Corrupt file -> quarantined to `.corrupt.*.bak` and returns [`CoreError::FailClosedCorrupt`].
    /// - Newer schema -> untouched on disk and returns [`CoreError::NewerSchema`].
    pub fn open(path: PathBuf) -> Result<Self, CoreError> {
        let state = Self::load_state_from_disk(&path)?;
        let disk_hash = Self::compute_file_sha256(&path);
        Ok(Self {
            path,
            state: RwLock::new(state),
            last_disk_sha256: RwLock::new(disk_hash),
        })
    }

    /// Opens `paired_peers.json`, returning a locked fail-closed [`PeerStore`] handle instead of
    /// failing construction when the file is corrupt or has a newer schema.
    ///
    /// A locked handle rejects every trust lookup and every mutation until explicit operator recovery.
    pub fn open_or_lock_fail_closed(path: PathBuf) -> (Self, Option<CoreError>) {
        match Self::load_state_from_disk(&path) {
            Ok(state) => {
                let disk_hash = Self::compute_file_sha256(&path);
                (
                    Self {
                        path,
                        state: RwLock::new(state),
                        last_disk_sha256: RwLock::new(disk_hash),
                    },
                    None,
                )
            }
            Err(err) => {
                let file_name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("paired_peers.json")
                    .to_owned();
                let (quarantine_path, reason) = match &err {
                    CoreError::FailClosedCorrupt {
                        quarantine_path,
                        reason,
                        ..
                    } => (quarantine_path.clone(), reason.clone()),
                    other => (None, other.to_string()),
                };
                let store = Self {
                    path,
                    state: RwLock::new(StoreState::FailClosed {
                        file_name,
                        quarantine_path,
                        reason,
                    }),
                    last_disk_sha256: RwLock::new(None),
                };
                (store, Some(err))
            }
        }
    }

    /// Re-checks `paired_peers.json` on disk for external updates (such as headless CLI
    /// `peers revoke` from another process) or external corruption.
    ///
    /// Returns the list of previously active `node_id`s that are no longer active (or all
    /// previously active `node_id`s if the file became corrupt / newer-schema fail-closed) so
    /// callers can immediately terminate active mTLS sessions.
    ///
    /// Never unlocks an already fail-closed store automatically.
    pub fn reload_from_disk_if_changed(&self) -> Result<Vec<String>, CoreError> {
        if self.is_fail_closed() {
            return Ok(Vec::new());
        }

        let current_disk_hash = match fs::symlink_metadata(&self.path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_file() {
                    None
                } else {
                    match read_bounded_utf8_file(&self.path, MAX_PAIRED_PEERS_BYTES as u64) {
                        Ok(raw) => {
                            let hash = digest(&SHA256, raw.as_bytes());
                            let mut out = [0_u8; 32];
                            out.copy_from_slice(hash.as_ref());
                            Some(out)
                        }
                        Err(_) => None,
                    }
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                let last_hash = self.last_disk_sha256.read().ok().and_then(|g| *g);
                if last_hash.is_none() {
                    return Ok(Vec::new());
                }
                None
            }
            Err(_) => None,
        };

        if let Some(ref cur) = current_disk_hash
            && self.last_disk_sha256.read().ok().and_then(|g| *g).as_ref() == Some(cur)
        {
            return Ok(Vec::new());
        }

        let mut guard = self
            .state
            .write()
            .map_err(|_| CoreError::Io("peer trust store lock poisoned".to_owned()))?;
        if matches!(*guard, StoreState::FailClosed { .. }) {
            return Ok(Vec::new());
        }

        let previously_active: Vec<String> = match &*guard {
            StoreState::Healthy(peers) => peers
                .iter()
                .filter(|entry| entry.record.status == PeerStatus::Active)
                .map(|entry| entry.record.node_id.clone())
                .collect(),
            StoreState::FailClosed { .. } => return Ok(Vec::new()),
        };

        match Self::load_state_from_disk(&self.path) {
            Ok(StoreState::Healthy(new_peers)) => {
                let newly_inactive: Vec<String> = previously_active
                    .into_iter()
                    .filter(|node_id| {
                        !new_peers.iter().any(|entry| {
                            entry.record.node_id == *node_id
                                && entry.record.status == PeerStatus::Active
                        })
                    })
                    .collect();
                *guard = StoreState::Healthy(new_peers);
                if let Ok(mut h) = self.last_disk_sha256.write() {
                    *h = Self::compute_file_sha256(&self.path);
                }
                Ok(newly_inactive)
            }
            Ok(StoreState::FailClosed {
                file_name,
                quarantine_path,
                reason,
            }) => {
                *guard = StoreState::FailClosed {
                    file_name,
                    quarantine_path,
                    reason,
                };
                if let Ok(mut h) = self.last_disk_sha256.write() {
                    *h = None;
                }
                Ok(previously_active)
            }
            Err(err) => {
                let file_name = self
                    .path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("paired_peers.json")
                    .to_owned();
                let (quarantine_path, reason) = match &err {
                    CoreError::FailClosedCorrupt {
                        quarantine_path,
                        reason,
                        ..
                    } => (quarantine_path.clone(), reason.clone()),
                    other => (None, other.to_string()),
                };
                *guard = StoreState::FailClosed {
                    file_name,
                    quarantine_path,
                    reason,
                };
                if let Ok(mut h) = self.last_disk_sha256.write() {
                    *h = None;
                }
                Ok(previously_active)
            }
        }
    }

    /// Returns the backing `paired_peers.json` path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns `true` when this trust store is locked in fail-closed state.
    pub fn is_fail_closed(&self) -> bool {
        let guard = match self.state.read() {
            Ok(g) => g,
            Err(_) => return true,
        };
        matches!(*guard, StoreState::FailClosed { .. })
    }

    /// Looks up a peer by its 32-byte certificate SHA-256 digest using constant-time equality.
    ///
    /// Iterates over every stored peer without short-circuiting so timing does not leak
    /// allowlist index or partial fingerprint matches.
    pub fn lookup_by_fingerprint(
        &self,
        cert_sha256: &[u8; 32],
    ) -> Result<Option<PairedPeerV1>, CoreError> {
        let guard = self
            .state
            .read()
            .map_err(|_| CoreError::Io("peer trust store lock poisoned".to_owned()))?;
        let peers = Self::healthy_slice(&guard)?;

        let mut matched_idx: Option<usize> = None;
        for (idx, entry) in peers.iter().enumerate() {
            if bool::from(entry.cert_sha256_bytes.ct_eq(cert_sha256)) {
                matched_idx = Some(idx);
            }
        }
        Ok(matched_idx.map(|idx| peers[idx].record.clone()))
    }

    /// Verifies that `cert_sha256` belongs to a paired peer whose status is [`PeerStatus::Active`].
    ///
    /// Returns `Err(CoreError::FailClosedCorrupt)` if the store is locked fail-closed,
    /// `Ok(None)` if unknown, paused, or revoked, and `Ok(Some(peer))` only when active.
    pub fn verify_active_fingerprint(
        &self,
        cert_sha256: &[u8; 32],
    ) -> Result<Option<PairedPeerV1>, CoreError> {
        let Some(peer) = self.lookup_by_fingerprint(cert_sha256)? else {
            return Ok(None);
        };
        if peer.status == PeerStatus::Active {
            Ok(Some(peer))
        } else {
            Ok(None)
        }
    }

    /// Returns all persisted peers in stored order (fails closed if the store is locked).
    pub fn list_peers(&self) -> Result<Vec<PairedPeerV1>, CoreError> {
        let guard = self
            .state
            .read()
            .map_err(|_| CoreError::Io("peer trust store lock poisoned".to_owned()))?;
        let peers = Self::healthy_slice(&guard)?;
        Ok(peers.iter().map(|entry| entry.record.clone()).collect())
    }

    /// Retrieves a peer by `node_id` (fails closed if the store is locked).
    pub fn get_peer(&self, node_id: &str) -> Result<Option<PairedPeerV1>, CoreError> {
        let guard = self
            .state
            .read()
            .map_err(|_| CoreError::Io("peer trust store lock poisoned".to_owned()))?;
        let peers = Self::healthy_slice(&guard)?;
        Ok(peers
            .iter()
            .find(|entry| entry.record.node_id == node_id)
            .map(|entry| entry.record.clone()))
    }

    /// Inserts or re-activates a paired peer and persists `paired_peers.json` atomically.
    ///
    /// Refuses silent key replacement if an existing `node_id` maps to a different certificate
    /// fingerprint (or vice versa).
    pub fn upsert_active_peer(&self, peer: PairedPeerV1) -> Result<(), CoreError> {
        if peer.status != PeerStatus::Active || peer.revoked_at_unix_ms.is_some() {
            return Err(CoreError::Validation(
                "upsert_active_peer requires status 'active' and no revoked_at_unix_ms".to_owned(),
            ));
        }
        let fp_bytes = decode_sha256_hex(&peer.cert_sha256)?;

        let mut guard = self
            .state
            .write()
            .map_err(|_| CoreError::Io("peer trust store lock poisoned".to_owned()))?;
        let current = Self::healthy_slice(&guard)?;

        let mut next = current.to_vec();
        let existing_by_id = next
            .iter()
            .position(|entry| entry.record.node_id == peer.node_id);
        let existing_by_fp = next
            .iter()
            .position(|entry| bool::from(entry.cert_sha256_bytes.ct_eq(&fp_bytes)));

        match (existing_by_id, existing_by_fp) {
            (Some(i), Some(j)) if i == j => {
                next[i] = StoredPeer {
                    record: peer,
                    cert_sha256_bytes: fp_bytes,
                };
            }
            (None, None) => {
                if next.len() >= MAX_PAIRED_PEERS {
                    return Err(CoreError::Validation(format!(
                        "paired peers store has reached maximum capacity of {MAX_PAIRED_PEERS}"
                    )));
                }
                next.push(StoredPeer {
                    record: peer,
                    cert_sha256_bytes: fp_bytes,
                });
            }
            _ => {
                return Err(CoreError::Validation(
                    "peer node_id and certificate fingerprint conflict with an existing paired entry"
                        .to_owned(),
                ));
            }
        }

        self.persist_entries(&next)?;
        *guard = StoreState::Healthy(next);
        Ok(())
    }

    /// Marks `node_id` as [`PeerStatus::Revoked`] and persists `paired_peers.json` atomically.
    pub fn revoke_peer(
        &self,
        node_id: &str,
        revoked_at_unix_ms: u64,
    ) -> Result<PairedPeerV1, CoreError> {
        let mut guard = self
            .state
            .write()
            .map_err(|_| CoreError::Io("peer trust store lock poisoned".to_owned()))?;
        let current = Self::healthy_slice(&guard)?;

        let mut next = current.to_vec();
        let Some(pos) = next
            .iter()
            .position(|entry| entry.record.node_id == node_id)
        else {
            return Err(CoreError::Validation(format!(
                "paired peer '{node_id}' was not found"
            )));
        };

        next[pos].record.status = PeerStatus::Revoked;
        next[pos].record.revoked_at_unix_ms = Some(revoked_at_unix_ms);
        let updated = next[pos].record.clone();

        self.persist_entries(&next)?;
        *guard = StoreState::Healthy(next);
        Ok(updated)
    }

    fn persist_entries(&self, entries: &[StoredPeer]) -> Result<(), CoreError> {
        let doc = PairedPeersV1 {
            schema: PAIRED_PEERS_SCHEMA_V1.to_owned(),
            peers: entries.iter().map(|entry| entry.record.clone()).collect(),
        };
        doc.validate()?;
        save_versioned_json(
            &self.path,
            MAX_PAIRED_PEERS_BYTES as u64,
            PAIRED_PEERS_SCHEMA_KIND,
            PAIRED_PEERS_SCHEMA_VERSION,
            &doc,
            true,
        )?;
        if let Ok(mut h) = self.last_disk_sha256.write() {
            *h = Self::compute_file_sha256(&self.path);
        }
        Ok(())
    }

    fn healthy_slice(state: &StoreState) -> Result<&[StoredPeer], CoreError> {
        match state {
            StoreState::Healthy(peers) => Ok(peers.as_slice()),
            StoreState::FailClosed {
                file_name,
                quarantine_path,
                reason,
            } => Err(CoreError::FailClosedCorrupt {
                file_name: file_name.clone(),
                quarantine_path: quarantine_path.clone(),
                reason: reason.clone(),
            }),
        }
    }

    fn load_state_from_disk(path: &Path) -> Result<StoreState, CoreError> {
        match load_versioned_json::<PairedPeersV1, _>(
            path,
            MAX_PAIRED_PEERS_BYTES as u64,
            PAIRED_PEERS_SCHEMA_KIND,
            PAIRED_PEERS_SCHEMA_VERSION,
            Some("peers"),
            true,
            PairedPeersV1::validate,
        )? {
            StateLoadOutcome::Missing => Ok(StoreState::Healthy(Vec::new())),
            StateLoadOutcome::Loaded(doc) => {
                let mut entries = Vec::with_capacity(doc.peers.len());
                for record in doc.peers {
                    let cert_sha256_bytes = decode_sha256_hex(&record.cert_sha256)?;
                    entries.push(StoredPeer {
                        record,
                        cert_sha256_bytes,
                    });
                }
                Ok(StoreState::Healthy(entries))
            }
            // `fail_closed = true` guarantees these branches are never returned.
            StateLoadOutcome::NewerSchemaReadOnly { found_schema, .. } => {
                Err(CoreError::NewerSchema {
                    file_name: path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("paired_peers.json")
                        .to_owned(),
                    expected: PAIRED_PEERS_SCHEMA_V1.to_owned(),
                    found: found_schema,
                })
            }
            StateLoadOutcome::QuarantinedCorrupt {
                backup_path,
                reason,
            } => Err(CoreError::FailClosedCorrupt {
                file_name: path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("paired_peers.json")
                    .to_owned(),
                quarantine_path: backup_path,
                reason,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    use speedia_router_protocol::PeerRole;

    use super::*;

    static DIR_COUNTER: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(tag: &str) -> PathBuf {
        let seq = DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "speedia_peer_store_{tag}_{}_{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    fn sample_peer(node_id: &str, fill: u8) -> (PairedPeerV1, [u8; 32]) {
        let fp = [fill; 32];
        let peer = PairedPeerV1 {
            node_id: node_id.to_owned(),
            display_name: format!("Node {node_id}"),
            role: PeerRole::Worker,
            cert_sha256: encode_sha256_hex(&fp),
            last_lan_addr: Some("192.168.1.25:4668".to_owned()),
            status: PeerStatus::Active,
            paired_at_unix_ms: 1_766_800_000_000,
            revoked_at_unix_ms: None,
        };
        (peer, fp)
    }

    #[test]
    fn upsert_verify_and_revoke_persist_atomically() {
        let dir = temp_dir("lifecycle");
        let path = dir.join("paired_peers.json");

        let store = PeerStore::open(path.clone()).expect("open missing store");
        assert!(store.list_peers().expect("list empty").is_empty());

        let (peer_a, fp_a) = sample_peer("aaaa111122223333", 0xaa);
        let (peer_b, fp_b) = sample_peer("bbbb111122223333", 0xbb);
        store.upsert_active_peer(peer_a).expect("upsert peer A");
        store.upsert_active_peer(peer_b).expect("upsert peer B");

        assert!(
            store
                .verify_active_fingerprint(&fp_a)
                .expect("verify A")
                .is_some()
        );
        assert!(
            store
                .verify_active_fingerprint(&[0xff; 32])
                .expect("verify unknown")
                .is_none()
        );

        let revoked = store
            .revoke_peer("aaaa111122223333", 1_766_800_100_000)
            .expect("revoke A");
        assert_eq!(revoked.status, PeerStatus::Revoked);
        assert!(
            store
                .verify_active_fingerprint(&fp_a)
                .expect("revoked rejected")
                .is_none()
        );
        assert!(
            store
                .verify_active_fingerprint(&fp_b)
                .expect("peer B unaffected")
                .is_some()
        );

        // Reload from disk and verify persistence.
        let reloaded = PeerStore::open(path).expect("reload persisted store");
        assert!(
            reloaded
                .verify_active_fingerprint(&fp_a)
                .expect("reloaded A still revoked")
                .is_none()
        );
        assert!(
            reloaded
                .verify_active_fingerprint(&fp_b)
                .expect("reloaded B still active")
                .is_some()
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_file_triggers_quarantine_and_fail_closed_lock() {
        let dir = temp_dir("corrupt");
        let path = dir.join("paired_peers.json");
        fs::write(&path, b"{ not valid json").expect("write corrupt peers");

        let (store, err) = PeerStore::open_or_lock_fail_closed(path.clone());
        assert!(store.is_fail_closed());
        match err.expect("must report fail-closed error") {
            CoreError::FailClosedCorrupt {
                quarantine_path, ..
            } => {
                let bak = quarantine_path.expect("corrupt file must be quarantined");
                assert!(bak.is_file());
                assert!(!path.exists());
            }
            other => panic!("expected FailClosedCorrupt, got {other:?}"),
        }

        // Lookups and writes must both remain closed.
        assert!(matches!(
            store.verify_active_fingerprint(&[0xaa; 32]),
            Err(CoreError::FailClosedCorrupt { .. })
        ));
        let (peer, _) = sample_peer("aaaa111122223333", 0xaa);
        assert!(matches!(
            store.upsert_active_peer(peer),
            Err(CoreError::FailClosedCorrupt { .. })
        ));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn refuses_key_swap_for_existing_node_id() {
        let dir = temp_dir("key_swap");
        let path = dir.join("paired_peers.json");
        let store = PeerStore::open(path).expect("open store");

        let (peer_a, _) = sample_peer("aaaa111122223333", 0xaa);
        store.upsert_active_peer(peer_a).expect("insert peer A");

        let (spoofed, _) = sample_peer("aaaa111122223333", 0xcc);
        assert!(matches!(
            store.upsert_active_peer(spoofed),
            Err(CoreError::Validation(_))
        ));

        let _ = fs::remove_dir_all(&dir);
    }
}
