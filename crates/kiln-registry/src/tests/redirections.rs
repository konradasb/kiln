//! Tests of redirections.

use std::sync::OnceLock;

use super::*;

/// Starts a registry that redirects the download of all blobs to another server.
fn redirecting(image: &MemoryImage, target: &str) -> TestRegistry {
    let (image, target) = (image.clone(), target.to_owned());
    TestRegistry::start(move |request| {
        if request.header("authorization").is_none() {
            return TestResponse::new(401, "").with("WWW-Authenticate", "Basic realm=a");
        }
        if request.target.contains("/blobs/") {
            let location = format!("{target}{}", request.target);
            TestResponse::new(307, "elsewhere").with("Location", &location)
        } else {
            serve_image(&image, request)
        }
    })
}

/// Returns a secret that must not leave the registry.
fn secret() -> Secret {
    Secret::Password {
        name: "me".to_owned(),
        password: "pass".to_owned(),
    }
}

#[test]
fn another_server_does_not_receive_the_secret() {
    let image = image();
    let content = image.clone();
    let storage = TestRegistry::start(move |request| serve_image(&content, request));
    let registry = redirecting(&image, &format!("http://{}", storage.host()));
    let reference = reference(&registry);
    download(&client(&reference, secret()), &reference).unwrap();
    let requests = storage.requests();
    assert!(!requests.is_empty());
    for request in requests {
        assert_eq!(request.header("authorization"), None);
    }
}

#[test]
fn a_path_on_the_same_server_keeps_the_secret() {
    let image = image();
    let registry = TestRegistry::start(move |request| {
        if request.header("authorization").is_none() {
            return TestResponse::new(401, "").with("WWW-Authenticate", "Basic realm=a");
        }
        match request.target.strip_prefix("/moved") {
            Some(target) => {
                let target = target.to_owned();
                serve_image(
                    &image,
                    &TestRequest {
                        target,
                        ..request.clone()
                    },
                )
            }
            None => {
                TestResponse::new(302, "").with("Location", &format!("/moved{}", request.target))
            }
        }
    });
    let reference = reference(&registry);
    download(&client(&reference, secret()), &reference).unwrap();
}

#[test]
fn an_expired_address_of_a_storage_service_is_replaced() {
    let image = image();
    let content = image.clone();
    let count = AtomicUsize::new(0);
    let storage = TestRegistry::start(move |request| {
        if count.fetch_add(1, Ordering::Relaxed) == 0 {
            return TestResponse::new(403, "expired");
        }
        serve_image(&content, request)
    });
    let registry = redirecting(&image, &format!("http://{}", storage.host()));
    let reference = reference(&registry);
    download(&client(&reference, secret()), &reference).unwrap();
}

/// Otherwise, the other server could choose the request that carries the secret.
#[test]
fn a_return_to_the_registry_does_not_restore_the_secret() {
    let image = image();
    let host = Arc::new(OnceLock::<String>::new());
    let known_host = Arc::clone(&host);
    let other = TestRegistry::start(move |request| {
        let registry = known_host.get().unwrap();
        let location = format!("http://{registry}/elsewhere{}", request.target);
        TestResponse::new(307, "").with("Location", &location)
    });
    let registry = redirecting(&image, &format!("http://{}", other.host()));
    host.set(registry.host()).unwrap();
    let reference = reference(&registry);
    let error = download(&client(&reference, secret()), &reference).unwrap_err();
    assert!(
        matches!(error, RegistryError::AccessDenied { .. }),
        "{error:?}"
    );
    let requests = registry.requests();
    let last = requests.last().unwrap();
    assert!(last.target.starts_with("/elsewhere/"));
    assert_eq!(last.header("authorization"), None);
}

#[test]
fn a_redirection_to_an_unsafe_server_is_refused() {
    for target in [
        "http://storage.example",
        "ftp://storage.example",
        "https://a b",
    ] {
        let registry = redirecting(&image(), target);
        let reference = reference(&registry);
        let error = download(&client(&reference, secret()), &reference).unwrap_err();
        assert!(matches!(error, RegistryError::Response { .. }), "{error:?}");
    }
}

#[test]
fn tls_is_never_given_up() {
    let authority = TestAuthority::default();
    let image = image();
    let content = image.clone();
    let storage = TestRegistry::start(move |request| serve_image(&content, request));
    // Even a server on this host is not allowed after a connection with TLS.
    let target = format!("http://{}", storage.host());
    let registry =
        TestRegistry::start_with(Some(authority.public_server_config()), move |request| {
            if request.target.contains("/blobs/") {
                TestResponse::new(302, "").with("Location", &format!("{target}{}", request.target))
            } else {
                serve_image(&image, request)
            }
        });
    let directory = TestDirectory::new("registry");
    let reference = reference(&registry);
    let mut client = client(&reference, Secret::None);
    client.setup.tls = TlsSetup::new(Some(&authority.write_bundle(&directory)), &[]);
    client.use_tls();
    let error = download(&client, &reference).unwrap_err();
    assert!(error.to_string().contains("without TLS"), "{error}");
    assert!(storage.requests().is_empty());
}

#[test]
fn endless_redirections_end() {
    let registry = TestRegistry::start(|request| {
        TestResponse::new(302, "").with("Location", &format!("{}a", request.target))
    });
    let error = find(&registry).unwrap_err();
    assert!(
        error.to_string().contains("too many redirections"),
        "{error}"
    );
    assert_eq!(registry.requests().len(), 11);
}
