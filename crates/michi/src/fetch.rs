//! Michi's own downloads, outside the pages: the blocklists and add-ons.

use std::sync::Arc;
use std::time::Duration;

/// An HTTPS client giving up after `timeout`.
///
/// Its TLS is rustls with ring, which rustls deprecates for lacking
/// post-quantum key exchange. That guards secrets against decryption years
/// later, and what Michi fetches here is public; aws-lc, which has it,
/// would be a second crypto library, in C.
pub fn agent(timeout: Duration) -> ureq::Agent {
    #[expect(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let tls = ureq::tls::TlsConfig::builder().unversioned_rustls_crypto_provider(Arc::new(provider)).build();
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .user_agent("Michi")
        .https_only(true)
        .tls_config(tls)
        .build()
        .into()
}
