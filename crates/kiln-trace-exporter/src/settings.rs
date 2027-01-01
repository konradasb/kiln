//! The configuration of the exporter, from the environment variables that OpenTelemetry specifies.

use std::ffi::OsString;
use std::time::Duration;

use thiserror::Error;

use crate::endpoint::{Endpoint, EndpointError, UrlKind};
use crate::variable_list;

/// The environment variables that configure the exporter.
pub const VARIABLES: [&str; 13] = [
    "OTEL_EXPORTER_OTLP_ENDPOINT",
    "OTEL_EXPORTER_OTLP_HEADERS",
    "OTEL_EXPORTER_OTLP_PROTOCOL",
    "OTEL_EXPORTER_OTLP_TIMEOUT",
    "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
    "OTEL_EXPORTER_OTLP_TRACES_HEADERS",
    "OTEL_EXPORTER_OTLP_TRACES_PROTOCOL",
    "OTEL_EXPORTER_OTLP_TRACES_TIMEOUT",
    "OTEL_RESOURCE_ATTRIBUTES",
    "OTEL_SDK_DISABLED",
    "OTEL_SERVICE_NAME",
    "OTEL_TRACES_EXPORTER",
    "OTEL_TRACES_SAMPLER",
];

/// The endpoint of a collector with default settings on the same host.
const DEFAULT_ENDPOINT: &str = "http://localhost:4318";

/// The default time limit for the export of a batch.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

/// The maximum time limit. A process ends only after the export of its last batch.
const MAX_TIMEOUT: Duration = Duration::from_mins(5);

/// The attribute with the name of the service.
const SERVICE_NAME: &str = "service.name";

/// The destination of the exporter's log messages.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LogOutput {
    /// Standard error of the calling process.
    Inherited,
    /// Nowhere. The exporter also closes standard error, so a program that reads the messages of a
    /// short command does not wait for the exporter.
    Discarded,
}

/// The configuration of the exporter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExporterSettings {
    /// The destination.
    pub(crate) endpoint: Endpoint,
    /// The time limit for the export of a batch, including repetitions.
    pub(crate) timeout: Duration,
    /// The attributes of the resource, which describe the origin of all spans.
    pub(crate) resource: Vec<(String, String)>,
}

/// The reason why the environment variables are not usable. The message does not contain the value,
/// which can be a secret.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
#[non_exhaustive]
pub enum SettingsError {
    /// The endpoint is invalid.
    #[error("{variable}: {source}")]
    Endpoint {
        /// The variable.
        variable: &'static str,
        /// The cause.
        source: EndpointError,
    },
    /// The protocol, the exporter or the sampler is not supported.
    #[error("{variable}: Kiln supports only {supported}")]
    NotSupported {
        /// The variable.
        variable: &'static str,
        /// The supported values.
        supported: &'static str,
    },
    /// The value is not valid.
    #[error("{variable}: expected {expected}")]
    Invalid {
        /// The variable.
        variable: &'static str,
        /// The valid values.
        expected: &'static str,
    },
}

impl ExporterSettings {
    /// Reads the settings, except for the headers of `OTEL_EXPORTER_OTLP_HEADERS`. These can
    /// contain credentials, and the exporter reads them itself. `variable` returns the value of an
    /// environment variable. Returns `None` if the export is off, which is the case unless a
    /// variable selects an endpoint or the exporter `otlp`.
    ///
    /// # Errors
    ///
    /// Fails if a variable has an invalid value.
    pub fn from_environment(
        variable: impl Fn(&str) -> Option<OsString>,
    ) -> Result<Option<Self>, SettingsError> {
        let variable = |name| setting(&variable, name);
        let either = |traces, all| either(variable, traces, all);
        if variable("OTEL_SDK_DISABLED")?
            .is_some_and(|(_, value)| value.eq_ignore_ascii_case("true"))
        {
            return Ok(None);
        }
        let is_selected = match variable("OTEL_TRACES_EXPORTER")? {
            Some((_, value)) if value == "none" => return Ok(None),
            Some((_, value)) if value == "otlp" => true,
            Some((variable, _)) => {
                return Err(SettingsError::NotSupported {
                    variable,
                    supported: "`otlp` and `none`",
                });
            }
            None => false,
        };
        let Some(endpoint) = endpoint(
            variable("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT")?,
            variable("OTEL_EXPORTER_OTLP_ENDPOINT")?,
            is_selected,
        )?
        else {
            return Ok(None);
        };
        check_protocol(either(
            "OTEL_EXPORTER_OTLP_TRACES_PROTOCOL",
            "OTEL_EXPORTER_OTLP_PROTOCOL",
        )?)?;
        if !samples(variable("OTEL_TRACES_SAMPLER")?)? {
            return Ok(None);
        }
        Ok(Some(Self {
            endpoint,
            timeout: timeout(either(
                "OTEL_EXPORTER_OTLP_TRACES_TIMEOUT",
                "OTEL_EXPORTER_OTLP_TIMEOUT",
            )?)?,
            resource: resource(
                variable("OTEL_RESOURCE_ATTRIBUTES")?,
                variable("OTEL_SERVICE_NAME")?,
            )?,
        }))
    }
}

