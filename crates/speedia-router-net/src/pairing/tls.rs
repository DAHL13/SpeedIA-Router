//! Custom `rustls` TLS 1.3 verifiers and config builders for pairing handshakes.

use std::sync::Arc;

use rustls::client::Resumption;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::server::NoServerSessionStorage;
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, DistinguishedName, ServerConfig,
    SignatureScheme,
};
use rustls_pki_types::{CertificateDer, ServerName, UnixTime};
use subtle::ConstantTimeEq;

use crate::identity::{NodeIdentity, cert_der_sha256};
use crate::mtls::verify_ed25519_tls13_sig;
use crate::{NetError, ring_crypto_provider, tls13_only_versions};

#[derive(Debug)]
struct PairingAcceptAnyEd25519ClientVerifier {
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ClientCertVerifier for PairingAcceptAnyEd25519ClientVerifier {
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
        if end_entity.is_empty() || !intermediates.is_empty() {
            return Err(rustls::Error::InvalidCertificate(
                CertificateError::BadEncoding,
            ));
        }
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

/// Flow A server verifier: verifies Ed25519 TLS 1.3 proof-of-possession; MITM protection
/// comes from out-of-band confirmation of the RFC 5705 exporter SAS before pinning.
#[derive(Debug)]
struct PairingFlowAUnpinnedServerVerifier {
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ServerCertVerifier for PairingFlowAUnpinnedServerVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if end_entity.is_empty() || !intermediates.is_empty() {
            return Err(rustls::Error::InvalidCertificate(
                CertificateError::BadEncoding,
            ));
        }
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

/// Flow B server verifier: pins the exact SHA-256 fingerprint embedded in `spdr-pair-v1:...`
/// using constant-time equality before any secret leaves the Coordinator.
#[derive(Debug)]
struct PairingFlowBPinnedServerVerifier {
    expected_sha256: [u8; 32],
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ServerCertVerifier for PairingFlowBPinnedServerVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if end_entity.is_empty() || !intermediates.is_empty() {
            return Err(rustls::Error::InvalidCertificate(
                CertificateError::BadEncoding,
            ));
        }
        let actual = cert_der_sha256(end_entity.as_ref());
        if bool::from(actual.ct_eq(&self.expected_sha256)) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::InvalidCertificate(
                CertificateError::BadSignature,
            ))
        }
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

pub(super) fn build_pairing_server_tls_config(
    identity: &NodeIdentity,
) -> Result<Arc<ServerConfig>, NetError> {
    let provider = ring_crypto_provider();
    let verifier = Arc::new(PairingAcceptAnyEd25519ClientVerifier {
        provider: Arc::clone(&provider),
    });
    let mut cfg = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(tls13_only_versions())
        .map_err(|err| NetError::Tls(format!("failed to build pairing server config: {err}")))?
        .with_client_cert_verifier(verifier)
        .with_single_cert(vec![identity.cert_der()], identity.private_key_der())
        .map_err(|err| NetError::Tls(format!("failed to attach pairing server identity: {err}")))?;
    cfg.send_tls13_tickets = 0;
    cfg.session_storage = Arc::new(NoServerSessionStorage {});
    Ok(Arc::new(cfg))
}

pub(super) fn build_pairing_client_tls_config(
    identity: &NodeIdentity,
    pinned_server_sha256: Option<[u8; 32]>,
) -> Result<Arc<ClientConfig>, NetError> {
    let provider = ring_crypto_provider();
    let verifier: Arc<dyn ServerCertVerifier> = match pinned_server_sha256 {
        Some(expected_sha256) => Arc::new(PairingFlowBPinnedServerVerifier {
            expected_sha256,
            provider: Arc::clone(&provider),
        }),
        None => Arc::new(PairingFlowAUnpinnedServerVerifier {
            provider: Arc::clone(&provider),
        }),
    };
    let mut cfg = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(tls13_only_versions())
        .map_err(|err| NetError::Tls(format!("failed to build pairing client config: {err}")))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_auth_cert(vec![identity.cert_der()], identity.private_key_der())
        .map_err(|err| NetError::Tls(format!("failed to attach pairing client identity: {err}")))?;
    cfg.resumption = Resumption::disabled();
    Ok(Arc::new(cfg))
}
