//! Self-signed TLS 1.3 identity generation and TOFU certificate verification.

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use linkdesk_proto::sha256_hex;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, Error as TlsError, ServerConfig, SignatureScheme};

pub struct LocalIdentity {
    pub cert_der: CertificateDer<'static>,
    pub key_der: PrivatePkcs8KeyDer<'static>,
    pub fingerprint: String,
}

impl LocalIdentity {
    pub fn load_or_generate(state_dir: &Path) -> Result<Self> {
        let cert_path = state_dir.join("identity.cert.der");
        let key_path = state_dir.join("identity.key.pkcs8.der");

        let (cert_bytes, key_bytes) = if cert_path.exists() && key_path.exists() {
            let c = std::fs::read(&cert_path)
                .with_context(|| format!("failed to read {}", cert_path.display()))?;
            let k = std::fs::read(&key_path)
                .with_context(|| format!("failed to read {}", key_path.display()))?;
            (c, k)
        } else {
            std::fs::create_dir_all(state_dir)?;
            let generated =
                rcgen::generate_simple_self_signed(vec!["linkdesk.local".to_string()])
                    .context("failed to generate self-signed TLS certificate")?;
            let c = generated.cert.der().to_vec();
            let k = generated.key_pair.serialize_der();
            std::fs::write(&cert_path, &c)?;
            std::fs::write(&key_path, &k)?;
            (c, k)
        };

        let fingerprint = sha256_hex(&cert_bytes);
        Ok(Self {
            cert_der: CertificateDer::from(cert_bytes),
            key_der: PrivatePkcs8KeyDer::from(key_bytes),
            fingerprint,
        })
    }

#[allow(deprecated)]
    pub fn build_server_config(&self) -> Result<Arc<ServerConfig>> {
        let cfg = ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(
                vec![self.cert_der.clone()],
                PrivateKeyDer::Pkcs8(self.key_der.clone_key()),
            )
            .context("failed to construct rustls ServerConfig")?;
        Ok(Arc::new(cfg))
    }

    /// Build a client config that validates TLS signatures using `ring` and enforces
    /// an optional pinned SHA-256 certificate fingerprint (TOFU).
    #[allow(deprecated)]
    pub fn build_client_config(&self, expected_fingerprint: Option<String>) -> Arc<ClientConfig> {
        let verifier = Arc::new(TofuCertVerifier {
            expected_fingerprint,
        });
        let cfg = ClientConfig::builder()
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth();
        Arc::new(cfg)
    }
}

#[derive(Debug)]
struct TofuCertVerifier {
    expected_fingerprint: Option<String>,
}

impl ServerCertVerifier for TofuCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        if let Some(expected) = &self.expected_fingerprint {
            let actual = sha256_hex(end_entity.as_ref());
            if &actual != expected {
                return Err(TlsError::General(format!(
                    "TOFU fingerprint mismatch: expected {expected}, got {actual}"
                )));
            }
        }
        Ok(ServerCertVerified::assertion())
    }

    #[allow(deprecated)]
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &rustls::crypto::ring::default_provider().signature_verification_algorithms,
        )
    }

    #[allow(deprecated)]
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &rustls::crypto::ring::default_provider().signature_verification_algorithms,
        )
    }

    #[allow(deprecated)]
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}
