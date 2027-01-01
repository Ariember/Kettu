//! A configured relay pin is checked in addition to the public CA chain,
//! validity period, host name and TLS handshake signatures.
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rustls::{
    ClientConfig, DigitallySignedStruct, Error, RootCertStore, SignatureScheme,
    client::{
        WebPkiServerVerifier,
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    },
    pki_types::{CertificateDer, ServerName, UnixTime},
    server::ParsedCertificate,
};
use sha2::{Digest, Sha256};
use std::sync::Arc;

struct Pinned {
    verifier: Arc<WebPkiServerVerifier>,
    expected: [u8; 32],
}

impl std::fmt::Debug for Pinned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Pinned")
    }
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        leaf: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let verified = self
            .verifier
            .verify_server_cert(leaf, chain, name, ocsp, now)?;
        let spki = ParsedCertificate::try_from(leaf)?.subject_public_key_info();
        if Sha256::digest(spki.as_ref()).as_slice() != self.expected {
            return Err(Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            ));
        }
        Ok(verified)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        sig: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.verifier.verify_tls12_signature(message, cert, sig)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        sig: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.verifier.verify_tls13_signature(message, cert, sig)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.verifier.supported_verify_schemes()
    }
}

pub(crate) fn config(pin: Option<&str>) -> Option<ClientConfig> {
    // Reqwest also enables ring. Select the provider explicitly even without a pin.
    let roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let builder = ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .ok()?;
    let Some(pin) = pin else {
        return Some(builder.with_root_certificates(roots).with_no_client_auth());
    };
    let expected = URL_SAFE_NO_PAD.decode(pin).ok()?.try_into().ok()?;
    let verifier = WebPkiServerVerifier::builder_with_provider(
        Arc::new(roots),
        builder.crypto_provider().clone(),
    )
    .build()
    .ok()?;
    Some(
        builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Pinned { verifier, expected }))
            .with_no_client_auth(),
    )
}
