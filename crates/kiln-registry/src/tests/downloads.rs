//! Tests of the download of layers.

use super::*;

/// Starts a registry that changes the responses with layers. The function receives the number of the
/// response, from 0.
fn changing(
    change: impl Fn(usize, TestResponse) -> TestResponse + Send + Sync + 'static,
) -> TestRegistry {
    let image = image();
    let layers: Vec<_> = {
        let documents = find(&{
            let image = image.clone();
            TestRegistry::start(move |request| serve_image(&image, request))
        });
        let found = documents.unwrap().image(Architecture::HOST).unwrap();
        found.layer_digests().map(Digest::to_string).collect()
    };
    let count = AtomicUsize::new(0);
    TestRegistry::start(move |request| {
        let response = serve_image(&image, request);
        if layers.iter().any(|layer| request.target.ends_with(layer)) {
            change(count.fetch_add(1, Ordering::Relaxed), response)
        } else {
            response
        }
    })
}

/// Downloads the test image.
fn result(registry: &TestRegistry) -> Result<(), RegistryError> {
    let reference = reference(registry);
    download(&client(&reference, Secret::None), &reference)
}

#[test]
fn an_interrupted_download_continues() {
    let registry = changing(|_, response| TestResponse {
        // No connection transfers more than this.
        sent: (response.body.len() > 100_000).then_some(100_000),
        ..response
    });
    result(&registry).unwrap();
    let requests = registry.requests();
    let ranges: Vec<_> = requests
        .iter()
        .filter_map(|request| request.header("range"))
        .collect();
    assert!(ranges.contains(&"bytes=200000-"), "{ranges:?}");
}

#[test]
fn a_server_without_ranges_sends_everything_again() {
    let image = image();
    let is_first = Mutex::new(true);
    let registry = TestRegistry::start(move |request| {
        let mut request = request.clone();
        request.headers.retain(|(name, _)| name != "range");
        let mut response = serve_image(&image, &request);
        if response.body.len() == 300_000 && std::mem::take(&mut *is_first.lock().unwrap()) {
            response.sent = Some(150_000);
        }
        response
    });
    result(&registry).unwrap();
}

#[test]
fn a_temporary_error_is_retried() {
    let registry = changing(|number, response| match number {
        0 => TestResponse::new(503, "busy"),
        _ => response,
    });
    result(&registry).unwrap();
}

#[test]
fn a_wrong_layer_is_refused() {
    let registry = changing(|_, mut response| {
        if let Some(byte) = response.body.get_mut(5) {
            *byte ^= 1;
        }
        response
    });
    let error = result(&registry).unwrap_err();
    assert!(
        matches!(error, RegistryError::WrongDigest { .. }),
        "{error:?}"
    );
}

#[test]
fn a_layer_with_another_size_is_refused() {
    let registry = changing(|_, mut response| {
        response.body.push(0);
        response
    });
    let error = result(&registry).unwrap_err();
    assert!(error.to_string().contains("size of a layer"), "{error}");
}

#[test]
fn a_missing_layer_is_an_error() {
    let registry = changing(|_, _| TestResponse::new(404, ""));
    let error = result(&registry).unwrap_err();
    assert!(matches!(error, RegistryError::NotFound { .. }), "{error:?}");
}

#[test]
fn a_file_that_cannot_be_written_is_an_error() {
    let image = image();
    let registry = TestRegistry::start(move |request| serve_image(&image, request));
    let reference = reference(&registry);
    let client = client(&reference, Secret::None);
    let documents = client.find_image(&reference, Architecture::HOST).unwrap();
    let image = documents.image(Architecture::HOST).unwrap();
    let (digest, size) = image.layer_files().next().unwrap();
    let directory = Directory::new();
    fs::write(directory.0.join("file"), "").unwrap();
    let file = File::open(directory.0.join("file")).unwrap();
    let layer = LayerFile {
        digest,
        size,
        file: &file,
    };
    let error = client.download_layers(&reference, &documents, &[layer]);
    assert!(matches!(error, Err(RegistryError::Storage(_))), "{error:?}");
    assert_eq!(io::copy(&mut &file, &mut io::sink()).unwrap(), 0);
}
