//! The part of a command in a trace of OpenTelemetry.
//!
//! The environment variable `TRACEPARENT` makes a command a part of the caller's trace. The command
//! passes the context on to the process of the VM with each request, also if the command itself
//! exports no spans.
#![expect(unsafe_code, reason = "the start of the exporter is a fork")]

use std::env;

use kiln_sdk::Client;
use kiln_trace::{Entered, Span, SpanKind, TraceContext};

use crate::Command;

/// The environment variable with the context of the caller, in the format of the header.
const CONTEXT_VARIABLE: &str = "TRACEPARENT";

/// The trace of a command, which is the current one of the main thread until its end.
#[derive(Debug)]
pub(crate) struct CommandTrace(Option<(Entered, Span)>);

/// The role of a command in a trace.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Role {
    /// The command has a span with this name.
    Span(&'static str),
    /// The process of a VM. It has a span for each request, but none for itself.
    Server,
    /// The command only passes the context on.
    Bystander,
}

impl CommandTrace {
    /// Turns the export of spans on if the environment requests it, and begins the span of a
    /// command.
    ///
    /// # Safety
    ///
    /// This process must not have other threads.
    pub(crate) unsafe fn begin(command: &Command) -> Self {
        let role = Role::of(command);
        // SAFETY: the caller guarantees the same.
        unsafe { start_export(command, role) };
        if role == Role::Server {
            return Self(None);
        }
        let parent = env::var(CONTEXT_VARIABLE).ok();
        let parent = parent.as_deref().and_then(TraceContext::parse);
        let span = match role {
            Role::Span(name) => Span::begin(name, SpanKind::Internal, parent),
            Role::Server | Role::Bystander => Span::none(),
        };
        let entered = kiln_trace::enter(span.context().or(parent));
        Self(Some((entered, span)))
    }

    /// Marks the command as failed, unless its span has ended.
    pub(crate) fn fail(&mut self) {
        if let Some((_, span)) = &mut self.0 {
            span.fail();
        }
    }

    /// Ends the span. Later operations of this process are not part of the trace.
    pub(crate) fn end(&mut self) {
        self.0 = None;
    }
}

/// Returns a client whose requests belong to the trace of the command.
pub(crate) fn continued_by(client: Client) -> Client {
    match kiln_trace::current() {
        Some(context) => client.with_trace_context(&context.to_string()),
        None => client,
    }
}

impl Role {
    /// Returns the role of a command. Only commands that change a VM or work in a guest have a
    /// span, and only those that end by themselves.
    fn of(command: &Command) -> Self {
        Self::Span(match command {
            #[cfg(target_os = "linux")]
            Command::Run(_) => "kiln run",
            #[cfg(target_os = "linux")]
            Command::Create(_) => "kiln create",
            Command::Start(_) => "kiln start",
            Command::Stop(_) => "kiln stop",
            Command::Pause(_) => "kiln pause",
            Command::Resume(_) => "kiln resume",
            Command::Remove(_) => "kiln rm",
            Command::Reclaim(_) => "kiln reclaim",
            Command::Resize(_) => "kiln resize",
            Command::Update(_) => "kiln update",
            Command::Device(_) => "kiln device",
            Command::Exec(_) => "kiln exec",
            Command::CopyFiles(_) => "kiln cp",
            Command::Dump(_) => "kiln dump",
            Command::Snapshot(_) => "kiln snapshot",
            #[cfg(target_os = "linux")]
            Command::Fork(_) => "kiln fork",
            #[cfg(target_os = "linux")]
            Command::Migrate(_) => "kiln migrate",
            #[cfg(target_os = "linux")]
            Command::Disk(_) => "kiln disk",
            #[cfg(target_os = "linux")]
            Command::Serve(serve) if serve.is_server() => return Self::Server,
            _ => return Self::Bystander,
        })
    }
}

/// Starts the exporter if the environment selects a collector. Tracing must not prevent a command,
/// so a failure is only a warning.
///
/// # Safety
///
/// This process must not have other threads.
#[cfg(target_os = "linux")]
unsafe fn start_export(command: &Command, role: Role) {
    use kiln_trace_exporter::{ExporterSettings, LogOutput, start};

    if role == Role::Bystander {
        return;
    }
    let settings = match ExporterSettings::from_environment(|name| env::var_os(name)) {
        Ok(Some(settings)) => settings,
        Ok(None) => return,
        Err(error) => {
            log::warn!("traces are not exported: {error}");
            return;
        }
    };
    let log_output = match (role, command) {
        (Role::Server, _) => LogOutput::Inherited,
        (_, Command::Run(run)) if !run.is_detached() => LogOutput::Inherited,
        _ => LogOutput::Discarded,
    };
    // SAFETY: the caller guarantees that this process has no other threads.
    if let Err(error) = unsafe { start(&settings, log_output) } {
        log::warn!("traces are not exported: cannot start the exporter: {error}");
    }
}

/// Does nothing. Elsewhere, commands only pass the context on to VMs on other hosts.
///
/// # Safety
///
/// The function has no requirements.
#[cfg(not(target_os = "linux"))]
unsafe fn start_export(_: &Command, _: Role) {}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;
    use crate::Arguments;

    /// Returns the role of a command line.
    fn role(arguments: &[&str]) -> Role {
        let arguments = [&["kiln"], arguments].concat();
        Role::of(&Arguments::try_parse_from(arguments).unwrap().command)
    }

    #[test]
    fn only_commands_that_change_a_vm_have_a_span() {
        assert_eq!(role(&["pause", "web"]), Role::Span("kiln pause"));
        assert_eq!(
            role(&["exec", "web", "--", "true"]),
            Role::Span("kiln exec")
        );
        assert_eq!(role(&["inspect", "web"]), Role::Bystander);
        assert_eq!(role(&["events", "web"]), Role::Bystander);
        #[cfg(target_os = "linux")]
        assert_eq!(role(&["serve", "--socket", "api"]), Role::Server);
    }
}
