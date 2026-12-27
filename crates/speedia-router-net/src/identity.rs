//! Ed25519 node identity generation, deterministic `node_id` derivation, and atomic persistence.
//!
//! Private key material is wrapped in [`zeroize::Zeroizing`] and redacted from all `Debug` output
//! so it can never leak into `tracing` logs or error diagnostics.

use std::fmt;
use std::sync::Arc;

use rcgen::{
    CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair,
    KeyUsagePurpose, PKCS_ED25519,
};
use ring::digest::{SHA256, digest};
use rustls::sign::CertifiedKey;
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use speedia_router_core::{
    CoreError, RouterPaths, StateLoadOutcome, encode_sha256_hex, load_versioned_json, now_unix_ms,
    read_bounded_utf8_file, restrict_file_permissions, save_versioned_json, write_atomic_unique,
};
use speedia_router_protocol::{
    MAX_NODE_IDENTITY_BYTES, NODE_IDENTITY_SCHEMA_KIND, NODE_IDENTITY_SCHEMA_V1,
    NODE_IDENTITY_SCHEMA_VERSION, NodeIdentityV1, is_lower_hex_sha256, validate_display_name,
};
use time::{Duration as TimeDuration, OffsetDateTime};
use zeroize::Zeroizing;

use crate::{NetError, ring_crypto_provider};

/// Canonical DNS SAN embedded in self-signed SpeedIA Router node certificates.
pub const NODE_CERT_DNS_SAN: &str = "speedia-router.local";

/// Default filename for the owner-only PKCS#8 Ed25519 private key inside `config_dir`.
pub const DEFAULT_PRIVATE_KEY_FILE: &str = "node_identity.key";

/// Maximum accepted byte size when reading `node_identity.key` (16 KiB).
pub const MAX_PRIVATE_KEY_BYTES: u64 = 16_384;

/// Number of lowercase hexadecimal characters of SHA-256(DER) used as the node's `node_id` (64 bits).
pub const NODE_ID_HEX_LEN: usize = 16;

/// Computes the 32-byte SHA-256 digest of a DER-encoded X.509 certificate.
pub fn cert_der_sha256(cert_der: &[u8]) -> [u8; 32] {
    let d = digest(&SHA256, cert_der);
    let mut out = [0_u8; 32];
    out.copy_from_slice(d.as_ref());
    out
}

/// Computes the canonical 64-character lowercase hexadecimal SHA-256 fingerprint of a DER cert.
pub fn cert_der_sha256_hex(cert_der: &[u8]) -> String {
    encode_sha256_hex(&cert_der_sha256(cert_der))
}

/// Derives the deterministic `node_id` from a canonical 64-char lowercase hex SHA-256 fingerprint.
pub fn derive_node_id_from_sha256_hex(cert_sha256_hex: &str) -> Result<String, NetError> {
    if !is_lower_hex_sha256(cert_sha256_hex) {
        return Err(NetError::Identity(
            "cannot derive node_id from non-canonical SHA-256 fingerprint".to_owned(),
        ));
    }
    Ok(cert_sha256_hex[..NODE_ID_HEX_LEN].to_owned())
}

/// Derives the deterministic `node_id` directly from a DER-encoded X.509 certificate.
pub fn derive_node_id_from_der(cert_der: &[u8]) -> String {
    let hex = cert_der_sha256_hex(cert_der);
    hex[..NODE_ID_HEX_LEN].to_owned()
}

/// Loaded cryptographic Ed25519 node identity ready for TLS 1.3 mTLS and pairing.
///
/// The private key bytes are zeroized on drop and redacted from `Debug`.
#[derive(Clone)]
pub struct NodeIdentity {
    metadata: NodeIdentityV1,
    cert_sha256_bytes: [u8; 32],
    cert_der: CertificateDer<'static>,
    private_key_pkcs8_der: Zeroizing<Vec<u8>>,
}

impl fmt::Debug for NodeIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NodeIdentity")
            .field("node_id", &self.metadata.node_id)
            .field("display_name", &self.metadata.display_name)
            .field("cert_sha256", &self.metadata.cert_sha256)
            .field("private_key_pkcs8_der", &"[REDACTED]")
            .finish()
    }
}

impl NodeIdentity {
    /// Generates an ephemeral in-memory Ed25519 node identity (useful for isolated tests).
    pub fn generate_ephemeral(display_name: &str) -> Result<Self, NetError> {
        Self::generate_with_timestamp(display_name, now_unix_ms())
    }

