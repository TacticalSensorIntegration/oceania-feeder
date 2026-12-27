//! The one TLS configuration for both the feed and `link`: rustls with the ring provider and the
//! webpki (Mozilla) roots, so it needs no OS certificate store (static musl builds). The server's
//! certificate and host name are always verified.

use std::sync::Arc;

use rustls::{ClientConfig, RootCertStore, pki_types::CertificateDer, pki_types::pem::PemObject};

#[derive(Clone)]
pub struct Tls(Arc<ClientConfig>);

fn webpki_roots() -> RootCertStore {
    RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned())
}

impl Tls {
    /// What the helper uses: the webpki roots only.
    pub fn webpki() -> Tls {
        Tls::with_roots(webpki_roots())
    }

    /// Tests only: the webpki roots plus the PEM certificates given (a test CA). There is no
    /// setting that reaches this from the command line or the config file.
    pub fn with_extra_roots(pem: &[u8]) -> Result<Tls, String> {
        let mut roots = webpki_roots();
        for c in CertificateDer::pem_slice_iter(pem) {
            let c = c.map_err(|e| e.to_string())?;
            roots.add(c).map_err(|e| e.to_string())?;
        }
        Ok(Tls::with_roots(roots))
    }

    fn with_roots(roots: RootCertStore) -> Tls {
        // ring, not aws-lc-rs: it cross-compiles to musl armv7 and windows-gnu with a plain C
        // compiler. rustls deprecates it for lacking post-quantum key exchange (accepted for now).
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut cfg = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("ring supports the default protocol versions")
            .with_root_certificates(roots)
            .with_no_client_auth();
        // WebSocket upgrades and the JSON API both speak HTTP/1.1.
        cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
        Tls(Arc::new(cfg))
    }

    pub fn client_config(&self) -> Arc<ClientConfig> {
        self.0.clone()
    }
}
