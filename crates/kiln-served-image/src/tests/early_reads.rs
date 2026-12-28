//! Tests of reads before the start of the thread. The server runs in another thread.

use super::*;

/// Connects an image to a server that runs `serve` after the handshake. Returns the result of the
/// early read of these pieces, and the image.
fn fetch(
    timeout: Duration,
    numbers: Range<u64>,
    serve: impl FnOnce(&mut Client) + Send,
) -> (Result<(), ServerError>, ServedImage) {
    let path = socket_path();
    let server = DiskServer::listen(&path).unwrap();
    let settings = ServerSettings {
        timeout,
        ..settings(&path)
    };
    let outcome = thread::scope(|scope| {
        scope.spawn(|| {
            let mut client = server.accept().unwrap();
            client.greet(pieces(), &cache_file(COUNT * PIECE)).unwrap();
            serve(&mut client);
            // The connection stays open until the image is dropped or has reported an error.
            while let Ok(Some(KilnMessage::Want(_))) = client.receive() {}
        });
        let (image, _) = ServedImage::connect(settings).unwrap();
        let result = image.fetch_before_start(&pieces().positions(&numbers));
        // The image keeps its pieces, but the server sees the end of the connection.
        let shared = image.share();
        (result, shared)
    });
    fs::remove_file(path).unwrap();
    outcome
}

/// Returns the next range that Kiln wants.
fn wanted(client: &mut Client) -> Part {
    match client.receive().unwrap() {
        Some(KilnMessage::Want(part)) => part,
        other => unreachable!("{other:?}"),
    }
}

#[test]
fn an_early_read_waits_for_all_its_pieces() {
    let (result, image) = fetch(LONG, 1..5, |client| {
        assert_eq!(wanted(client), part(1..5));
        for numbers in [3..5, 7..8, 0..3] {
            let ready = ServerMessage::Ready(part(numbers));
            client.send(&ready, None).unwrap();
        }
    });
    result.unwrap();
    assert!(image.is_ready(&(0..5 * PIECE)));
    // The end of the image limits the range.
    let (result, _) = fetch(LONG, 0..COUNT, |client| {
        let ready = ServerMessage::Ready(part(0..COUNT));
        client.send(&ready, None).unwrap();
    });
    result.unwrap();
}

#[test]
fn an_early_read_fails_without_its_pieces() {
    let unavailable = |numbers| {
        let Part { position, size } = part(numbers);
        ServerMessage::Unavailable {
            position,
            size,
            message: "gone".to_owned(),
        }
    };
    let (result, _) = fetch(LONG, 0..2, |client| {
        wanted(client);
        // Only the second message concerns the read.
        client.send(&unavailable(4..5), None).unwrap();
        client.send(&unavailable(1..2), None).unwrap();
    });
    let error = result.unwrap_err().to_string();
    assert!(error.contains("gone"), "{error}");

    let (result, _) = fetch(Duration::from_millis(200), 0..2, |client| {
        client
            .send(&ServerMessage::Ready(part(0..1)), None)
            .unwrap();
    });
    let error = result.unwrap_err();
    assert!(matches!(error, ServerError::Late { .. }), "{error}");

    let wrong = ServerMessage::Ready(Part {
        position: 1,
        size: PIECE,
    });
    let (result, _) = fetch(LONG, 0..2, |client| client.send(&wrong, None).unwrap());
    let error = result.unwrap_err();
    assert!(matches!(error, ServerError::Rule(_)), "{error}");
}

#[test]
fn only_the_first_connection_serves_early_reads() {
    let (_, image) = fetch(LONG, 0..0, |_| {});
    let error = image.fetch_before_start(&(0..PIECE)).unwrap_err();
    assert!(matches!(error, ServerError::NotGreeted), "{error}");
}
