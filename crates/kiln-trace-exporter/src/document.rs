//! The export request of OTLP in the JSON encoding.

use kiln_trace::{AttributeValue, SpanRecord};
use serde::Serialize;

/// The body of an export request.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ExportRequest<'spans> {
    /// The spans of each resource. There is only one.
    resource_spans: [ResourceSpans<'spans>; 1],
}

/// The spans of a resource.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ResourceSpans<'spans> {
    /// The origin of the spans.
    resource: Resource<'spans>,
    /// The spans of each library. There is only one.
    scope_spans: [ScopeSpans<'spans>; 1],
}

/// The origin of spans.
#[derive(Debug, Serialize)]
struct Resource<'spans> {
    /// The attributes.
    attributes: Vec<Attribute<'spans>>,
}

/// An attribute of the resource.
#[derive(Debug, Serialize)]
struct Attribute<'spans> {
    /// The name.
    key: &'spans str,
    /// The value.
    value: AttributeValue,
}

/// The spans of a library.
#[derive(Debug, Serialize)]
struct ScopeSpans<'spans> {
    /// The library.
    scope: Scope,
    /// The spans.
    spans: &'spans [SpanRecord],
}

/// A library that creates spans.
#[derive(Debug, Serialize)]
struct Scope {
    /// The name.
    name: &'static str,
    /// The version.
    version: &'static str,
}

/// Returns the export request for these spans, without line breaks.
pub(crate) fn export_request(
    resource: &[(String, String)],
    spans: &[SpanRecord],
) -> serde_json::Result<Vec<u8>> {
    let attributes = resource.iter().map(|(key, value)| Attribute {
        key,
        value: AttributeValue::from(value.as_str()),
    });
    serde_json::to_vec(&ExportRequest {
        resource_spans: [ResourceSpans {
            resource: Resource {
                attributes: attributes.collect(),
            },
            scope_spans: [ScopeSpans {
                scope: Scope {
                    name: "kiln",
                    version: env!("CARGO_PKG_VERSION"),
                },
                spans,
            }],
        }],
    })
}
