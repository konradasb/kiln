//! Tests of the download of layers.

use kiln_error_codes::ErrorCode;

use super::*;

/// Starts a registry that changes the responses with layers. The function receives the number of
/// the response, from 0.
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
fn a_connection_that_fails_after_the_last_byte_changes_nothing() {
    let registry = changing(|_, mut response| {
        if response.status == 200 && response.body.len() > 100_000 {
            // The last chunk, which marks the end, is missing.
            let size = format!("{:x}\r\n", response.body.len());
            response.body = [size.as_bytes(), &response.body, b"\r\n"].concat();
            response.sent = Some(response.body.len());
            response = response.with("Transfer-Encoding", "chunked");
        }
        response
    });
    result(&registry).unwrap();
    let requests = registry.requests();
    let mut ranges = requests
        .iter()
        .filter_map(|request| request.header("range"));
    assert_eq!(ranges.next(), None);
}

#[test]
fn a_repeated_part_of_a_layer_is_no_progress() {
    let registry = changing(|number, response| match response.status {
        // Without a limit, the download would now end with another error.
        _ if number >= 20 => TestResponse::new(404, ""),
        206 => TestResponse::new(416, ""),
        _ => TestResponse {
            sent: (response.body.len() > 100_000).then_some(100_000),
            ..response
        },
    });
    let error = result(&registry).unwrap_err();
    assert!(error.to_string().contains("connection"), "{error:?}");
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
    let answer = r#"{"errors": [{"code": "BLOB_UNKNOWN", "message": "blob unknown"}]}"#;
    let registry = changing(move |_, _| TestResponse::new(404, answer));
    let error = result(&registry).unwrap_err();
    assert_eq!(error.code(), ErrorCode::RegistryResponse);
    let text = error.to_string();
    assert!(text.contains("is missing, blobs/sha256:"), "{text}");
    assert!(text.ends_with(": blob unknown"), "{text}");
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
    let directory = TestDirectory::new("registry");
    fs::write(directory.join("file"), "").unwrap();
    let file = File::open(directory.join("file")).unwrap();
    let layer = LayerFile {
        digest,
        size,
        file: &file,
    };
    let error = client.download_layers(&reference, &documents, &[layer]);
    assert!(matches!(error, Err(RegistryError::Storage(_))), "{error:?}");
    assert_eq!(io::copy(&mut &file, &mut io::sink()).unwrap(), 0);
}

/// Downloads the test image to files that `existing` creates from the correct content. Returns the
/// result and the ranges of the requests for layers.
fn download_again(
    registry: &TestRegistry,
    existing: impl Fn(&[u8]) -> Vec<u8>,
) -> (Result<(), RegistryError>, Vec<Option<String>>) {
    let blobs = image().blobs;
    let reference = reference(registry);
    let client = client(&reference, Secret::None);
    let documents = client.find_image(&reference, Architecture::HOST).unwrap();
    let layers = documents.image(Architecture::HOST).unwrap();
    let directory = TestDirectory::new("registry");
    let open = |digest: &Digest| {
        let path = directory.join(digest.digits());
        fs::write(&path, existing(&blobs[digest])).unwrap();
        File::options().read(true).write(true).open(path).unwrap()
    };
    let files: Vec<_> = layers
        .layer_files()
        .map(|(digest, size)| (digest, size, open(&digest)))
        .collect();
    let targets: Vec<_> = files
        .iter()
        .map(|(digest, size, file)| LayerFile {
            digest: *digest,
            size: *size,
            file,
        })
        .collect();
    let before = registry.requests().len();
    let result = client.download_layers(&reference, &documents, &targets);
    if result.is_ok() {
        for (digest, ..) in &files {
            let content = fs::read(directory.join(digest.digits())).unwrap();
            assert!(content == blobs[digest]);
        }
    }
    let requests = registry.requests().split_off(before);
    let ranges = requests.iter().map(|request| request.header("range"));
    let mut ranges: Vec<_> = ranges.map(|range| range.map(str::to_owned)).collect();
    ranges.sort();
    (result, ranges)
}

#[test]
fn a_later_download_requests_only_the_rest() {
    let registry = changing(|_, response| response);
    let (result, ranges) = download_again(&registry, |content| {
        content[..content.len().min(70_000)].to_vec()
    });
    result.unwrap();
    // The layer of 10 bytes is complete. The empty file could also be a download without a start.
    let rest = Some("bytes=70000-".to_owned());
    assert_eq!(ranges, [None, rest.clone(), rest]);
}

#[test]
fn complete_layers_are_not_requested_again() {
    let registry = changing(|_, response| response);
    let (result, ranges) = download_again(&registry, <[u8]>::to_vec);
    result.unwrap();
    // The empty file could also be a download without a start.
    assert_eq!(ranges, [None]);
}

#[test]
fn a_damaged_part_of_a_layer_is_replaced() {
    let registry = changing(|_, response| response);
    let damaged = |content: &[u8]| {
        let mut part = content[..content.len().min(70_000)].to_vec();
        if let Some(byte) = part.first_mut() {
            *byte ^= 1;
        }
        part
    };
    let (result, ranges) = download_again(&registry, damaged);
    result.unwrap();
    let rest = Some("bytes=70000-".to_owned());
    assert_eq!(ranges, [None, None, None, None, rest.clone(), rest]);
}

#[test]
fn a_file_that_is_larger_than_its_layer_is_replaced() {
    let registry = changing(|_, response| response);
    let (result, ranges) = download_again(&registry, |content| [content, b"more"].concat());
    result.unwrap();
    assert_eq!(ranges, [None, None, None, None]);
}

#[test]
fn a_registry_with_wrong_content_is_refused_after_a_damaged_part() {
    let registry = changing(|_, mut response| {
        response.body.fill(7);
        response
    });
    let (result, _) = download_again(&registry, |content| vec![7; content.len().min(5)]);
    let error = result.unwrap_err();
    assert!(
        matches!(error, RegistryError::WrongDigest { .. }),
        "{error:?}"
    );
}
