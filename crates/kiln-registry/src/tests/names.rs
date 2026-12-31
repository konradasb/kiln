//! Tests of the way from a name to an image.

use std::path::{Path, PathBuf};

use super::*;

/// Returns an index with a manifest for each architecture.
fn index(manifests: &[(&str, &MemoryImage)]) -> String {
    let manifests = manifests.iter().map(|(architecture, image)| {
        let digest = Digest::of(&image.manifest);
        format!(
            r#"{{"mediaType":"application/vnd.oci.image.manifest.v1+json","digest":"{digest}",
                "size":1,"platform":{{"os":"linux","architecture":"{architecture}"}}}}"#
        )
    });
    let manifests: Vec<_> = manifests.collect();
    format!(
        r#"{{"schemaVersion":2,"manifests":[{}]}}"#,
        manifests.join(",")
    )
}

#[test]
fn a_tag_leads_to_an_image() {
    let image = image();
    let digest = Digest::of(&image.manifest);
    let registry = TestRegistry::start(move |request| serve_image(&image, request));
    let documents = find(&registry).unwrap();
    let found = documents.image(Architecture::HOST).unwrap();
    assert_eq!(*found.digest(), digest);

    let requests = registry.requests();
    assert_eq!(requests[0].target, "/v2/app/manifests/1");
    let accept = requests[0].header("accept").unwrap();
    assert!(accept.contains("image.index.v1+json") && accept.contains("manifest.v2+json"));
    for request in &requests {
        let agent = concat!("kiln/", env!("CARGO_PKG_VERSION"));
        assert_eq!(request.header("user-agent"), Some(agent));
        assert_eq!(request.header("host"), Some(registry.host().as_str()));
        assert_eq!(request.header("authorization"), None);
    }
    assert_eq!(requests.len(), 2, "{requests:?}");
}

#[test]
fn an_index_leads_to_the_image_for_this_architecture() {
    let image = image();
    let digest = Digest::of(&image.manifest);
    let index = index(&[
        ("s390x", &MemoryImage::default()),
        (Architecture::HOST.name(), &image),
    ]);
    let index_digest = Digest::of(index.as_bytes());
    let registry = TestRegistry::start(move |request| {
        let names = ["1".to_owned(), index_digest.to_string()];
        let is_index = names
            .iter()
            .any(|name| request.target.ends_with(&format!("manifests/{name}")));
        if is_index {
            TestResponse::new(200, index.clone())
        } else {
            serve_image(&image, request)
        }
    });
    let by_digest = format!("{}/app:ignored@{index_digest}", registry.host());
    for reference in [reference(&registry), by_digest.parse().unwrap()] {
        let client = client(&reference, Secret::None);
        let documents = client.find_image(&reference, Architecture::HOST).unwrap();
        let found = documents.image(Architecture::HOST).unwrap();
        assert_eq!(*found.digest(), digest);
    }
}

#[test]
fn an_image_for_another_architecture_is_an_error() {
    let index = index(&[("s390x", &MemoryImage::default())]);
    let registry = TestRegistry::start(move |_| TestResponse::new(200, index.clone()));
    let error = find(&registry).unwrap_err();
    assert!(matches!(error, RegistryError::Platform(_)), "{error:?}");
    assert!(error.to_string().contains("linux/s390x"), "{error}");
}

#[test]
fn a_missing_image_is_an_error_with_its_name() {
    let registry = TestRegistry::start(|request| serve_image(&MemoryImage::default(), request));
    let error = find(&registry).unwrap_err();
    let expected = RegistryError::NotFound {
        registry: registry.host(),
        name: format!("{}/app:1", registry.host()),
    };
    // The empty manifest has a name, and is no document.
    assert!(matches!(error, RegistryError::Image(_)), "{error:?}");
    let other: ImageReference = format!("{}/app:2", registry.host()).parse().unwrap();
    let error = client(&other, Secret::None).find_image(&other, Architecture::HOST);
    let RegistryError::NotFound { registry, .. } = expected else {
        unreachable!();
    };
    let expected = RegistryError::NotFound {
        registry,
        name: other.to_string(),
    };
    assert_eq!(error.unwrap_err(), expected);
}

#[test]
fn a_large_configuration_is_an_error_with_its_name() {
    let image = image();
    let registry = TestRegistry::start(move |request| {
        if request.target.contains("/blobs/") {
            return TestResponse::new(200, " ".repeat(5 << 20));
        }
        serve_image(&image, request)
    });
    let error = find(&registry).unwrap_err().to_string();
    assert!(
        error.starts_with("the configuration of the image has more"),
        "{error}"
    );
}

