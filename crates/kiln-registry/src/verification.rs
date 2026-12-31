//! Tools for tests: a registry in the test process, and an entry point for the fuzz target.
#![expect(
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    reason = "a test fails by panicking"
)]

mod test_registry;

use std::io::{BufReader, Read};

use kiln_oci_image::{Architecture, ManifestDocument};

use crate::challenge::Challenge;
use crate::credentials;
use crate::proxy;
use crate::registry::ServerMessage;
use crate::response::Response;
use crate::token::TokenDocument;
use crate::url::Url;

pub use test_registry::{TestRegistry, TestRequest, TestResponse, serve_image};

/// Passes bytes from a server through all parsers.
pub fn parse_response(bytes: &[u8]) {
    let _ = proxy::read_status(&mut &*bytes);
    let Ok(mut response) = Response::read(BufReader::new(bytes)) else {
        return;
    };
    let base = Url::parse("https://registry.example/v2/app/blobs/a").unwrap();
    if let Some(url) = response.header("location").and_then(|to| base.join(to)) {
        // No part of the URL can add a line to the request.
        assert!(url.target.starts_with('/'));
        let text = format!("{}{}", url.origin, url.target);
        assert!(text.bytes().all(|byte| byte.is_ascii_graphic()));
    }
    let challenges = response.headers("www-authenticate");
    let challenges = challenges.flat_map(Challenge::parse_all);
    for challenge in challenges {
        let _ = challenge.parameter("realm").and_then(Url::parse);
    }
    let mut content = Vec::new();
    let is_complete = response.read_to_end(&mut content).is_ok();
    let _ = is_complete.then(|| response.into_connection());
    if let Some(authorization) = TokenDocument::authorization(&content) {
        let header = authorization.header().strip_prefix("Bearer ").unwrap();
        assert!(header.bytes().all(|byte| byte.is_ascii_graphic()));
    }
    let _ = ServerMessage::read(&content);
    let _ = ManifestDocument::read(&content, Architecture::Amd64);
    let _ = credentials::parse(&content);
}