/// A variable with its value, if it is set.
type Setting = Option<(&'static str, String)>;

/// Reads a variable. The specification requires an empty value to be treated as an unset variable.
fn setting(
    variable: impl Fn(&str) -> Option<OsString>,
    name: &'static str,
) -> Result<Setting, SettingsError> {
    match variable(name) {
        Some(value) if !value.is_empty() => match value.into_string() {
            Ok(value) => Ok(Some((name, value))),
            Err(_) => Err(SettingsError::Invalid {
                variable: name,
                expected: "a text in UTF-8",
            }),
        },
        _ => Ok(None),
    }
}

/// Reads the variable for traces, which takes precedence over the one for all signals.
fn either(
    variable: impl Fn(&'static str) -> Result<Setting, SettingsError>,
    traces: &'static str,
    all: &'static str,
) -> Result<Setting, SettingsError> {
    match variable(traces)? {
        Some(value) => Ok(Some(value)),
        None => variable(all),
    }
}

/// Additional headers of each request, with their names and values. They can contain credentials,
/// so only the exporter reads them, and not the process of the VM.
pub(crate) type Headers = Vec<(String, String)>;

/// Reads the additional headers. `variable` returns the value of an environment variable.
pub(crate) fn headers_from_environment(
    variable: impl Fn(&str) -> Option<OsString>,
) -> Result<Headers, SettingsError> {
    headers(either(
        |name| setting(&variable, name),
        "OTEL_EXPORTER_OTLP_TRACES_HEADERS",
        "OTEL_EXPORTER_OTLP_HEADERS",
    )?)
}

/// Returns the endpoint, or `None` if there is none. `is_selected` enables the default endpoint.
fn endpoint(
    traces: Setting,
    all: Setting,
    is_selected: bool,
) -> Result<Option<Endpoint>, SettingsError> {
    let (variable, url, kind) = match (traces, all) {
        (Some((variable, url)), _) => (variable, url, UrlKind::Traces),
        (None, Some((variable, url))) => (variable, url, UrlKind::Base),
        (None, None) if is_selected => ("", DEFAULT_ENDPOINT.to_owned(), UrlKind::Base),
        (None, None) => return Ok(None),
    };
    let endpoint = Endpoint::parse(url.trim(), kind);
    endpoint
        .map(Some)
        .map_err(|source| SettingsError::Endpoint { variable, source })
}

/// Checks the protocol. A collector for `http/protobuf` accepts JSON at the same address, but one
/// for `grpc` does not.
fn check_protocol(protocol: Setting) -> Result<(), SettingsError> {
    match protocol {
        Some((variable, value)) if !["http/json", "http/protobuf"].contains(&value.as_str()) => {
            Err(SettingsError::NotSupported {
                variable,
                supported: "`http/json`, at the port 4318 of most collectors",
            })
        }
        _ => Ok(()),
    }
}

/// Returns whether spans are recorded at all. A trace that a client has started follows the
/// decision of the client.
fn samples(sampler: Setting) -> Result<bool, SettingsError> {
    match sampler {
        Some((_, value)) if value == "always_off" => Ok(false),
        Some((variable, value)) if value != "parentbased_always_on" => {
            Err(SettingsError::NotSupported {
                variable,
                supported: "`parentbased_always_on` and `always_off`",
            })
        }
        _ => Ok(true),
    }
}

/// Parses the additional headers.
fn headers(list: Setting) -> Result<Headers, SettingsError> {
    let Some((variable, list)) = list else {
        return Ok(Vec::new());
    };
    let is_token = |byte: u8| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte);
    let is_text = |byte: u8| byte == b' ' || byte.is_ascii_graphic();
    let headers = variable_list::parse(&list);
    let headers = headers.filter(|headers| {
        let mut headers = headers.iter();
        headers.all(|(name, value)| name.bytes().all(is_token) && value.bytes().all(is_text))
    });
    headers.ok_or(SettingsError::Invalid {
        variable,
        expected: "a list such as `name=value,name=value`",
    })
}

/// Parses the time limit in milliseconds.
fn timeout(limit: Setting) -> Result<Duration, SettingsError> {
    let Some((variable, limit)) = limit else {
        return Ok(DEFAULT_TIMEOUT);
    };
    let limit = limit.trim().parse().ok().filter(|limit| *limit != 0);
    limit
        .map(|limit| Duration::from_millis(limit).min(MAX_TIMEOUT))
        .ok_or(SettingsError::Invalid {
            variable,
            expected: "a number of milliseconds",
        })
}

/// Returns the attributes of the resource.
fn resource(attributes: Setting, name: Setting) -> Result<Vec<(String, String)>, SettingsError> {
    let mut resource = match attributes {
        Some((variable, list)) => variable_list::parse(&list).ok_or(SettingsError::Invalid {
            variable,
            expected: "a list such as `key=value,key=value`",
        })?,
        None => Vec::new(),
    };
    if let Some((_, name)) = name {
        resource.retain(|(key, _)| key != SERVICE_NAME);
        resource.push((SERVICE_NAME.to_owned(), name));
    }
    let defaults = [
        (SERVICE_NAME, "kiln"),
        ("service.version", env!("CARGO_PKG_VERSION")),
        ("telemetry.sdk.language", "rust"),
        ("telemetry.sdk.name", "kiln"),
        ("telemetry.sdk.version", env!("CARGO_PKG_VERSION")),
    ];
    for (key, value) in defaults {
        if !resource.iter().any(|(other, _)| other == key) {
            resource.push((key.to_owned(), value.to_owned()));
        }
    }
    Ok(resource)
}

#[cfg(test)]
mod tests;
