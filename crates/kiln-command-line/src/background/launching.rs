//! The creation of background VMs, from a spec or from a snapshot, each with its own process.

use std::collections::BTreeMap;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::{env, io};

use kiln_api::{CreateVm, VmOrigin};
use kiln_error_codes::ErrorCode;
use kiln_image_store::ImageStore;
use kiln_sdk::{Client, Error as ClientError, LaunchError};
use kiln_spec::{LayerServerSpec, PassedPath, SavedClock, SavedMemory, SpecOverrides, VmSpec};

use super::own_resources::{complete_overrides, complete_spec};
use super::{BackgroundVm, CreatedVm, Lifetime};
use crate::deferred_signals::DeferredSignals;
use crate::diagnostics::{self, message_of_line};
use crate::failure::{Failure, host_failure};
use crate::image_vm::RestoredFiles;
use crate::inherited_files::check_inherited;
use crate::log_file;
use crate::parent_process::Dependence;
use crate::runtime_directory::{Lock, RuntimeDirectory, VmDirectory};
use crate::snapshot::{Contents, SnapshotSource};
use crate::terminal_text::escape_line;

impl BackgroundVm {
    /// Creates the VM for a spec with a name, without starting it.
    pub(crate) fn create(spec: VmSpec) -> Result<CreatedVm, Failure> {
        Self::create_with(spec, Lifetime::OfVm, || Ok(|| {}))
    }

    /// Creates the VM like [`BackgroundVm::create`], for a process with this lifetime. `prepare` is
    /// called after the name of the VM has been reserved, and before the process starts. It returns
    /// a function that reverts it. If the creation fails, this function is called while the name is
    /// still reserved, because another VM can have the name directly afterwards.
    ///
    /// After a signal such as Ctrl-C, neither its process nor its directory remains.
    pub(crate) fn create_with<Revert: FnOnce()>(
        spec: VmSpec,
        lifetime: Lifetime,
        prepare: impl FnOnce() -> Result<Revert, Failure>,
    ) -> Result<CreatedVm, Failure> {
        let name = spec.name.as_deref().unwrap_or_default();
        let directory = RuntimeDirectory::of_user().vm(name);
        Self::create_in(directory, spec, lifetime, prepare)
    }

    /// Implements [`BackgroundVm::create_with`] for this directory.
    fn create_in<Revert: FnOnce()>(
        directory: VmDirectory,
        mut spec: VmSpec,
        lifetime: Lifetime,
        prepare: impl FnOnce() -> Result<Revert, Failure>,
    ) -> Result<CreatedVm, Failure> {
        complete_spec(&mut spec, &directory)?;
        check_inherited(&spec.descriptors())?;
        let signals = DeferredSignals::block()?;
        let claim = directory.claim()?;
        let revert = prepare()?;
        let vm = Self {
            lifetime,
            ..Self::new(claim.directory().clone())
        };
        vm.launch(claim.lock(), &CreateVm::new(spec), &signals)
            .inspect_err(|_| {
                claim.directory().remove_new_record();
                revert();
            })?;
        Ok(CreatedVm {
            vm: Self::new(claim.keep()),
            signals,
        })
    }

    /// Creates a paused VM from a snapshot. All paths are absolute. After a signal such as Ctrl-C,
    /// neither its process nor its directory remains.
    pub(crate) fn restore(
        mut snapshot: SnapshotSource,
        parents: Vec<PathBuf>,
        mut overrides: SpecOverrides,
        memory: SavedMemory,
        disk_server: Option<LayerServerSpec>,
        clock: SavedClock,
    ) -> Result<CreatedVm, Failure> {
        // The VM process repeats this step. Here it determines the name, and reports errors before
        // a process exists.
        let Contents { spec: old, disks } = snapshot.contents()?;
        let mut new = old.clone();
        overrides.apply_to(&mut new)?;
        new.validate()?;
        let name = new.name.as_deref().unwrap_or_default();
        let directory = RuntimeDirectory::of_user().vm(name);
        let place = snapshot.directory().map(|directory| &*directory.path);
        let files = RestoredFiles::plan(&old, &disks, place, name, &mut overrides)?;
        complete_overrides(&old, &mut overrides, &directory)?;
        let mut descriptors = overrides.descriptors();
        let paths = parents.iter().chain(&memory.socket);
        descriptors.extend(paths.filter_map(PassedPath::descriptor_of));
        let mut replaced = BTreeMap::new();
        if let Some(directory) = snapshot.directory() {
            descriptors.extend(directory.descriptors());
            replaced.clone_from(&directory.files);
        }
        check_inherited(&descriptors)?;
        let signals = DeferredSignals::block()?;
        let claim = directory.claim()?;
        let source = snapshot.into_path()?;
        let mut request = CreateVm::from_snapshot(&source.path, overrides)
            .with_parents(parents)
            .with_snapshot_files(replaced)
            .with_memory(memory)
            .with_clock(clock);
        if let Some(server) = disk_server {
            request = request.with_disk_server(server);
        }
        if let Some(files) = &files {
            files.write()?;
        }
        let vm = Self::new(claim.directory().clone());
        vm.launch(claim.lock(), &request, &signals)
            .inspect_err(|_| {
                claim.directory().remove_new_record();
                if let Some(files) = &files {
                    files.remove_after_failure();
                }
            })?;
        Ok(CreatedVm {
            vm: Self::new(claim.keep()),
            signals,
        })
    }

