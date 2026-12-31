//! Mandatory TLS 1.3 mutual-TLS (mTLS) LAN transport with live certificate pinning and revocation.
//!
//! Security properties enforced here:
//! - TLS 1.3 only using `rustls` + `ring` (never `aws-lc-rs`, never TLS 1.2).
//! - Session resumption and TLS 1.3 tickets disabled so peer revocations take effect immediately.
//! - Custom client and server certificate verifiers that verify Ed25519 handshake signatures via
//!   `rustls::crypto::verify_tls13_signature` and pin exact SHA-256 leaf fingerprints in constant
//!   time against `PeerStore` (`status == active`).
//! - Fail-closed behavior when `PeerStore` is locked due to a corrupt or newer-schema store.
//! - Concurrency semaphore, handshake/I/O timeouts, strict frame size bounds, `NETWORK_VERSION`
//!   negotiation, and immediate active-session termination on `revoke_peer(node_id)`.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rustls::client::Resumption;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::verify_tls13_signature;
use rustls::server::NoServerSessionStorage;
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, DistinguishedName, ProtocolVersion,
    ServerConfig, SignatureScheme,
};
use rustls_pki_types::{CertificateDer, ServerName, UnixTime};
use speedia_router_core::PeerStore;
use speedia_router_protocol::{
    HelloHandshake, MAX_WIRE_FRAME_BYTES, NETWORK_VERSION, PairedPeerV1, PeerRole, PeerStatus,
    WireError, WireErrorCode, WireMessage, is_network_version_compatible,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex as AsyncMutex, OwnedSemaphorePermit, Semaphore, watch};
use tokio::task::JoinSet;
use tokio::time::timeout;
use tokio_rustls::{TlsAcceptor, TlsConnector};

use crate::identity::{NODE_CERT_DNS_SAN, NodeIdentity, cert_der_sha256};
use crate::lan_filter::LanPolicy;
use crate::{NetError, ring_crypto_provider, tls13_only_versions};

/// Default maximum number of concurrent mTLS LAN sessions per server instance.
pub const DEFAULT_MAX_CONCURRENT_MTLS_CONNS: usize = 64;

/// Default maximum time allowed for TCP + TLS 1.3 + `Hello`/`HelloAck` handshake.
pub const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

/// Default per-frame read timeout on an active mTLS session.
pub const DEFAULT_FRAME_READ_TIMEOUT: Duration = Duration::from_secs(30);

/// Default per-frame write timeout on an active mTLS session.
pub const DEFAULT_FRAME_WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// Runtime configuration and limits for the mTLS LAN transport.
#[derive(Debug, Clone)]
pub struct MtlsConfig {
    pub lan_policy: LanPolicy,
    pub max_concurrent_connections: usize,
    pub handshake_timeout: Duration,
    pub read_timeout: Duration,
    pub write_timeout: Duration,
    pub max_frame_bytes: usize,
    pub local_network_version: String,
    pub capabilities: Vec<String>,
}

impl Default for MtlsConfig {
    fn default() -> Self {
        Self {
            lan_policy: LanPolicy::strict_private_lan(),
            max_concurrent_connections: DEFAULT_MAX_CONCURRENT_MTLS_CONNS,
            handshake_timeout: DEFAULT_HANDSHAKE_TIMEOUT,
            read_timeout: DEFAULT_FRAME_READ_TIMEOUT,
            write_timeout: DEFAULT_FRAME_WRITE_TIMEOUT,
            max_frame_bytes: MAX_WIRE_FRAME_BYTES,
            local_network_version: NETWORK_VERSION.to_owned(),
            capabilities: Vec::new(),
        }
    }
}

impl MtlsConfig {
    /// Returns a validated frame bound capped at [`MAX_WIRE_FRAME_BYTES`].
    pub fn effective_max_frame_bytes(&self) -> usize {
        self.max_frame_bytes.clamp(1, MAX_WIRE_FRAME_BYTES)
    }
}