    /// Loads an existing persisted identity from `paths`, or generates and atomically persists
    /// a brand-new Ed25519 identity on first boot.
    ///
    /// Fails closed if `node_identity.json` is corrupt, uses a newer schema (D18), has a
    /// tampered/mismatched private key, or uses a non-Ed25519 key.
    pub fn load_or_create(
        paths: &RouterPaths,
        default_display_name: &str,
    ) -> Result<Self, NetError> {
        paths.ensure_dirs()?;
        let identity_path = paths.node_identity_path();

        match load_versioned_json::<NodeIdentityV1, _>(
            &identity_path,
            MAX_NODE_IDENTITY_BYTES as u64,
            NODE_IDENTITY_SCHEMA_KIND,
            NODE_IDENTITY_SCHEMA_VERSION,
            None,
            true,
            NodeIdentityV1::validate,
        )? {
            StateLoadOutcome::Loaded(metadata) => Self::load_verified(paths, metadata),
            StateLoadOutcome::Missing => {
                let generated = Self::generate_with_timestamp(default_display_name, now_unix_ms())?;
                generated.persist_atomic(paths)?;
                tracing::info!(
                    node_id = %generated.node_id(),
                    "generated and persisted new Ed25519 node identity"
                );
                Ok(generated)
            }
            StateLoadOutcome::NewerSchemaReadOnly { found_schema, .. } => {
                Err(NetError::Core(CoreError::NewerSchema {
                    file_name: "node_identity.json".to_owned(),
                    expected: NODE_IDENTITY_SCHEMA_V1.to_owned(),
                    found: found_schema,
                }))
            }
            StateLoadOutcome::QuarantinedCorrupt {
                backup_path,
                reason,
            } => Err(NetError::Core(CoreError::FailClosedCorrupt {
                file_name: "node_identity.json".to_owned(),
                quarantine_path: backup_path,
                reason,
            })),
        }
    }

    /// Returns the persisted metadata view (`speedia.router_identity.v1`).
    pub fn metadata(&self) -> &NodeIdentityV1 {
        &self.metadata
    }

    /// Returns the deterministic `node_id` derived from SHA-256(cert DER).
    pub fn node_id(&self) -> &str {
        &self.metadata.node_id
    }

    /// Returns the node's human-readable display name.
    pub fn display_name(&self) -> &str {
        &self.metadata.display_name
    }

    /// Returns the 32-byte SHA-256 digest of the node's DER certificate.
    pub fn cert_sha256_bytes(&self) -> &[u8; 32] {
        &self.cert_sha256_bytes
    }

    /// Returns the canonical 64-character lowercase hexadecimal SHA-256 fingerprint.
    pub fn cert_sha256_hex(&self) -> &str {
        &self.metadata.cert_sha256
    }