    /// Starts a process, and creates the VM in it. A signal ends the process again, unless the
    /// command also ends the VM.
    pub(super) fn launch(
        &self,
        lock: &Lock,
        request: &CreateVm,
        signals: &DeferredSignals,
    ) -> Result<(), Failure> {
        let (client, dependence) = match self.lifetime {
            Lifetime::OfVm => {
                let client = self.client.cancelled_by(signals.file()?);
                (client, Dependence::UntilCreation)
            }
            Lifetime::OfParent => (self.client.clone(), Dependence::Permanent),
        };
        let mut started = self.launch_process(lock, Some(dependence))?;
        let client = match request.origin {
            VmOrigin::Spec(_) => &client.quick(),
            VmOrigin::Snapshot(_) => client.patient(),
        };
        let created = client.create(request).map_err(Failure::from);
        let recorded = created.and_then(|vm| match self.lifetime {
            Lifetime::OfVm if !signals.are_absent() => Err(ClientError::Cancelled.into()),
            // The process has recorded the VM before its response. Otherwise, a kill of this
            // command could leave a VM that no command finds.
            Lifetime::OfVm => {
                self.directory.complete_record();
                Ok(())
            }
            // The VM ends with the command, and does not exist after a restart of the host.
            Lifetime::OfParent => self.directory.write_vm(&vm),
        });
        if recorded.is_err() {
            // Without a VM, the process would wait for a request forever.
            let _ = started.kill();
            let _ = started.wait();
        }
        recorded
    }

    /// Starts a process that serves the API of one VM and holds the lock. Without a dependence, it
    /// waits for its VM after the end of this process too.
    pub(super) fn launch_process(
        &self,
        lock: &Lock,
        dependence: Option<Dependence>,
    ) -> Result<Child, Failure> {
        let output = VmDirectory::open_log(&self.directory.console_log())?;
        let messages = VmDirectory::open_log(&self.directory.kiln_log())?;
        let needed = || Ok((env::current_exe()?, lock.to_stdio()?));
        let (program, lock) =
            needed().map_err(|error: io::Error| host_failure("to start a process", &error))?;
        let store = self.directory.store()?;
        let mut command = Command::new(program);
        command
            .env("KILN_LOG", log::max_level().as_str())
            .env("KILN_LOG_FORMAT", diagnostics::format().as_str())
            // The process must not keep a file system of the user busy.
            .current_dir("/")
            // The process records its VM itself. The path can be relative.
            .envs(store.as_ref().map(ImageStore::environment))
            // Ctrl-C applies to this process, not to the VM.
            .process_group(0)
            // The lock is held while any process has the file open. The process does not read its
            // standard input, which therefore carries the lock.
            .stdin(lock)
            .stdout(output)
            .stderr(messages);
        if let Some(dependence) = dependence {
            dependence.select_for(&mut command);
        }
        let launched = Client::launch(&mut command, &self.directory.api_socket());
        launched
            .map(|(_, process)| process)
            .map_err(|error| Failure {
                code: ErrorCode::ProcessNotStarted,
                detail: match error {
                    LaunchError::Ended { .. } => last_words(&self.directory.kiln_log()),
                    other => other.to_string(),
                },
                fix: None,
            })
    }
}

/// Returns the end of a process's log as an error text.
pub(super) fn last_words(log: &Path) -> String {
    let words = log_file::last_words(log);
    let messages = words.trim().lines().map(message_of_line);
    let words: Vec<_> = messages.map(|message| escape_line(&message)).collect();
    let words = words.join("\n");
    if words.is_empty() {
        "the VM process ended immediately".to_owned()
    } else {
        format!("the VM process ended immediately: {words}")
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::fs;

    use kiln_test_files::TestDirectory;

    use super::*;

    #[test]
    fn the_last_words_cannot_control_the_terminal() {
        let files = TestDirectory::new("last-words-of-vm");
        let log = files.join("kiln.log");
        let message = r#"{"level":"warn","message":"a\u001b[2J\n  fix: b"}"#;
        fs::write(&log, format!("{message}\nwarn: \u{1b}c\n")).unwrap();
        let expected = "the VM process ended immediately: a\\u001b[2J\\n  fix: b\nwarn: \\u001bc";
        assert_eq!(last_words(&log), expected);
    }

    #[test]
    fn a_failed_creation_is_reverted_before_another_vm_can_have_the_name() {
        let parent = TestDirectory::new("failed-creation");
        let directory = RuntimeDirectory::at(parent.to_path_buf()).vm("web");
        let mut spec = VmSpec::default();
        spec.boot.kernel = Some("/no-kernel".into());
        let while_reverted = Cell::new(None);
        let revert = || while_reverted.set(Some(directory.clone().claim().map(drop)));
        // The process of the VM is this test program, which refuses the arguments.
        let created =
            BackgroundVm::create_in(directory.clone(), spec, Lifetime::OfVm, || Ok(revert));
        assert_eq!(created.unwrap_err().code, ErrorCode::ProcessNotStarted);
        let failure = while_reverted.take().unwrap().unwrap_err();
        assert_eq!(failure.code, ErrorCode::NameTaken);
        directory.claim().unwrap();
    }
}