// ---------------------------------------------------------------------------
// Custom rustls TLS 1.3 Ed25519 pinned certificate verifiers
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct PinnedClientCertVerifier {
    peers: Arc<PeerStore>,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ClientCertVerifier for PinnedClientCertVerifier {
    fn offer_client_auth(&self) -> bool {
        true
    }

    fn client_auth_mandatory(&self) -> bool {
        true
    }

    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        verify_pinned_leaf(&self.peers, end_entity, intermediates)?;
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General(
            "TLS 1.2 is forbidden by SpeedIA Router".to_owned(),
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_ed25519_tls13_sig(message, cert, dss, &self.provider)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
}

#[derive(Debug)]
struct PinnedServerCertVerifier {
    peers: Arc<PeerStore>,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ServerCertVerifier for PinnedServerCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        verify_pinned_leaf(&self.peers, end_entity, intermediates)?;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General(
            "TLS 1.2 is forbidden by SpeedIA Router".to_owned(),
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_ed25519_tls13_sig(message, cert, dss, &self.provider)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
}

fn verify_pinned_leaf(
    peers: &PeerStore,
    end_entity: &CertificateDer<'_>,
    intermediates: &[CertificateDer<'_>],
) -> Result<PairedPeerV1, rustls::Error> {
    if end_entity.is_empty() || !intermediates.is_empty() {
        return Err(rustls::Error::InvalidCertificate(
            CertificateError::BadEncoding,
        ));
    }
    let fp = cert_der_sha256(end_entity.as_ref());
    match peers.lookup_by_fingerprint(&fp) {
        Ok(Some(peer)) if peer.status == PeerStatus::Active => Ok(peer),
        Ok(Some(peer)) if peer.status == PeerStatus::Revoked => {
            Err(rustls::Error::InvalidCertificate(CertificateError::Revoked))
        }
        Ok(_) => Err(rustls::Error::InvalidCertificate(
            CertificateError::UnknownIssuer,
        )),
        Err(_) => Err(rustls::Error::InvalidCertificate(
            CertificateError::ApplicationVerificationFailure,
        )),
    }
}

pub(crate) fn verify_ed25519_tls13_sig(
    message: &[u8],
    cert: &CertificateDer<'_>,
    dss: &DigitallySignedStruct,
    provider: &rustls::crypto::CryptoProvider,
) -> Result<HandshakeSignatureValid, rustls::Error> {
    if dss.scheme != SignatureScheme::ED25519 {
        return Err(rustls::Error::InvalidCertificate(
            CertificateError::BadSignature,
        ));
    }
    verify_tls13_signature(
        message,
        cert,
        dss,
        &provider.signature_verification_algorithms,
    )
}

/// Builds a TLS 1.3-only `ServerConfig` enforcing mandatory mutual Ed25519 pinning against `peers`.
pub fn build_mtls_server_config(
    identity: &NodeIdentity,
    peers: Arc<PeerStore>,
) -> Result<Arc<ServerConfig>, NetError> {
    let provider = ring_crypto_provider();
    let verifier = Arc::new(PinnedClientCertVerifier {
        peers,
        provider: Arc::clone(&provider),
    });

    let mut cfg = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(tls13_only_versions())
        .map_err(|err| NetError::Tls(format!("failed to configure TLS 1.3 server: {err}")))?
        .with_client_cert_verifier(verifier)
        .with_single_cert(vec![identity.cert_der()], identity.private_key_der())
        .map_err(|err| NetError::Tls(format!("failed to attach server identity: {err}")))?;

    // Disable TLS 1.3 tickets and session storage so revocation takes effect on every reconnect.
    cfg.send_tls13_tickets = 0;
    cfg.session_storage = Arc::new(NoServerSessionStorage {});
    Ok(Arc::new(cfg))
}

/// Builds a TLS 1.3-only `ClientConfig` enforcing mandatory mutual Ed25519 pinning against `peers`.
pub fn build_mtls_client_config(
    identity: &NodeIdentity,
    peers: Arc<PeerStore>,
) -> Result<Arc<ClientConfig>, NetError> {
    let provider = ring_crypto_provider();
    let verifier = Arc::new(PinnedServerCertVerifier {
        peers,
        provider: Arc::clone(&provider),
    });

    let mut cfg = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(tls13_only_versions())
        .map_err(|err| NetError::Tls(format!("failed to configure TLS 1.3 client: {err}")))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_auth_cert(vec![identity.cert_der()], identity.private_key_der())
        .map_err(|err| NetError::Tls(format!("failed to attach client identity: {err}")))?;

    cfg.resumption = Resumption::disabled();
    Ok(Arc::new(cfg))
}

// ---------------------------------------------------------------------------
// Active session registry for immediate per-node revocation
// ---------------------------------------------------------------------------

type SessionEntry = (u64, watch::Sender<bool>);
type SessionMap = HashMap<String, Vec<SessionEntry>>;

#[derive(Debug, Default)]
pub(crate) struct ActiveSessionRegistry {
    next_id: AtomicU64,
    sessions: Mutex<SessionMap>,
}

/// Shareable handle that terminates active inbound [`MtlsServer`] sessions for a revoked peer.
#[derive(Clone, Debug)]
pub struct InboundSessionTerminator {
    registry: Arc<ActiveSessionRegistry>,
}

impl InboundSessionTerminator {
    /// Immediately signals all active inbound mTLS sessions belonging to `node_id` to terminate.
    pub fn terminate_peer(&self, node_id: &str) -> usize {
        self.registry.terminate_peer(node_id)
    }
}

impl ActiveSessionRegistry {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn register(&self, node_id: &str) -> (u64, watch::Receiver<bool>) {
        let session_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = watch::channel(false);
        if let Ok(mut map) = self.sessions.lock() {
            map.entry(node_id.to_owned())
                .or_default()
                .push((session_id, tx));
        }
        (session_id, rx)
    }

    pub(crate) fn unregister(&self, node_id: &str, session_id: u64) {
        if let Ok(mut map) = self.sessions.lock()
            && let Some(entries) = map.get_mut(node_id)
        {
            entries.retain(|(id, _)| *id != session_id);
            if entries.is_empty() {
                map.remove(node_id);
            }
        }
    }

    pub(crate) fn terminate_peer(&self, node_id: &str) -> usize {
        let senders = match self.sessions.lock() {
            Ok(mut map) => map.remove(node_id).unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        let count = senders.len();
        for (_, tx) in senders {
            let _ = tx.send(true);
        }
        count
    }

    pub(crate) fn active_count_for(&self, node_id: &str) -> usize {
        self.sessions
            .lock()
            .ok()
            .and_then(|map| map.get(node_id).map(Vec::len))
            .unwrap_or(0)
    }
}

struct SessionRegistrationGuard {
    registry: Arc<ActiveSessionRegistry>,
    node_id: String,
    session_id: u64,
}

impl Drop for SessionRegistrationGuard {
    fn drop(&mut self) {
        self.registry.unregister(&self.node_id, self.session_id);
    }
}

// ---------------------------------------------------------------------------
// Length-prefixed bounded JSON framing over async streams
// ---------------------------------------------------------------------------

pub(crate) async fn write_bounded_frame<S: AsyncWrite + Unpin>(
    stream: &mut S,
    payload: &[u8],
    max_frame_bytes: usize,
) -> Result<(), NetError> {
    if payload.is_empty() || payload.len() > max_frame_bytes {
        return Err(NetError::FrameTooLarge {
            max_bytes: max_frame_bytes,
            actual_bytes: payload.len(),
        });
    }
    let len_u32 = u32::try_from(payload.len()).map_err(|_| NetError::FrameTooLarge {
        max_bytes: max_frame_bytes,
        actual_bytes: payload.len(),
    })?;
    stream
        .write_all(&len_u32.to_be_bytes())
        .await
        .map_err(|err| NetError::Io(err.to_string()))?;
    stream
        .write_all(payload)
        .await
        .map_err(|err| NetError::Io(err.to_string()))?;
    stream
        .flush()
        .await
        .map_err(|err| NetError::Io(err.to_string()))?;
    Ok(())
}

pub(crate) async fn read_bounded_frame<S: AsyncRead + Unpin>(
    stream: &mut S,
    max_frame_bytes: usize,
) -> Result<Vec<u8>, NetError> {
    let mut header = [0_u8; 4];
    match stream.read_exact(&mut header).await {
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => {
            return Err(NetError::ConnectionClosed);
        }
        Err(err) => return Err(NetError::Io(err.to_string())),
    }
    let len = u32::from_be_bytes(header) as usize;
    if len == 0 {
        return Err(NetError::Protocol(
            speedia_router_protocol::ProtocolError::Validation(
                "wire frame length must be > 0".to_owned(),
            ),
        ));
    }
    if len > max_frame_bytes {
        return Err(NetError::FrameTooLarge {
            max_bytes: max_frame_bytes,
            actual_bytes: len,
        });
    }
    let mut buf = vec![0_u8; len];
    match stream.read_exact(&mut buf).await {
        Ok(_) => Ok(buf),
        Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => {
            Err(NetError::ConnectionClosed)
        }
        Err(err) => Err(NetError::Io(err.to_string())),
    }
}

/// Outbound wire envelope allowing bulk benchmark payloads to share an `Arc<[u8]>` buffer
/// across mTLS channels with zero 128 KiB per-chunk cloning.
pub(crate) enum OutboundWireFrame {
    Message(WireMessage),
    SharedNetBenchBulk {
        bench_id: Arc<str>,
        seq: u32,
        payload: Arc<[u8]>,
    },
}

/// Inbound wire envelope allowing bulk benchmark payloads to be drained into a reusable
/// scratch buffer on the Worker without allocating, zeroing, or shifting 128 KiB per chunk.
#[derive(Debug)]
pub(crate) enum InboundWireFrame {
    Message(WireMessage),
    NetBenchBulkMeta {
        bench_id: String,
        seq: u32,
        payload_bytes: u64,
    },
}

impl From<WireMessage> for OutboundWireFrame {
    fn from(msg: WireMessage) -> Self {
        Self::Message(msg)
    }
}

/// Binary fast-path frame tag for raw incompressible `WireMessage::NetBenchBulk` payloads.
/// JSON `WireMessage` frames always begin with `b'{'` (`0x7B`), so `0x01` is unambiguous.
const NET_BENCH_BINARY_FRAME_TAG: u8 = 0x01;

/// Encodes a length-prefixed `NetBenchBulk` binary frame into a reusable `scratch` buffer and
/// sends it in a single `write_all` call so TLS 1.3 emits full-sized bulk records with zero
/// tiny 4-byte length-prefix record overhead.
async fn write_net_bench_bulk_into<S: AsyncWrite + Unpin>(
    stream: &mut S,
    scratch: &mut Vec<u8>,
    bench_id: &str,
    seq: u32,
    payload: &[u8],
    max_frame_bytes: usize,
) -> Result<(), NetError> {
    speedia_router_protocol::validate_identifier_text(
        "net_bench_bulk.bench_id",
        bench_id,
        64,
        false,
    )?;
    if payload.is_empty() || payload.len() > speedia_router_protocol::MAX_NET_BENCH_PAYLOAD_BYTES {
        return Err(NetError::Protocol(
            speedia_router_protocol::ProtocolError::Validation(format!(
                "net_bench_bulk.payload length {} must be in 1..={}",
                payload.len(),
                speedia_router_protocol::MAX_NET_BENCH_PAYLOAD_BYTES
            )),
        ));
    }
    let id_bytes = bench_id.as_bytes();
    let id_len = u8::try_from(id_bytes.len()).map_err(|_| {
        NetError::Protocol(speedia_router_protocol::ProtocolError::Validation(
            "net_bench_bulk.bench_id exceeds binary header limit".to_owned(),
        ))
    })?;
    let total_len = 2_usize
        .saturating_add(id_bytes.len())
        .saturating_add(4)
        .saturating_add(payload.len());
    if total_len > max_frame_bytes {
        return Err(NetError::FrameTooLarge {
            max_bytes: max_frame_bytes,
            actual_bytes: total_len,
        });
    }
    let len_u32 = u32::try_from(total_len).map_err(|_| NetError::FrameTooLarge {
        max_bytes: max_frame_bytes,
        actual_bytes: total_len,
    })?;
    scratch.clear();
    scratch.reserve(4_usize.saturating_add(total_len));
    scratch.extend_from_slice(&len_u32.to_be_bytes());
    scratch.push(NET_BENCH_BINARY_FRAME_TAG);
    scratch.push(id_len);
    scratch.extend_from_slice(id_bytes);
    scratch.extend_from_slice(&seq.to_be_bytes());
    scratch.extend_from_slice(payload);
    stream
        .write_all(scratch)
        .await
        .map_err(|err| NetError::Io(err.to_string()))?;
    stream
        .flush()
        .await
        .map_err(|err| NetError::Io(err.to_string()))?;
    Ok(())
}

async fn write_wire_message<S: AsyncWrite + Unpin>(
    stream: &mut S,
    msg: &WireMessage,
    max_frame_bytes: usize,
) -> Result<(), NetError> {
    if let WireMessage::NetBenchBulk(bulk) = msg {
        let mut scratch = Vec::new();
        return write_net_bench_bulk_into(
            stream,
            &mut scratch,
            &bulk.bench_id,
            bulk.seq,
            &bulk.payload,
            max_frame_bytes,
        )
        .await;
    }

    let encoded = msg.to_bounded_json()?;
    write_bounded_frame(stream, encoded.as_bytes(), max_frame_bytes).await
}

async fn write_outbound_frame<S: AsyncWrite + Unpin>(
    stream: &mut S,
    scratch: &mut Vec<u8>,
    frame: &OutboundWireFrame,
    max_frame_bytes: usize,
) -> Result<(), NetError> {
    match frame {
        OutboundWireFrame::Message(WireMessage::NetBenchBulk(bulk)) => {
            write_net_bench_bulk_into(
                stream,
                scratch,
                &bulk.bench_id,
                bulk.seq,
                &bulk.payload,
                max_frame_bytes,
            )
            .await
        }
        OutboundWireFrame::SharedNetBenchBulk {
            bench_id,
            seq,
            payload,
        } => {
            write_net_bench_bulk_into(stream, scratch, bench_id, *seq, payload, max_frame_bytes)
                .await
        }
        OutboundWireFrame::Message(msg) => {
            let encoded = msg.to_bounded_json()?;
            write_bounded_frame(stream, encoded.as_bytes(), max_frame_bytes).await
        }
    }
}

async fn read_wire_message<S: AsyncRead + Unpin>(
    stream: &mut S,
    max_frame_bytes: usize,
) -> Result<WireMessage, NetError> {
    let raw = read_bounded_frame(stream, max_frame_bytes).await?;
    decode_wire_message(raw)
}

async fn read_exact_mapped<S: AsyncRead + Unpin>(
    stream: &mut S,
    buf: &mut [u8],
) -> Result<(), NetError> {
    match stream.read_exact(buf).await {
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => {
            Err(NetError::ConnectionClosed)
        }
        Err(err) => Err(NetError::Io(err.to_string())),
    }
}

async fn read_frame_length_idle<S: AsyncRead + Unpin>(
    stream: &mut S,
    max_frame_bytes: usize,
    body_timeout: Duration,
) -> Result<usize, NetError> {
    let mut header = [0_u8; 4];
    // Wait idly for the first byte of the length prefix; once any byte arrives, bound the
    // remaining 3 header bytes and payload under `body_timeout` to block partial-header stalls.
    read_exact_mapped(stream, &mut header[..1]).await?;
    match timeout(body_timeout, read_exact_mapped(stream, &mut header[1..])).await {
        Ok(Ok(())) => {}
        Ok(Err(err)) => return Err(err),
        Err(_) => return Err(NetError::Timeout("mTLS frame header read timed out")),
    }
    let len = u32::from_be_bytes(header) as usize;
    if len == 0 {
        return Err(NetError::Protocol(
            speedia_router_protocol::ProtocolError::Validation(
                "wire frame length must be > 0".to_owned(),
            ),
        ));
    }
    if len > max_frame_bytes {
        return Err(NetError::FrameTooLarge {
            max_bytes: max_frame_bytes,
            actual_bytes: len,
        });
    }
    Ok(len)
}

async fn read_wire_message_idle<S: AsyncRead + Unpin>(
    stream: &mut S,
    max_frame_bytes: usize,
    body_timeout: Duration,
) -> Result<WireMessage, NetError> {
    let len = read_frame_length_idle(stream, max_frame_bytes, body_timeout).await?;
    let mut buf = vec![0_u8; len];
    match timeout(body_timeout, read_exact_mapped(stream, &mut buf)).await {
        Ok(Ok(())) => decode_wire_message(buf),
        Ok(Err(err)) => Err(err),
        Err(_) => Err(NetError::Timeout("mTLS frame body read timed out")),
    }
}

async fn read_inbound_frame_body<S: AsyncRead + Unpin>(
    stream: &mut S,
    len: usize,
    read_scratch: &mut Vec<u8>,
) -> Result<InboundWireFrame, NetError> {
    let mut tag = [0_u8; 1];
    read_exact_mapped(stream, &mut tag).await?;
    if tag[0] == NET_BENCH_BINARY_FRAME_TAG {
        if len < 2 {
            return Err(NetError::Protocol(
                speedia_router_protocol::ProtocolError::Validation(
                    "truncated binary net_bench frame header".to_owned(),
                ),
            ));
        }
        let mut id_len_buf = [0_u8; 1];
        read_exact_mapped(stream, &mut id_len_buf).await?;
        let id_len = usize::from(id_len_buf[0]);
        let header_len = 2_usize.saturating_add(id_len).saturating_add(4);
        if id_len == 0 || id_len > 64 || len <= header_len {
            return Err(NetError::Protocol(
                speedia_router_protocol::ProtocolError::Validation(
                    "invalid binary net_bench frame header".to_owned(),
                ),
            ));
        }
        let mut hdr = [0_u8; 68];
        read_exact_mapped(stream, &mut hdr[..id_len + 4]).await?;
        let bench_id = std::str::from_utf8(&hdr[..id_len])
            .map_err(|_| {
                NetError::Protocol(speedia_router_protocol::ProtocolError::Validation(
                    "binary net_bench bench_id is not valid UTF-8".to_owned(),
                ))
            })?
            .to_owned();
        speedia_router_protocol::validate_identifier_text(
            "net_bench_bulk.bench_id",
            &bench_id,
            64,
            false,
        )?;
        let payload_len = len - header_len;
        if payload_len == 0 || payload_len > speedia_router_protocol::MAX_NET_BENCH_PAYLOAD_BYTES {
            return Err(NetError::Protocol(
                speedia_router_protocol::ProtocolError::Validation(format!(
                    "net_bench_bulk.payload length {payload_len} must be in 1..={}",
                    speedia_router_protocol::MAX_NET_BENCH_PAYLOAD_BYTES
                )),
            ));
        }
        let seq_bytes: [u8; 4] = hdr[id_len..id_len + 4].try_into().map_err(|_| {
            NetError::Protocol(speedia_router_protocol::ProtocolError::Validation(
                "invalid binary net_bench sequence header".to_owned(),
            ))
        })?;
        let seq = u32::from_be_bytes(seq_bytes);

        // Drain the full encrypted+decrypted payload through a reusable 64 KiB buffer so the
        // Worker avoids allocating, zeroing, and shifting 128 KiB per chunk.
        const DRAIN_CHUNK_CAP: usize = 65_536;
        if read_scratch.len() < DRAIN_CHUNK_CAP {
            read_scratch.resize(DRAIN_CHUNK_CAP, 0);
        }
        let mut remaining = payload_len;
        while remaining > 0 {
            let take = remaining.min(read_scratch.len());
            read_exact_mapped(stream, &mut read_scratch[..take]).await?;
            remaining -= take;
        }
        return Ok(InboundWireFrame::NetBenchBulkMeta {
            bench_id,
            seq,
            payload_bytes: payload_len as u64,
        });
    }

    let mut buf = vec![0_u8; len];
    buf[0] = tag[0];
    if len > 1 {
        read_exact_mapped(stream, &mut buf[1..]).await?;
    }
    decode_wire_message(buf).map(InboundWireFrame::Message)
}

async fn read_inbound_frame_idle<S: AsyncRead + Unpin>(
    stream: &mut S,
    max_frame_bytes: usize,
    body_timeout: Duration,
    read_scratch: &mut Vec<u8>,
) -> Result<InboundWireFrame, NetError> {
    let len = read_frame_length_idle(stream, max_frame_bytes, body_timeout).await?;
    match timeout(
        body_timeout,
        read_inbound_frame_body(stream, len, read_scratch),
    )
    .await
    {
        Ok(inner) => inner,
        Err(_) => Err(NetError::Timeout("mTLS frame body read timed out")),
    }
}

fn decode_wire_message(mut raw: Vec<u8>) -> Result<WireMessage, NetError> {
    if raw.first() == Some(&NET_BENCH_BINARY_FRAME_TAG) {
        let Some(&id_len_byte) = raw.get(1) else {
            return Err(NetError::Protocol(
                speedia_router_protocol::ProtocolError::Validation(
                    "truncated binary net_bench frame header".to_owned(),
                ),
            ));
        };
        let id_len = usize::from(id_len_byte);
        let header_len = 2_usize.saturating_add(id_len).saturating_add(4);
        if id_len == 0 || id_len > 64 || raw.len() <= header_len {
            return Err(NetError::Protocol(
                speedia_router_protocol::ProtocolError::Validation(
                    "invalid binary net_bench frame header".to_owned(),
                ),
            ));
        }
        let bench_id = String::from_utf8(raw[2..2 + id_len].to_vec()).map_err(|_| {
            NetError::Protocol(speedia_router_protocol::ProtocolError::Validation(
                "binary net_bench bench_id is not valid UTF-8".to_owned(),
            ))
        })?;
        let seq_offset = 2 + id_len;
        let seq = u32::from_be_bytes([
            raw[seq_offset],
            raw[seq_offset + 1],
            raw[seq_offset + 2],
            raw[seq_offset + 3],
        ]);
        raw.drain(..header_len);
        let msg = WireMessage::NetBenchBulk(speedia_router_protocol::NetBenchBulk {
            bench_id,
            seq,
            payload: raw,
        });
        msg.validate()?;
        return Ok(msg);
    }

    let text = String::from_utf8(raw).map_err(|_| {
        NetError::Protocol(speedia_router_protocol::ProtocolError::InvalidJson(
            "wire frame is not valid UTF-8".to_owned(),
        ))
    })?;
    Ok(WireMessage::from_bounded_json(&text)?)
}

async fn wait_for_revocation(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow() {
        return;
    }
    loop {
        if rx.changed().await.is_err() {
            // Sender dropped without setting true; never falsely trigger revocation.
            std::future::pending::<()>().await;
        }
        if *rx.borrow() {
            return;
        }
    }
}

// ---------------------------------------------------------------------------
// Authenticated mTLS Session
// ---------------------------------------------------------------------------

enum MtlsStream {
    Server(Box<tokio_rustls::server::TlsStream<TcpStream>>),
    Client(Box<tokio_rustls::client::TlsStream<TcpStream>>),
}

impl MtlsStream {
    async fn write_message(
        &mut self,
        msg: &WireMessage,
        max_frame_bytes: usize,
    ) -> Result<(), NetError> {
        match self {
            Self::Server(s) => write_wire_message(s.as_mut(), msg, max_frame_bytes).await,
            Self::Client(s) => write_wire_message(s.as_mut(), msg, max_frame_bytes).await,
        }
    }

    async fn write_net_bench_bulk(
        &mut self,
        scratch: &mut Vec<u8>,
        bench_id: &str,
        seq: u32,
        payload: &[u8],
        max_frame_bytes: usize,
    ) -> Result<(), NetError> {
        match self {
            Self::Server(s) => {
                write_net_bench_bulk_into(
                    s.as_mut(),
                    scratch,
                    bench_id,
                    seq,
                    payload,
                    max_frame_bytes,
                )
                .await
            }
            Self::Client(s) => {
                write_net_bench_bulk_into(
                    s.as_mut(),
                    scratch,
                    bench_id,
                    seq,
                    payload,
                    max_frame_bytes,
                )
                .await
            }
        }
    }

    async fn read_message(&mut self, max_frame_bytes: usize) -> Result<WireMessage, NetError> {
        match self {
            Self::Server(s) => read_wire_message(s.as_mut(), max_frame_bytes).await,
            Self::Client(s) => read_wire_message(s.as_mut(), max_frame_bytes).await,
        }
    }

    async fn shutdown(&mut self) {
        match self {
            Self::Server(s) => {
                let _ = s.shutdown().await;
            }
            Self::Client(s) => {
                let _ = s.shutdown().await;
            }
        }
    }
}

enum MtlsReadHalf {
    Server(tokio::io::ReadHalf<tokio_rustls::server::TlsStream<TcpStream>>),
    Client(tokio::io::ReadHalf<tokio_rustls::client::TlsStream<TcpStream>>),
}

impl MtlsReadHalf {
    async fn read_message(&mut self, max_frame_bytes: usize) -> Result<WireMessage, NetError> {
        match self {
            Self::Server(s) => read_wire_message(s, max_frame_bytes).await,
            Self::Client(s) => read_wire_message(s, max_frame_bytes).await,
        }
    }

    async fn read_message_idle(
        &mut self,
        max_frame_bytes: usize,
        body_timeout: Duration,
    ) -> Result<WireMessage, NetError> {
        match self {
            Self::Server(s) => read_wire_message_idle(s, max_frame_bytes, body_timeout).await,
            Self::Client(s) => read_wire_message_idle(s, max_frame_bytes, body_timeout).await,
        }
    }

    async fn read_inbound_frame_idle(
        &mut self,
        max_frame_bytes: usize,
        body_timeout: Duration,
        read_scratch: &mut Vec<u8>,
    ) -> Result<InboundWireFrame, NetError> {
        match self {
            Self::Server(s) => {
                read_inbound_frame_idle(s, max_frame_bytes, body_timeout, read_scratch).await
            }
            Self::Client(s) => {
                read_inbound_frame_idle(s, max_frame_bytes, body_timeout, read_scratch).await
            }
        }
    }
}

enum MtlsWriteHalf {
    Server(tokio::io::WriteHalf<tokio_rustls::server::TlsStream<TcpStream>>),
    Client(tokio::io::WriteHalf<tokio_rustls::client::TlsStream<TcpStream>>),
}

impl MtlsWriteHalf {
    async fn write_message(
        &mut self,
        msg: &WireMessage,
        max_frame_bytes: usize,
    ) -> Result<(), NetError> {
        match self {
            Self::Server(s) => write_wire_message(s, msg, max_frame_bytes).await,
            Self::Client(s) => write_wire_message(s, msg, max_frame_bytes).await,
        }
    }

    async fn write_outbound_frame(
        &mut self,
        scratch: &mut Vec<u8>,
        frame: &OutboundWireFrame,
        max_frame_bytes: usize,
    ) -> Result<(), NetError> {
        match self {
            Self::Server(s) => write_outbound_frame(s, scratch, frame, max_frame_bytes).await,
            Self::Client(s) => write_outbound_frame(s, scratch, frame, max_frame_bytes).await,
        }
    }

    async fn shutdown(&mut self) {
        match self {
            Self::Server(s) => {
                let _ = s.shutdown().await;
            }
            Self::Client(s) => {
                let _ = s.shutdown().await;
            }
        }
    }
}

/// Authenticated, mutually pinned TLS 1.3 LAN session after successful `Hello`/`HelloAck`.
pub struct MtlsSession {
    stream: MtlsStream,
    peer: PairedPeerV1,
    peer_hello: HelloHandshake,
    peer_addr: SocketAddr,
    read_timeout: Duration,
    write_timeout: Duration,
    max_frame_bytes: usize,
    frame_scratch: Vec<u8>,
    revoke_rx: watch::Receiver<bool>,
    _registration: Option<Arc<SessionRegistrationGuard>>,
    _conn_permit: Option<Arc<OwnedSemaphorePermit>>,
}

/// Read half of a split [`MtlsSession`] for full-duplex multiplexed streaming and cancellation.
pub struct MtlsSessionReader {
    reader: MtlsReadHalf,
    peer: PairedPeerV1,
    peer_hello: HelloHandshake,
    peer_addr: SocketAddr,
    read_timeout: Duration,
    max_frame_bytes: usize,
    read_scratch: Vec<u8>,
    revoke_rx: watch::Receiver<bool>,
    _registration: Option<Arc<SessionRegistrationGuard>>,
    _conn_permit: Option<Arc<OwnedSemaphorePermit>>,
}

/// Write half of a split [`MtlsSession`] for full-duplex multiplexed streaming and cancellation.
pub struct MtlsSessionWriter {
    writer: MtlsWriteHalf,
    peer: PairedPeerV1,
    peer_hello: HelloHandshake,
    peer_addr: SocketAddr,
    write_timeout: Duration,
    max_frame_bytes: usize,
    frame_scratch: Vec<u8>,
    revoke_rx: watch::Receiver<bool>,
    _registration: Option<Arc<SessionRegistrationGuard>>,
    _conn_permit: Option<Arc<OwnedSemaphorePermit>>,
}

impl std::fmt::Debug for MtlsSessionReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MtlsSessionReader")
            .field("peer_node_id", &self.peer.node_id)
            .field("peer_addr", &self.peer_addr)
            .field("revoked", &self.is_revoked())
            .finish()
    }
}

impl std::fmt::Debug for MtlsSessionWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MtlsSessionWriter")
            .field("peer_node_id", &self.peer.node_id)
            .field("peer_addr", &self.peer_addr)
            .field("revoked", &self.is_revoked())
            .finish()
    }
}

impl MtlsSessionReader {
    /// Returns the authenticated peer record from `PeerStore`.
    pub fn peer(&self) -> &PairedPeerV1 {
        &self.peer
    }

    /// Returns the `Hello`/`HelloAck` metadata negotiated with the peer.
    pub fn peer_hello(&self) -> &HelloHandshake {
        &self.peer_hello
    }

    /// Returns the remote socket address.
    pub fn peer_addr(&self) -> SocketAddr {
        self.peer_addr
    }

    /// Returns `true` if this peer has been revoked since the session started.
    pub fn is_revoked(&self) -> bool {
        *self.revoke_rx.borrow()
    }

    /// Receives the next bounded [`WireMessage`], enforcing `read_timeout` across the whole frame.
    pub async fn recv_message(&mut self) -> Result<WireMessage, NetError> {
        if self.is_revoked() {
            return Err(NetError::PeerRevoked {
                node_id: self.peer.node_id.clone(),
            });
        }

        let max_bytes = self.max_frame_bytes;
        let read_timeout = self.read_timeout;
        tokio::select! {
            biased;
            () = wait_for_revocation(&mut self.revoke_rx) => {
                Err(NetError::PeerRevoked {
                    node_id: self.peer.node_id.clone(),
                })
            }
            res = timeout(read_timeout, self.reader.read_message(max_bytes)) => {
                match res {
                    Ok(inner) => inner,
                    Err(_) => Err(NetError::Timeout("mTLS frame read timed out")),
                }
            }
        }
    }

    /// Waits indefinitely for the next frame header (waking immediately on peer revocation),
    /// then enforces `read_timeout` on the remaining frame body to prevent slowloris stalls.
    pub async fn recv_message_idle(&mut self) -> Result<WireMessage, NetError> {
        if self.is_revoked() {
            return Err(NetError::PeerRevoked {
                node_id: self.peer.node_id.clone(),
            });
        }

        let max_bytes = self.max_frame_bytes;
        let body_timeout = self.read_timeout;
        tokio::select! {
            biased;
            () = wait_for_revocation(&mut self.revoke_rx) => {
                Err(NetError::PeerRevoked {
                    node_id: self.peer.node_id.clone(),
                })
            }
            res = self.reader.read_message_idle(max_bytes, body_timeout) => res,
        }
    }

    /// Waits indefinitely for the next inbound wire frame, draining binary `NetBenchBulk`
    /// payloads into a reusable scratch buffer to avoid 128 KiB per-chunk allocations.
    pub(crate) async fn recv_inbound_frame_idle(&mut self) -> Result<InboundWireFrame, NetError> {
        if self.is_revoked() {
            return Err(NetError::PeerRevoked {
                node_id: self.peer.node_id.clone(),
            });
        }

        let max_bytes = self.max_frame_bytes;
        let body_timeout = self.read_timeout;
        tokio::select! {
            biased;
            () = wait_for_revocation(&mut self.revoke_rx) => {
                Err(NetError::PeerRevoked {
                    node_id: self.peer.node_id.clone(),
                })
            }
            res = self.reader.read_inbound_frame_idle(
                max_bytes,
                body_timeout,
                &mut self.read_scratch,
            ) => res,
        }
    }
}

impl MtlsSessionWriter {
    /// Returns the authenticated peer record from `PeerStore`.
    pub fn peer(&self) -> &PairedPeerV1 {
        &self.peer
    }

    /// Returns the `Hello`/`HelloAck` metadata negotiated with the peer.
    pub fn peer_hello(&self) -> &HelloHandshake {
        &self.peer_hello
    }

    /// Returns the remote socket address.
    pub fn peer_addr(&self) -> SocketAddr {
        self.peer_addr
    }

    /// Returns `true` if this peer has been revoked since the session started.
    pub fn is_revoked(&self) -> bool {
        *self.revoke_rx.borrow()
    }

    /// Sends a bounded [`WireMessage`] over the mTLS channel, aborting immediately if revoked.
    pub async fn send_message(&mut self, msg: &WireMessage) -> Result<(), NetError> {
        if self.is_revoked() {
            self.writer.shutdown().await;
            return Err(NetError::PeerRevoked {
                node_id: self.peer.node_id.clone(),
            });
        }

        let max_bytes = self.max_frame_bytes;
        let write_timeout = self.write_timeout;
        tokio::select! {
            biased;
            () = wait_for_revocation(&mut self.revoke_rx) => {
                self.writer.shutdown().await;
                Err(NetError::PeerRevoked {
                    node_id: self.peer.node_id.clone(),
                })
            }
            res = timeout(write_timeout, self.writer.write_message(msg, max_bytes)) => {
                match res {
                    Ok(inner) => inner,
                    Err(_) => Err(NetError::Timeout("mTLS frame write timed out")),
                }
            }
        }
    }

    /// Sends an [`OutboundWireFrame`] reusing `frame_scratch` for bulk benchmark payloads.
    pub(crate) async fn send_outbound_frame(
        &mut self,
        frame: &OutboundWireFrame,
    ) -> Result<(), NetError> {
        if self.is_revoked() {
            self.writer.shutdown().await;
            return Err(NetError::PeerRevoked {
                node_id: self.peer.node_id.clone(),
            });
        }

        let max_bytes = self.max_frame_bytes;
        let write_timeout = self.write_timeout;
        tokio::select! {
            biased;
            () = wait_for_revocation(&mut self.revoke_rx) => {
                self.writer.shutdown().await;
                Err(NetError::PeerRevoked {
                    node_id: self.peer.node_id.clone(),
                })
            }
            res = timeout(
                write_timeout,
                self.writer.write_outbound_frame(&mut self.frame_scratch, frame, max_bytes),
            ) => {
                match res {
                    Ok(inner) => inner,
                    Err(_) => Err(NetError::Timeout("mTLS frame write timed out")),
                }
            }
        }
    }

    /// Gracefully shuts down the underlying TLS write half.
    pub async fn shutdown(&mut self) {
        self.writer.shutdown().await;
    }
}

impl std::fmt::Debug for MtlsSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MtlsSession")
            .field("peer_node_id", &self.peer.node_id)
            .field("peer_addr", &self.peer_addr)
            .field("revoked", &self.is_revoked())
            .finish()
    }
}

