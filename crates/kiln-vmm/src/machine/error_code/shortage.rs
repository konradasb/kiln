//! Detection of a lack of host resources as the cause of an error.
//!
//! Almost every operation needs a file descriptor or kernel memory. Without this distinction, the
//! creation of an event at the limit of open files would look like an error in Kiln, and that of a
//! connection like a missing server.

use std::error::Error;
use std::io;
use std::iter;

/// Returns whether the cause of an error is a lack of file descriptors or memory on the host. A
/// full file system is not included, because the other error codes name the affected file.
pub(crate) fn is_host_exhausted(error: &(dyn Error + 'static)) -> bool {
    lacks_files(error) || causes(error).any(|number| number == libc::ENOMEM)
}

/// Returns whether the cause of an error is a lack of file descriptors on the host.
pub(super) fn lacks_files(error: &(dyn Error + 'static)) -> bool {
    causes(error).any(|number| matches!(number, libc::EMFILE | libc::ENFILE))
}

/// Returns the error numbers of the kernel among the causes of an error.
fn causes<'error>(error: &'error (dyn Error + 'static)) -> impl Iterator<Item = i32> + 'error {
    let causes = iter::successors(Some(error), |&cause| cause.source());
    causes.filter_map(|cause| cause.downcast_ref::<io::Error>()?.raw_os_error())
}

#[cfg(test)]
mod tests {
    use kiln_block::{DiskError, ServerError};
    use kiln_error_codes::ErrorCode;
    use kiln_hypervisor::HypervisorError;
    use kiln_image::ImageError;
    use kiln_interrupts::InterruptError;
    use kiln_vhost_user::BackEndError;
    use kiln_virtio::TransportError;

    use super::*;
    use crate::{MachineError, RestoreError, VcpuThreadError};

    /// Returns one error of each kind of operation with this cause.
    fn errors(cause: i32) -> Vec<MachineError> {
        let source = || io::Error::from_raw_os_error(cause);
        let event = || InterruptError::Event { source: source() };
        let refused = || HypervisorError::Refused {
            action: "route an interrupt",
            source: source(),
        };
        let disk = |source| MachineError::Disk {
            id: "disk0".to_owned(),
            path: "/image".into(),
            source,
        };
        vec![
            TransportError::Event(source()).into(),
            TransportError::Interrupt(event()).into(),
            TransportError::Interrupt(refused().into()).into(),
            event().into(),
            HypervisorError::Open {
                interface: "/dev/kvm",
                source: source(),
            }
            .into(),
            VcpuThreadError::Restore {
                vcpu_index: 1,
                source: refused(),
            }
            .into(),
            disk(ImageError::Open(source()).into()),
            disk(
                ServerError::Connect {
                    path: "/socket".into(),
                    source: source(),
                }
                .into(),
            ),
            MachineError::BackEnd {
                id: "fs0".to_owned(),
                socket: "/socket".into(),
                source: BackEndError::Connect(source()),
            },
            MachineError::Share {
                tag: "data".to_owned(),
                path: "/data".into(),
                source: source(),
            },
        ]
    }

    #[test]
    fn a_shortage_is_not_reported_as_another_error() {
        for cause in [libc::EMFILE, libc::ENFILE, libc::ENOMEM] {
            for error in errors(cause) {
                assert_eq!(error.code(), ErrorCode::HostExhausted, "{error}");
                // The advice to start a server would be wrong.
                assert_eq!(error.fix(), None, "{error}");
                let text = error.to_string();
                let reason = io::Error::from_raw_os_error(cause).to_string();
                assert!(text.contains(&reason), "{text}");
            }
            let restore = RestoreError::Open {
                path: "/snapshot/state.json".into(),
                source: io::Error::from_raw_os_error(cause),
            };
            assert_eq!(restore.code(), ErrorCode::HostExhausted, "{restore}");
        }
    }

    #[test]
    fn other_causes_keep_the_code_of_the_operation() {
        let missing = errors(libc::ENOENT);
        let codes: Vec<_> = missing.iter().skip(4).map(MachineError::code).collect();
        let expected = [
            ErrorCode::NoKvm,
            ErrorCode::StateNotRestorable,
            ErrorCode::DiskNotOpened,
            ErrorCode::DiskNotServed,
            ErrorCode::BackEndNotUsable,
            ErrorCode::ShareNotServed,
        ];
        assert_eq!(codes, expected);
        let io_uring = |cause| MachineError::Disk {
            id: "disk0".to_owned(),
            path: "/image".into(),
            source: DiskError::IoUring(io::Error::from_raw_os_error(cause)),
        };
        assert_eq!(io_uring(libc::ENOMEM).code(), ErrorCode::NoIoUring);
        assert_eq!(io_uring(libc::EMFILE).code(), ErrorCode::HostExhausted);
    }
}
