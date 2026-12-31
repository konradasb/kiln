//! The removal of the files of VMs from container images.
//!
//! After a fork, the children need the files of their parent, which can be removed before them.
//! Files are therefore removed only if no VM needs them. A VM whose record Kiln cannot use counts
//! as one that may need them.

use std::fmt::{self, Display, Formatter};
use std::thread;
use std::time::{Duration, Instant};

use kiln_error_codes::ErrorCode;

use super::BackgroundVm;
use crate::diagnostics::tell;
use crate::failure::Failure;
use crate::image_vm::VmFiles;
use crate::runtime_directory::{LostVm, RuntimeDirectory};

/// The time for the kernel to release the files of a process that has ended.
const RELEASE_TIME: Duration = Duration::from_secs(1);

/// The interval between checks of a lock.
const INTERVAL: Duration = Duration::from_millis(1);

/// A VM that prevents the removal of files. Its text is the start of a sentence.
#[derive(Debug)]
enum DataUser {
    /// The VM with this name needs the files.
    Vm(String),
    /// The spec of this VM is unknown.
    Lost(LostVm),
    /// A VM that is not in this runtime directory has locked the files, or its record names them.
    /// After a migration on shared storage, it is the same VM on another host.
    Elsewhere,
}

impl Display for DataUser {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Vm(name) => write!(formatter, "the VM `{name}` uses"),
            Self::Lost(LostVm { name, failure }) => {
                let reason = &failure.detail;
                write!(
                    formatter,
                    "the VM `{name}`, whose spec is unknown ({reason}), may use"
                )
            }
            Self::Elsewhere => {
                formatter.write_str("a VM on another host or in another runtime directory uses")
            }
        }
    }
}

impl DataUser {
    /// Finds a VM that needs these files, or may need them.
    fn of(files: &VmFiles) -> Result<Option<Self>, Failure> {
        let store = files.store();
        let runtime_directory = RuntimeDirectory::of_user().with_store(Some(store.clone()));
        let user = runtime_directory.vms()?.into_iter().find(|directory| {
            let vm = directory.read_vm();
            vm.is_ok_and(|vm| VmFiles::needed_by(&vm.spec, store).contains(files))
        });
        if let Some(user) = user {
            return Ok(Some(Self::Vm(user.name().to_owned())));
        }
        // Such a VM has no lock while it is stopped.
        let elsewhere = runtime_directory.specs_elsewhere()?;
        if elsewhere.iter().any(|spec| files.are_named_in(spec)) {
            return Ok(Some(Self::Elsewhere));
        }
        let mut lost = runtime_directory.restore_all()?.into_iter();
        if let Some(lost) = lost.find(|lost| lost.name != files.name()) {
            return Ok(Some(Self::Lost(lost)));
        }
        // A VM in the foreground has no record in the store, and neither has a VM that has migrated
        // to another host.
        Ok(remains_locked(files).then_some(Self::Elsewhere))
    }
}

/// Checks that no VM needs the files of an earlier VM, whose name a new VM is to have.
pub(crate) fn check_unneeded(files: &VmFiles) -> Result<(), Failure> {
    let Some(user) = DataUser::of(files)? else {
        return Ok(());
    };
    let name = files.name();
    Err(Failure {
        code: ErrorCode::NameTaken,
        detail: format!("{user} the data of an earlier VM `{name}`"),
        fix: Some("choose another `--name`".to_owned()),
    })
}

/// Removes the files of a removed VM. The last VM that needs them removes them.
pub(super) fn remove_unless_needed(files: &VmFiles) -> Result<(), Failure> {
    let user = DataUser::of(files)?;
    if let Some(user @ DataUser::Lost(_)) = &user {
        let name = files.name();
        tell(format_args!(
            "warning: the data of the VM `{name}` remains, because {user} it; repeat \
             `kiln rm {name}` later"
        ));
    }
    if user.is_none() {
        files.remove()?;
    }
    Ok(())
}

/// Returns whether a running VM has locked the files. When a process ends, the lock of its runtime
/// directory can be free shortly before that of its overlay.
fn remains_locked(files: &VmFiles) -> bool {
    let started = Instant::now();
    while files.is_locked() {
        if started.elapsed() >= RELEASE_TIME {
            return true;
        }
        thread::sleep(INTERVAL);
    }
    false
}

impl BackgroundVm {
    /// Removes the files of a VM that does not exist, and returns whether there were any. They
    /// remain if the record of the VM is damaged, or if a command was killed.
    pub(crate) fn remove_data_left_behind(name: &str) -> Result<bool, Failure> {
        let Some(files) = VmFiles::left_behind(name) else {
            return Ok(false);
        };
        let directory = RuntimeDirectory::of_user().vm(name);
        if !directory.has_vm() && !directory.has_damaged_record() {
            directory.restore()?;
            directory.check_that_it_is_not_elsewhere()?;
        }
        if directory.has_vm() {
            return Ok(false);
        }
        // Another command may be creating a VM with these files.
        let Some(_reserved) = directory.reserve()? else {
            return Ok(false);
        };
        if let Some(user) = DataUser::of(&files)? {
            let is_lost = matches!(user, DataUser::Lost(_));
            // `kiln rm` cannot remove either of two VMs with damaged records first.
            let fix = "repair the record of that VM, or delete the file if you do not need the VM";
            return Err(Failure {
                code: ErrorCode::DiskInUse,
                detail: format!("{user} the data of the removed VM `{name}`"),
                fix: is_lost.then(|| fix.to_owned()),
            });
        }
        directory.remove_record()?;
        files.remove().map(|()| true)
    }
}