impl MtlsSession {
    /// Returns the authenticated peer record from `PeerStore`.
    pub fn peer(&self) -> &PairedPeerV1 {
        &self.peer
    }

    /// Returns the `Hello`/`HelloAck` metadata negotiated with the peer.
    pub fn peer_hello(&self) -> &HelloHandshake {
        &self.peer_hello
    }

    /// Returns the remote socket address.
    pub fn peer_addr(&self) -> SocketAddr {
        self.peer_addr
    }

    /// Returns `true` if this peer has been revoked since the session started.
    pub fn is_revoked(&self) -> bool {
        *self.revoke_rx.borrow()
    }

    /// Sends a bounded [`WireMessage`] over the mTLS channel, aborting immediately if revoked.
    pub async fn send_message(&mut self, msg: &WireMessage) -> Result<(), NetError> {
        if self.is_revoked() {
            self.stream.shutdown().await;
            return Err(NetError::PeerRevoked {
                node_id: self.peer.node_id.clone(),
            });
        }

        let max_bytes = self.max_frame_bytes;
        let write_timeout = self.write_timeout;
        tokio::select! {
            biased;
            () = wait_for_revocation(&mut self.revoke_rx) => {
                self.stream.shutdown().await;
                Err(NetError::PeerRevoked {
                    node_id: self.peer.node_id.clone(),
                })
            }
            res = timeout(write_timeout, self.stream.write_message(msg, max_bytes)) => {
                match res {
                    Ok(inner) => inner,
                    Err(_) => Err(NetError::Timeout("mTLS frame write timed out")),
                }
            }
        }
    }

