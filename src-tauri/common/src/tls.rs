use std::sync::Arc;

use rustls::{crypto::aws_lc_rs, ClientConfig};

#[must_use]
pub fn client_config() -> Arc<ClientConfig> {
    let mut provider = aws_lc_rs::default_provider();
    provider.kx_groups = vec![
        aws_lc_rs::kx_group::X25519MLKEM768,
        aws_lc_rs::kx_group::X25519,
        aws_lc_rs::kx_group::SECP256R1,
        aws_lc_rs::kx_group::SECP384R1,
    ];
    let provider = Arc::new(provider);
    let verifier = rustls_platform_verifier::Verifier::new(provider.clone())
        .expect("platform certificate verifier should initialize");
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("supported TLS protocol versions")
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Arc::new(config)
}

#[must_use]
pub fn websocket_client_config() -> Arc<ClientConfig> {
    let mut config = (*client_config()).clone();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Arc::new(config)
}

pub fn http_client_builder() -> reqwest::ClientBuilder {
    http_client_builder_with_config(client_config())
}

#[allow(clippy::disallowed_methods)]
fn http_client_builder_with_config(config: Arc<ClientConfig>) -> reqwest::ClientBuilder {
    reqwest::Client::builder().tls_backend_preconfigured((*config).clone())
}

#[cfg(test)]
mod tests;
