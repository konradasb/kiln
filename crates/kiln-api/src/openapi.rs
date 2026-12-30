//! Generation of the `OpenAPI` 3.1 document.

use schemars::generate::SchemaSettings;
use schemars::{Schema, SchemaGenerator};
use serde_json::{Map, Value, json};

use crate::Problem;
use crate::routes::{ROUTES, Route};

/// The version of the API. The major number is part of the paths, and the minor number increases
/// with each addition.
pub(crate) const VERSION: &str = "1.4";

/// Returns the document.
#[must_use]
pub fn document() -> Value {
    let mut generator = SchemaSettings::draft2020_12()
        .with(|settings| settings.definitions_path = "/components/schemas".into())
        .into_generator();
    let mut paths = Map::new();
    for route in ROUTES {
        let path = paths.entry(route.path).or_insert_with(|| json!({}));
        path[route.method.to_lowercase()] = operation(route, &mut generator);
    }
    json!({
        "openapi": "3.1.0",
        "info": {
            "title": "Kiln",
            "version": VERSION,
            "description": "Runs a virtual machine. See docs/INTERFACE.md for the rules that \
                            hold everywhere.",
            "license": { "name": "Apache-2.0", "identifier": "Apache-2.0" },
        },
        "paths": paths,
        "components": { "schemas": generator.take_definitions(true) },
    })
}

/// Returns the description of an operation.
fn operation(route: &Route, generator: &mut SchemaGenerator) -> Value {
    let mut operation = json!({
        "operationId": route.id,
        "summary": route.summary,
        "description": route.description,
        "parameters": parameters(route),
        "responses": responses(route, generator),
    });
    if let Some(schema_of) = route.body {
        operation["requestBody"] = json!({
            "required": true,
            "content": content("application/json", &schema_of(generator)),
        });
    }
    operation
}

/// Returns the descriptions of the responses to a request, by status.
fn responses(route: &Route, generator: &mut SchemaGenerator) -> Map<String, Value> {
    let mut responses = Map::new();
    for answer in route.answers {
        let mut response = json!({ "description": answer.description });
        if let Some(schema_of) = answer.body {
            let schema = schema_of(generator);
            response["content"] = if route.has_events() {
                let data = json!({
                    "type": "string",
                    "description": "The data of each event is this document.",
                    "contentMediaType": "application/json",
                    "contentSchema": schema,
                });
                json!({ route.content_type(): { "schema": data } })
            } else {
                content(route.content_type(), &schema)
            };
        }
        if let Some(content_type) = answer.content_type {
            // An empty schema denotes binary data.
            response["content"] = json!({ content_type: {} });
        }
        responses.insert(answer.status.to_string(), response);
    }
    let problem = generator.subschema_for::<Problem>();
    let failure = json!({
        "description": "The error. `code` identifies its cause",
        "content": content("application/problem+json", &problem),
    });
    responses.insert("default".to_owned(), failure);
    responses
}

/// Returns the descriptions of the parameters of a request.
fn parameters(route: &Route) -> Vec<Value> {
    let mut parameters = Vec::new();
    if route.path.contains("{vm}") {
        parameters.push(json!({
            "name": "vm",
            "in": "path",
            "required": true,
            "description": "The name of the VM",
            "schema": { "type": "string" },
        }));
    }
    if route.path.contains("{id}") {
        parameters.push(json!({
            "name": "id",
            "in": "path",
            "required": true,
            "description": "The ID of the device",
            "schema": { "type": "string" },
        }));
    }
    if route.has_events() {
        parameters.push(json!({
            "name": "Last-Event-ID",
            "in": "header",
            "description": "The number of the last event that the client has",
            "schema": { "type": "integer" },
        }));
    }
    parameters.push(json!({
        "name": "traceparent",
        "in": "header",
        "description": "The position of the request in a trace of the client, as in W3C Trace \
                        Context. An invalid value is ignored",
        "schema": { "type": "string" },
    }));
    parameters
}

/// Returns the `content` object for a schema and a media type.
fn content(content_type: &str, schema: &Schema) -> Value {
    json!({ content_type: { "schema": schema } })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checked_in_document_is_up_to_date() {
        let expected = include_str!("../../../docs/openapi.json");
        let actual = serde_json::to_string_pretty(&document()).unwrap();
        assert!(
            actual == expected.trim_end(),
            "run `cargo run -p kiln -- config openapi >docs/openapi.json`"
        );
    }

    #[test]
    fn every_reference_resolves() {
        fn check(value: &Value, document: &Value) {
            if let Some(reference) = value.get("$ref").and_then(Value::as_str) {
                let pointer = reference.strip_prefix('#').unwrap();
                assert!(document.pointer(pointer).is_some(), "{reference}");
            }
            match value {
                Value::Array(entries) => entries.iter().for_each(|entry| check(entry, document)),
                Value::Object(fields) => fields.values().for_each(|field| check(field, document)),
                _ => {}
            }
        }
        let document = document();
        check(&document, &document);
    }
}