    /// Sends a raw binary `NetBenchBulk` frame reusing `frame_scratch` without cloning `payload`.
    pub(crate) async fn send_net_bench_bulk(
        &mut self,
        bench_id: &str,
        seq: u32,
        payload: &[u8],
    ) -> Result<(), NetError> {
        if self.is_revoked() {
            self.stream.shutdown().await;
            return Err(NetError::PeerRevoked {
                node_id: self.peer.node_id.clone(),
            });
        }

        let max_bytes = self.max_frame_bytes;
        let write_timeout = self.write_timeout;
        tokio::select! {
            biased;
            () = wait_for_revocation(&mut self.revoke_rx) => {
                self.stream.shutdown().await;
                Err(NetError::PeerRevoked {
                    node_id: self.peer.node_id.clone(),
                })
            }
            res = timeout(
                write_timeout,
                self.stream.write_net_bench_bulk(
                    &mut self.frame_scratch,
                    bench_id,
                    seq,
                    payload,
                    max_bytes,
                ),
            ) => {
                match res {
                    Ok(inner) => inner,
                    Err(_) => Err(NetError::Timeout("mTLS frame write timed out")),
                }
            }
        }
    }

    /// Receives a bounded [`WireMessage`] over the mTLS channel, closing immediately if revoked.
    pub async fn recv_message(&mut self) -> Result<WireMessage, NetError> {
        if self.is_revoked() {
            self.stream.shutdown().await;
            return Err(NetError::PeerRevoked {
                node_id: self.peer.node_id.clone(),
            });
        }

        let max_bytes = self.max_frame_bytes;
        let read_timeout = self.read_timeout;
        tokio::select! {
            biased;
            () = wait_for_revocation(&mut self.revoke_rx) => {
                self.stream.shutdown().await;
                Err(NetError::PeerRevoked {
                    node_id: self.peer.node_id.clone(),
                })
            }
            res = timeout(read_timeout, self.stream.read_message(max_bytes)) => {
                match res {
                    Ok(inner) => inner,
                    Err(_) => Err(NetError::Timeout("mTLS frame read timed out")),
                }
            }
        }
    }