/// A storage service for the configuration refuses the first connection.
#[test]
fn a_refused_connection_after_the_manifest_is_repeated() {
    let image = image();
    let attempts = AtomicUsize::new(0);
    let registry = TestRegistry::start(move |request| {
        let is_first = || attempts.fetch_add(1, Ordering::Relaxed) == 0;
        if request.target.contains("/blobs/") && is_first() {
            let location = "http://127.0.0.1:1/configuration";
            return TestResponse::new(307, "").with("Location", location);
        }
        serve_image(&image, request)
    });
    find(&registry).unwrap();
}

#[test]
fn wrong_content_is_refused() {
    let image = image();
    let other = Digest::of(b"other");
    let wrong = image.manifest.clone();
    let registry = TestRegistry::start(move |request| {
        if request.target.contains("/blobs/") {
            TestResponse::new(200, "{}")
        } else {
            TestResponse::new(200, wrong.clone())
        }
    });
    // The manifest has another digest than the name.
    let named: ImageReference = format!("{}/app@{other}", registry.host()).parse().unwrap();
    let error = client(&named, Secret::None).find_image(&named, Architecture::HOST);
    let expected = RegistryError::WrongDigest {
        part: "the manifest".to_owned(),
        expected: other,
        actual: Digest::of(&image.manifest),
    };
    assert_eq!(error.unwrap_err(), expected);
    // The configuration has another digest than in the manifest.
    let error = find(&registry).unwrap_err();
    let is_expected =
        matches!(&error, RegistryError::WrongDigest { part, .. } if part.contains("configuration"));
    assert!(is_expected, "{error:?}");
}

#[test]
fn a_document_has_a_maximum_size() {
    let content = vec![b' '; (4 << 20) + 1];
    let registry = TestRegistry::start(move |_| TestResponse::new(200, content.clone()));
    let error = find(&registry).unwrap_err();
    assert!(matches!(error, RegistryError::Image(_)), "{error:?}");
}

#[test]
fn an_index_that_contains_itself_ends() {
    // The digest of such an index cannot be correct, but it is only compared for names with a
    // digest.
    let mut content = "{}".to_owned();
    let mut documents = vec![content.clone()];
    for _ in 0..10 {
        let digest = Digest::of(content.as_bytes());
        content = format!(
            r#"{{"manifests":[{{"mediaType":"application/vnd.oci.image.index.v1+json","digest":"{digest}","size":1}}]}}"#
        );
        documents.push(content.clone());
    }
    let last = content;
    let registry = TestRegistry::start(move |request| {
        let is_requested = |document: &&String| {
            let digest = Digest::of(document.as_bytes()).to_string();
            request.target.ends_with(&digest)
        };
        let found = documents.iter().find(is_requested);
        TestResponse::new(200, found.unwrap_or(&last).clone())
    });
    let error = find(&registry).unwrap_err();
    assert!(error.to_string().contains("too many levels"), "{error}");
    assert_eq!(registry.targets().len(), 5);
}

#[test]
fn a_host_without_a_registry_is_not_reachable() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let reference: ImageReference = format!("{address}/app:1").parse().unwrap();
    let start = std::time::Instant::now();
    let error = client(&reference, Secret::None).find_image(&reference, Architecture::HOST);
    let error = error.unwrap_err();
    assert!(
        matches!(error, RegistryError::NotReachable { .. }),
        "{error:?}"
    );
    // The user learns of it without a wait.
    assert!(start.elapsed().as_millis() < 400);
}

#[test]
fn a_registry_with_a_certificate_of_the_host_is_trusted() {
    let image = image();
    let authority = TestAuthority::default();
    let registry =
        TestRegistry::start_with(Some(authority.public_server_config()), move |request| {
            serve_image(&image, request)
        });
    let directory = TestDirectory::new("registry");
    let reference = reference(&registry);
    let with_authorities = |bundle: Option<&Path>, for_registry: &[PathBuf]| {
        let mut client = client(&reference, Secret::None);
        client.setup.tls = TlsSetup::new(bundle, for_registry);
        // The address would otherwise be used without TLS.
        client.use_tls();
        client
    };
    let with_bundle = |bundle| with_authorities(bundle, &[]);
    let bundle = authority.write_bundle(&directory);
    download(&with_bundle(Some(&bundle)), &reference).unwrap();

    let other = TestDirectory::new("registry");
    let other = TestAuthority::default().write_bundle(&other);
    // An authority for this registry is sufficient, with and without those of the host.
    for of_host in [Some(other.as_path()), None] {
        let client = with_authorities(of_host, std::slice::from_ref(&bundle));
        download(&client, &reference).unwrap();
    }
    let error = download(&with_bundle(Some(&other)), &reference).unwrap_err();
    assert!(error.to_string().contains("does not trust"), "{error}");
    let error = download(&with_bundle(None), &reference).unwrap_err();
    assert!(
        error.to_string().contains("no list of certificate"),
        "{error}"
    );
}
