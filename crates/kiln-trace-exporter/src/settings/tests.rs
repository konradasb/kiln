//! Tests of the environment variables.

use super::*;

/// Reads the settings from these variables.
fn read(variables: &[(&str, &str)]) -> Result<Option<ExporterSettings>, SettingsError> {
    ExporterSettings::from_environment(|name| {
        // The process of the VM must not have a copy of them.
        assert!(!name.ends_with("HEADERS"), "{name}");
        value_in(variables, name)
    })
}

/// Reads the headers from these variables.
fn read_headers(variables: &[(&str, &str)]) -> Result<Headers, SettingsError> {
    headers_from_environment(|name| value_in(variables, name))
}

/// Returns the value of one of these variables.
fn value_in(variables: &[(&str, &str)], name: &str) -> Option<OsString> {
    assert!(VARIABLES.contains(&name), "{name}");
    let mut variables = variables.iter();
    let (_, value) = variables.find(|(other, _)| *other == name)?;
    Some(value.into())
}

/// Returns the endpoint for these variables.
fn endpoint_of(variables: &[(&str, &str)]) -> Option<String> {
    let settings = read(variables).unwrap();
    settings.map(|settings| settings.endpoint.to_string())
}

#[test]
fn the_export_is_off_by_default() {
    let endpoint = ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://a:1");
    assert_eq!(read(&[]), Ok(None));
    assert_eq!(read(&[("OTEL_SERVICE_NAME", "web")]), Ok(None));
    assert_eq!(read(&[("OTEL_EXPORTER_OTLP_ENDPOINT", "")]), Ok(None));
    assert_eq!(read(&[endpoint, ("OTEL_SDK_DISABLED", "TRUE")]), Ok(None));
    assert_eq!(
        read(&[endpoint, ("OTEL_TRACES_EXPORTER", "none")]),
        Ok(None)
    );
    assert_eq!(
        read(&[endpoint, ("OTEL_TRACES_SAMPLER", "always_off")]),
        Ok(None)
    );
}

#[test]
fn an_endpoint_turns_the_export_on() {
    let all = ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://a:1");
    let traces = ("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT", "http://b:2/x");
    let expected = |text: &str| Some(text.to_owned());
    assert_eq!(endpoint_of(&[all]), expected("http://a:1/v1/traces"));
    assert_eq!(endpoint_of(&[all, traces]), expected("http://b:2/x"));
    assert_eq!(
        endpoint_of(&[("OTEL_TRACES_EXPORTER", "otlp")]),
        expected("http://localhost:4318/v1/traces")
    );
}

#[test]
fn the_variables_for_traces_take_precedence() {
    let settings = read(&[
        ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://a:1"),
        ("OTEL_EXPORTER_OTLP_TIMEOUT", "500"),
        ("OTEL_EXPORTER_OTLP_TRACES_TIMEOUT", "99999999"),
        ("OTEL_EXPORTER_OTLP_PROTOCOL", "grpc"),
        ("OTEL_EXPORTER_OTLP_TRACES_PROTOCOL", "http/json"),
    ]);
    let settings = settings.unwrap().unwrap();
    assert_eq!(settings.timeout, MAX_TIMEOUT);
    let all = ("OTEL_EXPORTER_OTLP_HEADERS", "a=b");
    let traces = (
        "OTEL_EXPORTER_OTLP_TRACES_HEADERS",
        "authorization=Bearer%20secret",
    );
    let header = |name: &str, value: &str| (name.to_owned(), value.to_owned());
    assert_eq!(read_headers(&[]).unwrap(), []);
    assert_eq!(read_headers(&[all]).unwrap(), [header("a", "b")]);
    let expected = header("authorization", "Bearer secret");
    assert_eq!(read_headers(&[all, traces]).unwrap(), [expected]);
}

#[test]
fn the_resource_has_a_service() {
    let resource = |variables: &[(&str, &str)]| {
        let endpoint = ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://a:1");
        let settings = read(&[&[endpoint], variables].concat()).unwrap().unwrap();
        let names = settings.resource.into_iter();
        let names = names.filter(|(key, _)| key == "service.name" || key == "zone");
        names.map(|(_, value)| value).collect::<Vec<_>>()
    };
    let attributes = ("OTEL_RESOURCE_ATTRIBUTES", "service.name=a,zone=eu%2C1");
    assert_eq!(resource(&[]), ["kiln"]);
    assert_eq!(resource(&[attributes]), ["a", "eu,1"]);
    assert_eq!(
        resource(&[attributes, ("OTEL_SERVICE_NAME", "b")]),
        ["eu,1", "b"]
    );
}

#[test]
fn an_error_names_the_variable_and_not_its_value() {
    for (variable, value) in [
        ("OTEL_EXPORTER_OTLP_ENDPOINT", "https://secret"),
        ("OTEL_EXPORTER_OTLP_HEADERS", "secret"),
        ("OTEL_EXPORTER_OTLP_HEADERS", "a=secret%0d%0ab"),
        ("OTEL_EXPORTER_OTLP_HEADERS", "a b=secret"),
        ("OTEL_EXPORTER_OTLP_PROTOCOL", "secret"),
        ("OTEL_EXPORTER_OTLP_TIMEOUT", "secret"),
        ("OTEL_EXPORTER_OTLP_TIMEOUT", "0"),
        ("OTEL_RESOURCE_ATTRIBUTES", "secret"),
        ("OTEL_TRACES_EXPORTER", "secret"),
        ("OTEL_TRACES_SAMPLER", "secret"),
    ] {
        let endpoint = ("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT", "http://a:1");
        let others: &[_] = if variable.ends_with("ENDPOINT") {
            &[]
        } else {
            &[endpoint]
        };
        let variables = [&[(variable, value)], others].concat();
        let error = if variable.ends_with("HEADERS") {
            read_headers(&variables).unwrap_err()
        } else {
            read(&variables).unwrap_err()
        };
        let message = error.to_string();
        assert!(message.starts_with(variable), "{message}");
        assert!(!message.contains("secret"), "{message}");
    }
}