    /// Gracefully shuts down the underlying TLS stream.
    pub async fn shutdown(mut self) {
        self.stream.shutdown().await;
    }

    /// Splits this authenticated session into independent full-duplex read and write halves.
    pub fn into_split(self) -> (MtlsSessionReader, MtlsSessionWriter) {
        let (reader, writer) = match self.stream {
            MtlsStream::Server(s) => {
                let (r, w) = tokio::io::split(*s);
                (MtlsReadHalf::Server(r), MtlsWriteHalf::Server(w))
            }
            MtlsStream::Client(s) => {
                let (r, w) = tokio::io::split(*s);
                (MtlsReadHalf::Client(r), MtlsWriteHalf::Client(w))
            }
        };

        let read_half = MtlsSessionReader {
            reader,
            peer: self.peer.clone(),
            peer_hello: self.peer_hello.clone(),
            peer_addr: self.peer_addr,
            read_timeout: self.read_timeout,
            max_frame_bytes: self.max_frame_bytes,
            read_scratch: Vec::new(),
            revoke_rx: self.revoke_rx.clone(),
            _registration: self._registration.clone(),
            _conn_permit: self._conn_permit.clone(),
        };
        let write_half = MtlsSessionWriter {
            writer,
            peer: self.peer,
            peer_hello: self.peer_hello,
            peer_addr: self.peer_addr,
            write_timeout: self.write_timeout,
            max_frame_bytes: self.max_frame_bytes,
            frame_scratch: self.frame_scratch,
            revoke_rx: self.revoke_rx,
            _registration: self._registration,
            _conn_permit: self._conn_permit,
        };
        (read_half, write_half)
    }
}

