use super::*;

#[cfg(test)]
fn client_config_with_extra_roots(
    config: Arc<ClientConfig>,
    roots: Vec<rustls::pki_types::CertificateDer<'static>>,
) -> Arc<ClientConfig> {
    let mut config = (*config).clone();
    let verifier = rustls_platform_verifier::Verifier::new_with_extra_roots(
        roots,
        config.crypto_provider().clone(),
    )
    .expect("test certificate verifier should initialize");
    config
        .dangerous()
        .set_certificate_verifier(Arc::new(verifier));
    Arc::new(config)
}

fn server_fixture(
    classical_only: bool,
) -> (
    rustls::ServerConfig,
    rustls::pki_types::CertificateDer<'static>,
) {
    use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair, KeyUsagePurpose};
    use rustls::{crypto::aws_lc_rs, pki_types::PrivatePkcs8KeyDer, ServerConfig};
    let mut ca_params = CertificateParams::new(Vec::new()).unwrap();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params.key_usages = vec![
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::DigitalSignature,
    ];
    let ca_key = KeyPair::generate().unwrap();
    let ca_cert = ca_params.self_signed(&ca_key).unwrap();
    let issuer = Issuer::new(ca_params, ca_key);
    let key = KeyPair::generate().unwrap();
    let cert = CertificateParams::new(vec!["localhost".into()])
        .unwrap()
        .signed_by(&key, &issuer)
        .unwrap();
    let mut provider = aws_lc_rs::default_provider();
    provider.kx_groups = if classical_only {
        vec![aws_lc_rs::kx_group::X25519]
    } else {
        vec![
            aws_lc_rs::kx_group::X25519MLKEM768,
            aws_lc_rs::kx_group::X25519,
        ]
    };
    let server_config = ServerConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.der().clone()],
            PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        )
        .unwrap();
    (server_config, ca_cert.der().clone())
}

#[cfg(test)]
mod group_order {
    use super::client_config;
    use rustls::NamedGroup;

    #[test]
    fn test_key_exchange_groups_prefer_hybrid_then_classical() {
        let config = client_config().expect("platform TLS configuration");
        let groups: Vec<_> = config
            .crypto_provider()
            .kx_groups
            .iter()
            .map(|group| group.name())
            .collect();
        assert_eq!(
            groups,
            [
                NamedGroup::X25519MLKEM768,
                NamedGroup::X25519,
                NamedGroup::secp256r1,
                NamedGroup::secp384r1
            ]
        );
    }
}

#[cfg(test)]
mod handshake_tests {
    use std::sync::Arc;

    use rustls::NamedGroup;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };
    use tokio_rustls::TlsAcceptor;

    async fn handshake(classical_only: bool) -> NamedGroup {
        let (server_config, ca_cert) = super::server_fixture(classical_only);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = TlsAcceptor::from(Arc::new(server_config))
                .accept(socket)
                .await
                .unwrap();
            let group = socket
                .get_ref()
                .1
                .negotiated_key_exchange_group()
                .unwrap()
                .name();
            let mut request = [0; 4096];
            assert!(socket.read(&mut request).await.unwrap() > 0);
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK")
                .await
                .unwrap();
            group
        });
        let config =
            super::client_config_with_extra_roots(super::client_config().unwrap(), vec![ca_cert]);
        let client = super::http_client_builder_with_config(config)
            .no_proxy()
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .unwrap();
        let response = client
            .get(format!("https://localhost:{}/", addr.port()))
            .send()
            .await
            .unwrap();
        assert_eq!(response.text().await.unwrap(), "OK");
        server.await.unwrap()
    }

    #[tokio::test]
    async fn test_reqwest_prefers_hybrid() {
        assert_eq!(handshake(false).await, NamedGroup::X25519MLKEM768);
    }

    #[tokio::test]
    async fn test_reqwest_falls_back_to_x25519() {
        assert_eq!(handshake(true).await, NamedGroup::X25519);
    }
}

mod websocket_tests {
    use rustls::NamedGroup;
    use std::{sync::Arc, time::Duration};
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;
    use tokio_tungstenite::{accept_async, connect_async_tls_with_config, Connector};

    async fn handshake(classical_only: bool) -> NamedGroup {
        tokio::time::timeout(Duration::from_secs(10), async {
            let (mut config, ca_cert) = super::server_fixture(classical_only);
            config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (socket, _) = listener.accept().await.unwrap();
                let socket = TlsAcceptor::from(Arc::new(config))
                    .accept(socket)
                    .await
                    .unwrap();
                assert_eq!(
                    socket.get_ref().1.alpn_protocol(),
                    Some(b"http/1.1".as_slice())
                );
                let group = socket
                    .get_ref()
                    .1
                    .negotiated_key_exchange_group()
                    .unwrap()
                    .name();
                let _socket = accept_async(socket).await.unwrap();
                group
            });
            let config = super::client_config_with_extra_roots(
                super::websocket_client_config().unwrap(),
                vec![ca_cert],
            );
            let (_socket, _) = connect_async_tls_with_config(
                format!("wss://localhost:{}/", addr.port()),
                None,
                false,
                Some(Connector::Rustls(config)),
            )
            .await
            .unwrap();
            server.await.unwrap()
        })
        .await
        .expect("websocket handshake timed out")
    }

    #[tokio::test]
    async fn test_websocket_prefers_hybrid() {
        assert_eq!(handshake(false).await, NamedGroup::X25519MLKEM768);
    }

    #[tokio::test]
    async fn test_websocket_falls_back_to_x25519() {
        assert_eq!(handshake(true).await, NamedGroup::X25519);
    }
}
