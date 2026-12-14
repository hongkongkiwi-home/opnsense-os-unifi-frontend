//! TLS setup for both sides: the firewall-facing listener (plugin-exported
//! certificate) and the controller-facing client (verification optional).

use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::{ClientConfig, ServerConfig};
use std::sync::Arc;
use tokio_rustls::{TlsAcceptor, TlsConnector};

#[allow(deprecated)]
fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

const PROTOCOL_VERSIONS: &[&rustls::SupportedProtocolVersion] =
    &[&rustls::version::TLS12, &rustls::version::TLS13];

/// Listener config presenting the exported WebGUI certificate.
pub fn server_acceptor(cert_path: &str, key_path: &str) -> Result<TlsAcceptor, String> {
    let certs = load_certs(cert_path)?;
    let key = load_key(key_path)?;
    let config = ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(PROTOCOL_VERSIONS)
        .map_err(|error| format!("TLS setup failed: {}", error))?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|error| format!("certificate and key do not match: {}", error))?;
    Ok(TlsAcceptor::from(Arc::new(config)))
}

/// Client config for the controller hop. `verify_upstream` keeps the
/// normal chain verification; anything else accepts whatever the
/// controller presents (the default, since consoles use private CAs).
pub fn client_connector(verify_upstream: bool) -> Result<TlsConnector, String> {
    let config = if verify_upstream {
        let mut roots = rustls::RootCertStore::empty();
        for cert in rustls_native_certs::load_native_certs().certs {
            roots
                .add(cert)
                .map_err(|error| format!("cannot load system certificates: {}", error))?;
        }
        ClientConfig::builder_with_provider(provider())
            .with_protocol_versions(PROTOCOL_VERSIONS)
            .map_err(|error| format!("TLS setup failed: {}", error))?
            .with_root_certificates(roots)
            .with_no_client_auth()
    } else {
        ClientConfig::builder_with_provider(provider())
            .with_protocol_versions(PROTOCOL_VERSIONS)
            .map_err(|error| format!("TLS setup failed: {}", error))?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(NoVerify {
                algorithms: Arc::new(provider().signature_verification_algorithms),
            }))
            .with_no_client_auth()
    };
    Ok(TlsConnector::from(Arc::new(config)))
}

pub fn server_name(host: &str) -> Result<ServerName<'static>, String> {
    ServerName::try_from(host.to_string())
        .map_err(|error| format!("bad controller hostname {:?}: {}", host, error))
}

fn load_certs(path: &str) -> Result<Vec<CertificateDer<'static>>, String> {
    let file =
        std::fs::File::open(path).map_err(|error| format!("cannot read {}: {}", path, error))?;
    let mut reader = std::io::BufReader::new(file);
    rustls_pemfile::certs(&mut reader)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("{} is not a valid PEM certificate: {}", path, error))
}

fn load_key(path: &str) -> Result<PrivateKeyDer<'static>, String> {
    let file =
        std::fs::File::open(path).map_err(|error| format!("cannot read {}: {}", path, error))?;
    let mut reader = std::io::BufReader::new(file);
    rustls_pemfile::private_key(&mut reader)
        .map_err(|error| format!("{} is not a valid PEM key: {}", path, error))?
        .ok_or_else(|| format!("{} contains no private key", path))
}

/// Accept-everything verifier for `verify_upstream: false`.
#[derive(Debug)]
struct NoVerify {
    algorithms: Arc<rustls::crypto::WebPkiSupportedAlgorithms>,
}

impl rustls::client::danger::ServerCertVerifier for NoVerify {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _certificate: &CertificateDer<'_>,
        _signature: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _certificate: &CertificateDer<'_>,
        _signature: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}