// ---------------------------------------------------------------------------
// mTLS Server & Client
// ---------------------------------------------------------------------------

/// Accepted incoming TCP socket holding a concurrency permit while the TLS 1.3 mTLS and
/// `Hello`/`HelloAck` handshake run concurrently on a spawned task.
pub struct PendingMtlsHandshake {
    tcp: TcpStream,
    peer_addr: SocketAddr,
    permit: OwnedSemaphorePermit,
    acceptor: TlsAcceptor,
    identity: Arc<NodeIdentity>,
    peers: Arc<PeerStore>,
    role: PeerRole,
    config: MtlsConfig,
    registry: Arc<ActiveSessionRegistry>,
}

impl PendingMtlsHandshake {
    /// Returns the validated private-LAN address of the connecting peer.
    pub fn peer_addr(&self) -> SocketAddr {
        self.peer_addr
    }

    /// Completes the TLS 1.3 handshake, certificate pinning, `Hello`/`HelloAck` exchange,
    /// `node_id` and `role` verification, and `NETWORK_VERSION` negotiation.
    pub async fn complete_handshake(self) -> Result<MtlsSession, NetError> {
        let max_bytes = self.config.effective_max_frame_bytes();
        let handshake_timeout = self.config.handshake_timeout;

        let mut tls_stream = timeout(handshake_timeout, self.acceptor.accept(self.tcp))
            .await
            .map_err(|_| NetError::Timeout("mTLS server handshake timed out"))?
            .map_err(|err| NetError::Tls(format!("mTLS server handshake failed: {err}")))?;

        let (_, conn) = tls_stream.get_ref();
        if conn.protocol_version() != Some(ProtocolVersion::TLSv1_3) {
            return Err(NetError::Tls(
                "mTLS peer did not negotiate TLS 1.3".to_owned(),
            ));
        }

        let peer_cert = conn
            .peer_certificates()
            .and_then(|chain| chain.first())
            .ok_or_else(|| NetError::Tls("peer did not present a client certificate".to_owned()))?;
        let peer_fp = cert_der_sha256(peer_cert.as_ref());
        let peer = self
            .peers
            .verify_active_fingerprint(&peer_fp)?
            .ok_or_else(|| NetError::Unauthorized("peer certificate is not active".to_owned()))?;

        // Protocol-level Hello / HelloAck + NETWORK_VERSION negotiation.
        let hello_msg = timeout(
            handshake_timeout,
            read_wire_message(&mut tls_stream, max_bytes),
        )
        .await
        .map_err(|_| NetError::Timeout("waiting for peer Hello timed out"))??;

        let WireMessage::Hello(peer_hello) = hello_msg else {
            return Err(NetError::Handshake(
                "expected Hello as first wire frame after mTLS".to_owned(),
            ));
        };

        if peer_hello.node_id != peer.node_id {
            let err_frame = WireMessage::Error(WireError {
                code: WireErrorCode::Unauthorized,
                message: "Hello node_id does not match authenticated certificate identity"
                    .to_owned(),
                request_id: None,
                retryable: false,
            });
            let _ = timeout(
                self.config.write_timeout,
                write_wire_message(&mut tls_stream, &err_frame, max_bytes),
            )
            .await;
            return Err(NetError::Unauthorized(
                "peer Hello node_id mismatch with authenticated certificate".to_owned(),
            ));
        }

        if peer_hello.role != peer.role {
            let err_frame = WireMessage::Error(WireError {
                code: WireErrorCode::Unauthorized,
                message: "Hello role does not match pinned peer role".to_owned(),
                request_id: None,
                retryable: false,
            });
            let _ = timeout(
                self.config.write_timeout,
                write_wire_message(&mut tls_stream, &err_frame, max_bytes),
            )
            .await;
            return Err(NetError::Unauthorized(format!(
                "peer Hello role '{:?}' does not match pinned role '{:?}'",
                peer_hello.role, peer.role
            )));
        }

        if !is_network_version_compatible(
            &self.config.local_network_version,
            &peer_hello.network_version,
        ) {
            let err_frame = WireMessage::Error(WireError {
                code: WireErrorCode::IncompatibleNetworkVersion,
                message: format!(
                    "incompatible network_version '{}' (server expects compatible with '{}')",
                    peer_hello.network_version, self.config.local_network_version
                ),
                request_id: None,
                retryable: false,
            });
            let _ = timeout(
                self.config.write_timeout,
                write_wire_message(&mut tls_stream, &err_frame, max_bytes),
            )
            .await;
            return Err(NetError::IncompatibleNetworkVersion {
                local: self.config.local_network_version.clone(),
                remote: peer_hello.network_version,
            });
        }

        let ack = WireMessage::HelloAck(HelloHandshake {
            network_version: self.config.local_network_version.clone(),
            node_id: self.identity.node_id().to_owned(),
            display_name: self.identity.display_name().to_owned(),
            role: self.role,
            capabilities: self.config.capabilities.clone(),
        });
        timeout(
            handshake_timeout,
            write_wire_message(&mut tls_stream, &ack, max_bytes),
        )
        .await
        .map_err(|_| NetError::Timeout("sending HelloAck timed out"))??;

        // Re-check revocation after registration to eliminate any race between handshake and revoke.
        let (session_id, revoke_rx) = self.registry.register(&peer.node_id);
        let registration = SessionRegistrationGuard {
            registry: Arc::clone(&self.registry),
            node_id: peer.node_id.clone(),
            session_id,
        };
        if self.peers.verify_active_fingerprint(&peer_fp)?.is_none() {
            let _ = tls_stream.shutdown().await;
            return Err(NetError::PeerRevoked {
                node_id: peer.node_id,
            });
        }

        tracing::info!(
            peer_node_id = %peer.node_id,
            peer_addr = %self.peer_addr,
            remote_network_version = %peer_hello.network_version,
            "accepted authenticated mTLS LAN session"
        );

        Ok(MtlsSession {
            stream: MtlsStream::Server(Box::new(tls_stream)),
            peer,
            peer_hello,
            peer_addr: self.peer_addr,
            read_timeout: self.config.read_timeout,
            write_timeout: self.config.write_timeout,
            max_frame_bytes: max_bytes,
            frame_scratch: Vec::new(),
            revoke_rx,
            _registration: Some(Arc::new(registration)),
            _conn_permit: Some(Arc::new(self.permit)),
        })
    }
}

