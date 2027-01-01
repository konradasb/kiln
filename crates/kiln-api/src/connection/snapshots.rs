//! The responses to requests for a snapshot or a migration.
//!
//! The VM process creates a snapshot while it serves other clients. A connection therefore waits
//! for the snapshot without blocking, and its client can cancel the snapshot meanwhile.

use kiln_error_codes::ErrorCode;
use kiln_unix_socket::{has_finished, has_hung_up};

use super::{Connection, Liveness};
use crate::http::{Persistence, Response};
use crate::routes::{AwaitedSnapshot, SnapshotResponse};
use crate::{Problem, VmService, request_span};

impl Connection {
    /// Sends the response to a snapshot request if the snapshot is complete, and cancels the
    /// snapshot if the client wants this.
    pub(crate) fn answer_about_snapshot(&mut self, service: &mut dyn VmService) -> Liveness {
        let Some(awaited) = self.awaited_snapshot.take() else {
            return Liveness::Open;
        };
        let vm = &awaited.vm;
        if let Some(result) = service.take_snapshot(vm) {
            if awaited.response == SnapshotResponse::Stream {
                // The status was sent before the snapshot. The client detects a failure by the
                // missing end of the stream.
                if let Err(problem) = result {
                    request_span::end_interrupted(awaited.span, &problem);
                }
                // The end of the connection is the end of the stream.
                self.persistence = Persistence::Close;
                return Liveness::Over;
            }
            let response = match result {
                Ok(_) if awaited.response == SnapshotResponse::Vm => {
                    let vms = service.vms();
                    let migrated = vms.iter().find(|migrated| migrated.name == *vm);
                    migrated.map_or_else(
                        || Response::problem(&Problem::no_vm(vm)),
                        |migrated| Response::json(200, migrated),
                    )
                }
                Ok(snapshot) => Response::json(201, &snapshot),
                Err(problem) => Response::problem(&problem),
            };
            self.begin_output(response.to_bytes(self.persistence));
            request_span::end(awaited.span, &response);
            return Liveness::Open;
        }
        // The outcome of a handover must be taken even if nobody reads it. It would otherwise
        // prevent the next snapshot.
        let is_cancelled = awaited.is_cancelled_by(&self.stream);
        let is_too_late = is_cancelled && service.is_released(vm);
        self.awaited_snapshot = Some(AwaitedSnapshot {
            is_cancelled_too_late: is_too_late,
            ..awaited
        });
        if !is_cancelled || is_too_late {
            return Liveness::Open;
        }
        self.cancel_snapshot(service);
        // Requests that the client sent before the cancellation are not executed.
        self.persistence = Persistence::Close;
        if self.has_left() {
            return Liveness::Over;
        }
        let detail = "the client cancelled the migration, and the guest continues here";
        let response = Response::problem(&Problem::new(ErrorCode::MigrationInterrupted, detail));
        self.begin_output(response.to_bytes(self.persistence));
        Liveness::Open
    }

    /// Cancels the snapshot that the client waits for, if any. The connection must end afterwards.
    pub(crate) fn cancel_snapshot(&mut self, service: &mut dyn VmService) {
        if let Some(mut awaited) = self.awaited_snapshot.take() {
            service.cancel_snapshot(&awaited.vm);
            awaited.span.fail();
        }
    }

    /// Cancels the snapshot that the client waits for if the client has cancelled it. The next
    /// [`Self::advance`] then ends the connection.
    pub(crate) fn cancel_abandoned_snapshot(&mut self, service: &mut dyn VmService) {
        let awaited = self.awaited_snapshot.as_ref();
        if awaited.is_some_and(|awaited| awaited.is_cancelled_by(&self.stream)) {
            self.answer_about_snapshot(service);
        }
    }

    /// Returns whether the client waits for a snapshot.
    pub(crate) fn awaits_snapshot(&self) -> bool {
        self.awaited_snapshot.is_some()
    }

    /// Returns whether the client has closed the connection. A client that has only shut down its
    /// sending side still waits for the response.
    fn has_left(&self) -> bool {
        has_hung_up(&self.stream)
    }

    /// Returns whether the client waits for a snapshot, but has shut down its sending side. The
    /// connection must then be checked repeatedly for its end, because `poll` of macOS already
    /// reports the shutdown as `POLLHUP`.
    pub(crate) fn is_half_closed(&self) -> bool {
        self.awaits_snapshot() && has_finished(&self.stream) && !self.has_left()
    }

    /// Returns whether the connection waits for the outcome of a migration although the client has
    /// cancelled it. `poll` may report the end of the client again and again.
    pub(crate) fn is_cancelled_too_late(&self) -> bool {
        let awaited = self.awaited_snapshot.as_ref();
        awaited.is_some_and(|awaited| awaited.is_cancelled_too_late)
    }

    /// Returns whether the client waits for a VM that a migration has released.
    pub(crate) fn awaits_released_vm(&self, service: &dyn VmService) -> bool {
        let awaited = self.awaited_snapshot.as_ref();
        awaited.is_some_and(|awaited| service.is_released(&awaited.vm))
    }
}