    /// Returns a cloned DER certificate suitable for `rustls`.
    pub fn cert_der(&self) -> CertificateDer<'static> {
        self.cert_der.clone()
    }

    /// Returns a fresh `PrivateKeyDer<'static>` clone for `rustls` config construction.
    pub fn private_key_der(&self) -> PrivateKeyDer<'static> {
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
            self.private_key_pkcs8_der.as_slice().to_vec(),
        ))
    }

    /// Builds a verified `rustls::sign::CertifiedKey` backed by the `ring` provider.
    pub fn certified_key(&self) -> Result<Arc<CertifiedKey>, NetError> {
        let provider = ring_crypto_provider();
        let certified =
            CertifiedKey::from_der(vec![self.cert_der()], self.private_key_der(), &provider)
                .map_err(|err| NetError::Identity(format!("failed to load signing key: {err}")))?;
        certified.keys_match().map_err(|err| {
            NetError::Identity(format!(
                "private key does not match certificate public key: {err}"
            ))
        })?;
        if certified.key.algorithm() != rustls::SignatureAlgorithm::ED25519 {
            return Err(NetError::Identity(
                "node identity key must be Ed25519".to_owned(),
            ));
        }
        Ok(Arc::new(certified))
    }

    fn generate_with_timestamp(
        display_name: &str,
        created_at_unix_ms: u64,
    ) -> Result<Self, NetError> {
        let trimmed_name = display_name.trim();
        validate_display_name("display_name", trimmed_name)
            .map_err(|err| NetError::Identity(err.to_string()))?;

        let key_pair = KeyPair::generate_for(&PKCS_ED25519)
            .map_err(|err| NetError::Identity(format!("failed to generate Ed25519 key: {err}")))?;

        let mut params = CertificateParams::new(vec![NODE_CERT_DNS_SAN.to_owned()])
            .map_err(|err| NetError::Identity(format!("failed to build cert params: {err}")))?;
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, "SpeedIA Router Node");
        dn.push(DnType::OrganizationName, "SpeedIA");
        params.distinguished_name = dn;
        params.is_ca = IsCa::ExplicitNoCa;
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![
            ExtendedKeyUsagePurpose::ServerAuth,
            ExtendedKeyUsagePurpose::ClientAuth,
        ];

        // Allow 24h backdate for minor LAN clock skew and 10-year validity (trust is pinned
        // strictly by exact SHA-256 + explicit revocation in `paired_peers.json`).
        let now = OffsetDateTime::now_utc();
        params.not_before = now - TimeDuration::days(1);
        params.not_after = now + TimeDuration::days(3650);

        let cert = params.self_signed(&key_pair).map_err(|err| {
            NetError::Identity(format!("failed to self-sign X.509 certificate: {err}"))
        })?;

        let cert_der = cert.der().clone();
        let cert_pem = cert.pem();
        let cert_sha256_bytes = cert_der_sha256(cert_der.as_ref());
        let cert_sha256 = encode_sha256_hex(&cert_sha256_bytes);
        let node_id = derive_node_id_from_sha256_hex(&cert_sha256)?;
        let private_key_pkcs8_der = Zeroizing::new(key_pair.serialize_der());

        let metadata = NodeIdentityV1 {
            schema: NODE_IDENTITY_SCHEMA_V1.to_owned(),
            node_id,
            display_name: trimmed_name.to_owned(),
            cert_sha256,
            cert_pem,
            private_key_file: DEFAULT_PRIVATE_KEY_FILE.to_owned(),
            created_at_unix_ms,
        };
        metadata
            .validate()
            .map_err(|err| NetError::Identity(err.to_string()))?;

        let identity = Self {
            metadata,
            cert_sha256_bytes,
            cert_der,
            private_key_pkcs8_der,
        };
        // Sanity check with rustls + ring immediately after generation.
        let _ = identity.certified_key()?;
        Ok(identity)
    }

    fn persist_atomic(&self, paths: &RouterPaths) -> Result<(), NetError> {
        // Persist private key FIRST with owner-only permissions so an interrupted write never
        // leaves a `node_identity.json` pointing to a missing key file.
        let key_path = paths.config_dir.join(&self.metadata.private_key_file);
        let key_pem = Zeroizing::new(encode_pkcs8_private_key_pem(&self.private_key_pkcs8_der));
        write_atomic_unique(&key_path, key_pem.as_bytes())?;
        let _ = restrict_file_permissions(&key_path)?;

        let identity_path = paths.node_identity_path();
        save_versioned_json(
            &identity_path,
            MAX_NODE_IDENTITY_BYTES as u64,
            NODE_IDENTITY_SCHEMA_KIND,
            NODE_IDENTITY_SCHEMA_VERSION,
            &self.metadata,
            true,
        )?;
        Ok(())
    }

    fn load_verified(paths: &RouterPaths, metadata: NodeIdentityV1) -> Result<Self, NetError> {
        let cert_der = CertificateDer::from_pem_slice(metadata.cert_pem.as_bytes())
            .map_err(|err| NetError::Identity(format!("invalid certificate PEM: {err}")))?;

        let cert_sha256_bytes = cert_der_sha256(cert_der.as_ref());
        let computed_hex = encode_sha256_hex(&cert_sha256_bytes);
        if computed_hex != metadata.cert_sha256 {
            return Err(NetError::Identity(
                "persisted cert_sha256 does not match certificate PEM DER digest".to_owned(),
            ));
        }

        let expected_node_id = derive_node_id_from_sha256_hex(&computed_hex)?;
        if expected_node_id != metadata.node_id {
            return Err(NetError::Identity(
                "persisted node_id does not match deterministic SHA-256 derivation".to_owned(),
            ));
        }

        let key_path = paths.config_dir.join(&metadata.private_key_file);
        let key_pem = Zeroizing::new(read_bounded_utf8_file(&key_path, MAX_PRIVATE_KEY_BYTES)?);
        let _ = restrict_file_permissions(&key_path)?;

        let parsed_key = PrivateKeyDer::from_pem_slice(key_pem.as_bytes())
            .map_err(|err| NetError::Identity(format!("invalid private key PEM: {err}")))?;
        let PrivateKeyDer::Pkcs8(pkcs8) = parsed_key else {
            return Err(NetError::Identity(
                "persisted private key must be PKCS#8 Ed25519".to_owned(),
            ));
        };
        let private_key_pkcs8_der = Zeroizing::new(pkcs8.secret_pkcs8_der().to_vec());

        let identity = Self {
            metadata,
            cert_sha256_bytes,
            cert_der,
            private_key_pkcs8_der,
        };
        // Verify public/private key match and Ed25519 algorithm via rustls + ring.
        let _ = identity.certified_key()?;
        Ok(identity)
    }
}