/// Private-LAN mTLS server enforcing TLS 1.3, mutual pinning, concurrency limits, and live revocation.
pub struct MtlsServer {
    listener: TcpListener,
    local_addr: SocketAddr,
    acceptor: TlsAcceptor,
    identity: Arc<NodeIdentity>,
    peers: Arc<PeerStore>,
    role: PeerRole,
    config: MtlsConfig,
    conn_semaphore: Arc<Semaphore>,
    registry: Arc<ActiveSessionRegistry>,
    in_flight_handshakes: AsyncMutex<JoinSet<Result<MtlsSession, NetError>>>,
}

impl MtlsServer {
    /// Binds a private-LAN mTLS server on `bind_addr`.
    pub async fn bind(
        bind_addr: SocketAddr,
        identity: Arc<NodeIdentity>,
        peers: Arc<PeerStore>,
        role: PeerRole,
        config: MtlsConfig,
    ) -> Result<Self, NetError> {
        config.lan_policy.validate_bind_addr(bind_addr)?;
        let server_cfg = build_mtls_server_config(&identity, Arc::clone(&peers))?;
        let listener = TcpListener::bind(bind_addr)
            .await
            .map_err(|err| NetError::Io(format!("failed to bind {bind_addr}: {err}")))?;
        let local_addr = listener
            .local_addr()
            .map_err(|err| NetError::Io(err.to_string()))?;

        let max_conns = config.max_concurrent_connections.max(1);
        tracing::info!(
            node_id = %identity.node_id(),
            %local_addr,
            max_conns,
            "mTLS LAN server bound (TLS 1.3 / ring)"
        );

        Ok(Self {
            listener,
            local_addr,
            acceptor: TlsAcceptor::from(server_cfg),
            identity,
            peers,
            role,
            config,
            conn_semaphore: Arc::new(Semaphore::new(max_conns)),
            registry: Arc::new(ActiveSessionRegistry::new()),
            in_flight_handshakes: AsyncMutex::new(JoinSet::new()),
        })
    }

    /// Returns the actual bound socket address (helpful when binding port `0` in tests).
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Returns the number of currently registered active sessions for `node_id`.
    pub fn active_sessions_for(&self, node_id: &str) -> usize {
        self.registry.active_count_for(node_id)
    }

    /// Returns a cloneable terminator handle for live inbound session revocation (e.g. `mode = both`).
    pub fn session_terminator(&self) -> InboundSessionTerminator {
        InboundSessionTerminator {
            registry: Arc::clone(&self.registry),
        }
    }

    /// Reloads `paired_peers.json` if modified externally on disk (e.g. headless CLI `peers revoke`
    /// or external corruption) and immediately terminates active sessions for any peer that is
    /// no longer active.
    pub fn reconcile_revocations_from_disk(&self) -> usize {
        let inactive = match self.peers.reload_from_disk_if_changed() {
            Ok(list) => list,
            Err(err) => {
                tracing::warn!(error = %err, "failed to check paired_peers.json for external revocations");
                return 0;
            }
        };
        let mut closed_total = 0_usize;
        for node_id in inactive {
            let closed = self.registry.terminate_peer(&node_id);
            closed_total = closed_total.saturating_add(closed);
            tracing::info!(
                node_id = %node_id,
                closed_sessions = closed,
                "reconciled on-disk peer revocation and terminated inbound mTLS sessions"
            );
        }
        closed_total
    }

    /// Atomically revokes `node_id` in `paired_peers.json`, immediately terminates every active
    /// session owned by `node_id`, and blocks all future handshakes from that node.
    pub fn revoke_peer(
        &self,
        node_id: &str,
        revoked_at_unix_ms: u64,
    ) -> Result<PairedPeerV1, NetError> {
        let updated = self.peers.revoke_peer(node_id, revoked_at_unix_ms)?;
        let closed = self.registry.terminate_peer(node_id);
        tracing::info!(
            node_id = %node_id,
            closed_sessions = closed,
            "revoked paired peer and terminated active mTLS sessions"
        );
        Ok(updated)
    }

    /// Accepts an incoming TCP connection, validates the strict private-LAN IP filter, and
    /// acquires a concurrency permit without awaiting any TLS or wire bytes from the client.
    ///
    /// Call [`PendingMtlsHandshake::complete_handshake`] on a spawned Tokio task so slow or
    /// silent TCP peers never cause head-of-line blocking on the accept loop.
    pub async fn accept_pending(&self) -> Result<PendingMtlsHandshake, NetError> {
        let (tcp, peer_addr) = self
            .listener
            .accept()
            .await
            .map_err(|err| NetError::Io(err.to_string()))?;

        // Enforce strict private-LAN IP filter BEFORE starting TLS handshake.
        self.config.lan_policy.validate_peer_addr(peer_addr)?;

        // Reconcile any external on-disk peer revocations before accepting a new handshake.
        let _ = self.reconcile_revocations_from_disk();

        let permit = self
            .conn_semaphore
            .clone()
            .try_acquire_owned()
            .map_err(|_| NetError::TooManyConnections {
                limit: self.config.max_concurrent_connections.max(1),
            })?;

        let _ = tcp.set_nodelay(true);

        Ok(PendingMtlsHandshake {
            tcp,
            peer_addr,
            permit,
            acceptor: self.acceptor.clone(),
            identity: Arc::clone(&self.identity),
            peers: Arc::clone(&self.peers),
            role: self.role,
            config: self.config.clone(),
            registry: Arc::clone(&self.registry),
        })
    }

    /// Accepts and authenticates the next incoming mTLS LAN session while running pending
    /// handshakes concurrently so a silent TCP client cannot block subsequent peers.
    pub async fn accept_session(&self) -> Result<MtlsSession, NetError> {
        let mut handshakes = self.in_flight_handshakes.lock().await;
        loop {
            tokio::select! {
                accepted = self.accept_pending() => {
                    let pending = accepted?;
                    handshakes.spawn(async move { pending.complete_handshake().await });
                }
                Some(join_res) = handshakes.join_next(), if !handshakes.is_empty() => {
                    return join_res.unwrap_or_else(|err| {
                        Err(NetError::Io(format!("mTLS handshake task aborted: {err}")))
                    });
                }
            }
        }
    }
}

