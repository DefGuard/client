use super::*;

fn device_config(preshared_key: Option<String>) -> DeviceConfig {
    DeviceConfig {
        network_name: "test".to_owned(),
        pubkey: Key::generate().public_key().to_string(),
        endpoint: "127.0.0.1:51820".to_owned(),
        allowed_ips: "10.0.0.0/24".to_owned(),
        preshared_key,
        ..Default::default()
    }
}

#[test]
fn build_peer_sets_preshared_key() {
    let preshared_key = Key::generate();
    let peer = build_peer(&device_config(Some(preshared_key.to_string()))).unwrap();
    assert_eq!(peer.preshared_key, Some(preshared_key));
}

#[test]
fn build_peer_without_preshared_key() {
    let peer = build_peer(&device_config(None)).unwrap();
    assert_eq!(peer.preshared_key, None);
}

#[test]
fn build_peer_rejects_invalid_preshared_key() {
    let result = build_peer(&device_config(Some("not-a-key".to_owned())));
    assert!(matches!(result, Err(CliError::InvalidPresharedKey(_))));
}

#[test]
fn config_without_preshared_key_field_loads() {
    let mut json = serde_json::to_value(CliConfig::default()).unwrap();
    json["device_config"]
        .as_object_mut()
        .unwrap()
        .remove("preshared_key");
    let config: CliConfig = serde_json::from_value(json).unwrap();
    assert_eq!(config.device_config.preshared_key, None);
}

#[test]
fn debug_output_hides_preshared_key() {
    let preshared_key = Key::generate().to_string();
    let config = CliConfig {
        device_config: device_config(Some(preshared_key.clone())),
        ..Default::default()
    };
    assert!(!format!("{config:?}").contains(&preshared_key));
}

#[test]
fn save_replaces_existing_config() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    CliConfig::default().save(&path).unwrap();
    let config = CliConfig {
        token: Some("polling-token".to_owned()),
        ..Default::default()
    };
    config.save(&path).unwrap();

    assert_eq!(
        CliConfig::load(&path).unwrap().token.as_deref(),
        Some("polling-token")
    );
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn failed_write_keeps_existing_config() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let config = CliConfig {
        token: Some("polling-token".to_owned()),
        ..Default::default()
    };
    config.save(&path).unwrap();
    let original = std::fs::read(&path).unwrap();

    let result = write_atomically(&path, |file| {
        file.write_all(b"{\"private_key\":")?;
        Err(io::Error::new(io::ErrorKind::StorageFull, "disk full"))
    });

    assert!(result.is_err());
    assert_eq!(std::fs::read(&path).unwrap(), original);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
fn saved_config_is_owner_only() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    CliConfig::default().save(&path).unwrap();

    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[cfg(all(unix, not(target_vendor = "apple")))]
#[test]
fn test_poll_retries_client_initialization_without_completing() {
    const CHILD: &str = "DEFGUARD_TEST_NO_CA_POLL";
    if std::env::var_os(CHILD).is_some() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        use tracing_subscriber::{layer::SubscriberExt, Layer};

        struct ErrorCounter(Arc<AtomicUsize>);
        impl<S: tracing::Subscriber> Layer<S> for ErrorCounter {
            fn on_event(
                &self,
                event: &tracing::Event<'_>,
                _: tracing_subscriber::layer::Context<'_, S>,
            ) {
                if *event.metadata().level() == tracing::Level::ERROR {
                    self.0.fetch_add(1, Ordering::SeqCst);
                }
            }
        }
        let errors = Arc::new(AtomicUsize::new(0));
        let subscriber = tracing_subscriber::registry().with(ErrorCounter(errors.clone()));
        let _guard = tracing::subscriber::set_default(subscriber);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            tokio::time::pause();
            let mut config = CliConfig {
                token: Some("token".into()),
                instance_info: InstanceInfo { proxy_url: "https://localhost".into(), ..Default::default() },
                ..Default::default()
            };
            let initial_config = serde_json::to_value(&config).unwrap();
            {
                let poll = poll_config(&mut config);
                tokio::pin!(poll);
                tokio::select! { biased; () = &mut poll => panic!("polling signaled a configuration change"), () = tokio::task::yield_now() => {} }
                tokio::time::advance(std::time::Duration::from_millis(1)).await;
                tokio::select! { biased; () = &mut poll => panic!("polling signaled a configuration change"), () = tokio::task::yield_now() => {} }
                assert_eq!(errors.load(Ordering::SeqCst), 1);
                tokio::time::advance(INTERVAL_SECONDS).await;
                tokio::select! { biased; () = &mut poll => panic!("polling signaled a configuration change"), () = tokio::task::yield_now() => {} }
                assert!(errors.load(Ordering::SeqCst) >= 2);
            }
            assert_eq!(serde_json::to_value(&config).unwrap(), initial_config);
        });
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("empty.pem");
    std::fs::write(&ca_file, "").unwrap();
    let ca_dir = dir.path().join("certs");
    std::fs::create_dir(&ca_dir).unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "tests::test_poll_retries_client_initialization_without_completing",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .env("SSL_CERT_FILE", ca_file)
        .env("SSL_CERT_DIR", ca_dir)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "subprocess failed: {} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(all(unix, not(target_vendor = "apple")))]
#[test]
fn test_enrollment_without_ca_roots_returns_error() {
    const CHILD: &str = "DEFGUARD_TEST_NO_CA_ROOTS";
    if std::env::var_os(CHILD).is_some() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let error = runtime
            .block_on(enroll(
                &Url::parse("https://localhost").unwrap(),
                "dummy".into(),
            ))
            .unwrap_err();
        assert!(matches!(error, CliError::Tls(_)));
        assert!(error
            .to_string()
            .contains("No CA certificates were loaded from the system"));
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("empty.pem");
    std::fs::write(&ca_file, "").unwrap();
    let ca_dir = dir.path().join("certs");
    std::fs::create_dir(&ca_dir).unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "tests::test_enrollment_without_ca_roots_returns_error",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .env("SSL_CERT_FILE", ca_file)
        .env("SSL_CERT_DIR", ca_dir)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "subprocess failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
