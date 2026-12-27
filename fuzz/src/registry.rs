//! Responses of registries for container images, and of their token servers.

/// Passes a response through all parsers of the client.
pub fn registry(data: &[u8]) {
    kiln_registry::verification::parse_response(data);
}