/// Connects to a paired LAN peer over mandatory TLS 1.3 mTLS with mutual certificate pinning.
pub async fn connect_mtls(
    target_addr: SocketAddr,
    identity: Arc<NodeIdentity>,
    peers: Arc<PeerStore>,
    role: PeerRole,
    config: MtlsConfig,
) -> Result<MtlsSession, NetError> {
    config.lan_policy.validate_connect_addr(target_addr)?;
    if peers.is_fail_closed() {
        return Err(NetError::TrustStoreFailClosed);
    }

    let client_cfg = build_mtls_client_config(&identity, Arc::clone(&peers))?;
    let connector = TlsConnector::from(client_cfg);
    let server_name = ServerName::try_from(NODE_CERT_DNS_SAN.to_owned())
        .map_err(|err| NetError::Tls(format!("invalid TLS SNI: {err}")))?;

    let handshake_timeout = config.handshake_timeout;
    let max_bytes = config.effective_max_frame_bytes();

    let tcp = timeout(handshake_timeout, TcpStream::connect(target_addr))
        .await
        .map_err(|_| NetError::Timeout("TCP connect to LAN peer timed out"))?
        .map_err(|err| NetError::Io(format!("failed to connect to {target_addr}: {err}")))?;
    let _ = tcp.set_nodelay(true);

    let mut tls_stream = timeout(handshake_timeout, connector.connect(server_name, tcp))
        .await
        .map_err(|_| NetError::Timeout("mTLS client handshake timed out"))?
        .map_err(|err| NetError::Tls(format!("mTLS client handshake failed: {err}")))?;

    let (_, conn) = tls_stream.get_ref();
    if conn.protocol_version() != Some(ProtocolVersion::TLSv1_3) {
        return Err(NetError::Tls(
            "mTLS server did not negotiate TLS 1.3".to_owned(),
        ));
    }

    let server_cert = conn
        .peer_certificates()
        .and_then(|chain| chain.first())
        .ok_or_else(|| NetError::Tls("server did not present a certificate".to_owned()))?;
    let server_fp = cert_der_sha256(server_cert.as_ref());
    let peer = peers
        .verify_active_fingerprint(&server_fp)?
        .ok_or_else(|| NetError::Unauthorized("server certificate is not active".to_owned()))?;

    let hello = WireMessage::Hello(HelloHandshake {
        network_version: config.local_network_version.clone(),
        node_id: identity.node_id().to_owned(),
        display_name: identity.display_name().to_owned(),
        role,
        capabilities: config.capabilities.clone(),
    });
    timeout(
        handshake_timeout,
        write_wire_message(&mut tls_stream, &hello, max_bytes),
    )
    .await
    .map_err(|_| NetError::Timeout("sending Hello timed out"))??;

    let response = timeout(
        handshake_timeout,
        read_wire_message(&mut tls_stream, max_bytes),
    )
    .await
    .map_err(|_| NetError::Timeout("waiting for HelloAck timed out"))??;

    let peer_hello = match response {
        WireMessage::HelloAck(ack) => ack,
        WireMessage::Error(err) if err.code == WireErrorCode::Unauthorized => {
            return Err(NetError::Unauthorized(err.message));
        }
        WireMessage::Error(err) if err.code == WireErrorCode::IncompatibleNetworkVersion => {
            return Err(NetError::IncompatibleNetworkVersion {
                local: config.local_network_version,
                remote: err.message,
            });
        }
        WireMessage::Error(err) => {
            return Err(NetError::Handshake(format!(
                "remote peer rejected handshake ({:?}): {}",
                err.code, err.message
            )));
        }
        _ => {
            return Err(NetError::Handshake(
                "expected HelloAck after sending Hello".to_owned(),
            ));
        }
    };

    if peer_hello.node_id != peer.node_id {
        return Err(NetError::Unauthorized(
            "server HelloAck node_id mismatch with authenticated certificate".to_owned(),
        ));
    }
    if peer_hello.role != peer.role {
        return Err(NetError::Unauthorized(format!(
            "server HelloAck role '{:?}' does not match pinned role '{:?}'",
            peer_hello.role, peer.role
        )));
    }
    if !is_network_version_compatible(&config.local_network_version, &peer_hello.network_version) {
        return Err(NetError::IncompatibleNetworkVersion {
            local: config.local_network_version,
            remote: peer_hello.network_version,
        });
    }

    let (_tx, revoke_rx) = watch::channel(false);
    tracing::info!(
        peer_node_id = %peer.node_id,
        %target_addr,
        remote_network_version = %peer_hello.network_version,
        "established authenticated mTLS LAN session"
    );

    Ok(MtlsSession {
        stream: MtlsStream::Client(Box::new(tls_stream)),
        peer,
        peer_hello,
        peer_addr: target_addr,
        read_timeout: config.read_timeout,
        write_timeout: config.write_timeout,
        max_frame_bytes: max_bytes,
        frame_scratch: Vec::new(),
        revoke_rx,
        _registration: None,
        _conn_permit: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn binary_net_bench_frame_roundtrips_via_inbound_scratch_and_json_frames() {
        let (mut client, mut server) = tokio::io::duplex(256 * 1024);
        let payload = vec![0xAB_u8; 128_000];
        let mut write_scratch = Vec::new();

        write_net_bench_bulk_into(
            &mut client,
            &mut write_scratch,
            "bench-0123abcd",
            42,
            &payload,
            MAX_WIRE_FRAME_BYTES,
        )
        .await
        .expect("write binary bulk");
        write_wire_message(
            &mut client,
            &WireMessage::Ping {
                seq: 7,
                sent_unix_ms: 1234,
            },
            MAX_WIRE_FRAME_BYTES,
        )
        .await
        .expect("write ping");
        drop(client);

        let mut read_scratch = Vec::new();
        let first = read_inbound_frame_idle(
            &mut server,
            MAX_WIRE_FRAME_BYTES,
            Duration::from_secs(2),
            &mut read_scratch,
        )
        .await
        .expect("read bulk meta");
        match first {
            InboundWireFrame::NetBenchBulkMeta {
                bench_id,
                seq,
                payload_bytes,
            } => {
                assert_eq!(bench_id, "bench-0123abcd");
                assert_eq!(seq, 42);
                assert_eq!(payload_bytes, 128_000);
            }
            other => panic!("expected NetBenchBulkMeta, got {other:?}"),
        }

        let second = read_inbound_frame_idle(
            &mut server,
            MAX_WIRE_FRAME_BYTES,
            Duration::from_secs(2),
            &mut read_scratch,
        )
        .await
        .expect("read ping");
        match second {
            InboundWireFrame::Message(WireMessage::Ping { seq, sent_unix_ms }) => {
                assert_eq!(seq, 7);
                assert_eq!(sent_unix_ms, 1234);
            }
            other => panic!("expected Ping message, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn binary_net_bench_reader_rejects_invalid_headers_and_oversized_payloads() {
        // 1. Truncated header (only tag byte).
        let (mut client, mut server) = tokio::io::duplex(1024);
        client
            .write_all(&1_u32.to_be_bytes())
            .await
            .expect("write len");
        client
            .write_all(&[NET_BENCH_BINARY_FRAME_TAG])
            .await
            .expect("write tag");
        drop(client);
        let mut scratch = Vec::new();
        let err = read_inbound_frame_idle(
            &mut server,
            MAX_WIRE_FRAME_BYTES,
            Duration::from_secs(2),
            &mut scratch,
        )
        .await
        .expect_err("must reject truncated binary frame");
        assert!(matches!(err, NetError::Protocol(_)));

        // 2. Payload exceeding MAX_NET_BENCH_PAYLOAD_BYTES rejected before draining.
        let (mut client, mut server) = tokio::io::duplex(1024);
        let bench_id = b"bench-oversized";
        let fake_payload_len = speedia_router_protocol::MAX_NET_BENCH_PAYLOAD_BYTES + 1;
        let frame_len = (2 + bench_id.len() + 4 + fake_payload_len) as u32;
        client
            .write_all(&frame_len.to_be_bytes())
            .await
            .expect("write len");
        client
            .write_all(&[NET_BENCH_BINARY_FRAME_TAG, bench_id.len() as u8])
            .await
            .expect("write tag+idlen");
        client.write_all(bench_id).await.expect("write id");
        client
            .write_all(&1_u32.to_be_bytes())
            .await
            .expect("write seq");
        drop(client);
        let err = read_inbound_frame_idle(
            &mut server,
            MAX_WIRE_FRAME_BYTES,
            Duration::from_secs(2),
            &mut scratch,
        )
        .await
        .expect_err("must reject oversized net_bench payload");
        assert!(matches!(err, NetError::Protocol(_)));
    }
}