/// Encodes PKCS#8 DER bytes as standard PEM (`PRIVATE KEY`) using base64 without exposing raw bytes.
fn encode_pkcs8_private_key_pem(der: &[u8]) -> String {
    use base64::Engine as _;
    let b64 = Zeroizing::new(base64::engine::general_purpose::STANDARD.encode(der));
    let mut pem = String::with_capacity(b64.len() + 64);
    pem.push_str("-----BEGIN PRIVATE KEY-----\n");
    for chunk in b64.as_bytes().chunks(64) {
        if let Ok(line) = std::str::from_utf8(chunk) {
            pem.push_str(line);
            pem.push('\n');
        }
    }
    pem.push_str("-----END PRIVATE KEY-----\n");
    pem
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static DIR_COUNTER: AtomicU64 = AtomicU64::new(1);

    fn temp_paths(tag: &str) -> (PathBuf, RouterPaths) {
        let seq = DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "speedia_identity_{tag}_{}_{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let paths = RouterPaths::from_base_dir(&root);
        (root, paths)
    }

    #[test]
    fn generates_persists_and_reloads_ed25519_identity_with_owner_permissions() {
        let (root, paths) = temp_paths("persist");
        let created = NodeIdentity::load_or_create(&paths, "Desktop GPU")
            .expect("create first-boot identity");

        assert_eq!(created.node_id().len(), NODE_ID_HEX_LEN);
        assert_eq!(
            created.node_id(),
            derive_node_id_from_der(created.cert_der().as_ref())
        );
        assert_eq!(
            created.cert_sha256_hex(),
            cert_der_sha256_hex(created.cert_der().as_ref())
        );

        let key_path = paths.node_private_key_path();
        assert!(key_path.is_file());
        assert!(paths.node_identity_path().is_file());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let key_mode = fs::metadata(&key_path)
                .expect("key meta")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(key_mode, 0o600);
        }

        #[cfg(target_os = "windows")]
        {
            assert!(
                speedia_router_core::has_protected_windows_dacl(&key_path)
                    .expect("inspect key DACL"),
                "private key must have protected owner-only NTFS DACL"
            );
        }

        let reloaded =
            NodeIdentity::load_or_create(&paths, "Ignored Name").expect("reload existing identity");
        assert_eq!(reloaded.node_id(), created.node_id());
        assert_eq!(reloaded.cert_sha256_hex(), created.cert_sha256_hex());
        assert_eq!(reloaded.display_name(), "Desktop GPU");

        let debug_str = format!("{reloaded:?}");
        assert!(debug_str.contains("[REDACTED]"));
        assert!(!debug_str.contains("BEGIN PRIVATE KEY"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_mismatched_private_key_on_reload() {
        let (root, paths) = temp_paths("mismatch");
        let _first = NodeIdentity::load_or_create(&paths, "Node A").expect("create identity A");
        let other = NodeIdentity::generate_ephemeral("Node B").expect("generate other key");
        let other_pem = encode_pkcs8_private_key_pem(&other.private_key_pkcs8_der);
        fs::write(paths.node_private_key_path(), other_pem).expect("swap private key");

        let err = NodeIdentity::load_or_create(&paths, "Node A")
            .expect_err("mismatched private key must fail verification");
        assert!(matches!(err, NetError::Identity(_)));

        let _ = fs::remove_dir_all(&root);
    }
}
