//! `kiln run`: runs a VM in the foreground, with its console on the terminal.
//!
//! The module `image_vm` implements the command for container images. Any other VM is in the
//! process of the command, so the terminal is connected directly to the guest.
//! Other commands can access the VM through its runtime directory and its API.

use std::io::Write;

use clap::Args;
use kiln_api::{Server, StopReason};
use kiln_error_codes::ErrorCode;
use kiln_event::Event;
use kiln_spec::{OnStop, SerialOutput, VmSpec};
use kiln_units::ByteSize;
use kiln_vmm::{ConsoleFiles, ConsoleOutput, Provisions, Vm};
use rustix::event::{PollFd, PollFlags};

use crate::Error;
use crate::background::{BackgroundVm, CreatedVm};
use crate::command_trace::CommandTrace;
use crate::control_thread::{Turn, confine_control_thread, take_turns_until};
use crate::diagnostics::{limit_waits, tell};
use crate::exec::distinguished;
use crate::failure::{Failure, host_failure};
use crate::image_vm::{ImageArguments, Purpose, StreamArguments, run_attached};
use crate::inherited_files::duplicates;
use crate::one_vm::{OneVm, document};
use crate::open_file_limit::raise_open_file_limit;
use crate::runtime_directory::{Claim, RuntimeDirectory, VmDirectory};
use crate::signals::{EndSignals, wait};
use crate::terminal::{self, Terminal};
use crate::version;
use crate::vm_description::{VmDescription, complete};

/// The arguments of `kiln run`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln run alpine echo hello
  kiln run --net ports=8080:80 nginx
  kiln run --detach --name db --env POSTGRES_PASSWORD=secret postgres:17
  kiln run --kernel vmlinux --disk rootfs.ext4
  kiln run -f vm.toml --memory 2GiB --disk path=data.img,read_only=true
  kiln run --kernel vmlinux --disk path=rootfs.ext4,overlay=web.overlay,size=20GiB
  kiln run --detach --name web -f vm.toml && kiln logs --follow web

With a container IMAGE, the VM runs its program, and ends with it. The exit code is that of the
program, or 128 plus the signal number if a signal terminated it. Exit code 125 means that Kiln itself
failed, 126 that the program cannot be executed, and 127 that it does not exist. The first SIGTERM,
SIGINT, SIGHUP or SIGQUIT goes to the program, and the second one kills the VM. With a terminal, all
keys go to the program except Ctrl-], which kills the VM. All options must precede the image. A `--net`
without a value needs `--` before the image: `kiln run --net -- nginx`.

Kiln downloads the image from its registry if the store does not contain it. A path that begins with
`/` or `.` is an archive or an OCI layout.

Without an image, the VM ends when the guest shuts down, or when you press Ctrl-]. Kiln then removes
the VM, unless it is detached or its spec has `lifecycle.on_stop = \"stay\"`.

On SIGTERM, SIGINT or SIGHUP, Kiln presses the ACPI power button and waits until the guest has shut
down. A second signal, SIGQUIT, or the end of `lifecycle.shutdown_timeout_ms` (10 s by default)
kills the VM.")]
pub(crate) struct Run {
    /// Run the VM in the background and print its name.
    #[arg(short, long)]
    detach: bool,
    /// The input and output of a program from an image.
    #[command(flatten)]
    streams: StreamArguments,
    /// The VM.
    #[command(flatten)]
    description: VmDescription,
    /// The container image, if the VM is from one.
    #[command(flatten)]
    image: ImageArguments,
}

impl Run {
    /// Returns whether the VM runs in the background.
    pub(crate) fn is_detached(&self) -> bool {
        self.detach
    }

    /// Returns whether the VM runs in this process, and not in another one.
    pub(crate) fn runs_here(&self) -> bool {
        !self.detach && !self.image.has_image()
    }

    /// Runs the VM. Returns when the VM has stopped, or when it runs in the background.
    pub(crate) fn run(
        &self,
        output: &mut dyn Write,
        trace: &mut CommandTrace,
    ) -> Result<(), Error> {
        let spec = self.description.spec()?;
        if self.image.has_image() && !self.detach {
            let streams = self.streams.streams();
            let vm = self.image.plan(spec, Purpose::Foreground(streams));
            let result = vm
                .map_err(Error::from)
                .and_then(|vm| run_attached(vm, streams, trace));
            return result.map_err(distinguished);
        }
        if self.detach {
            let vm = create_background_vm(spec, &self.image, &self.streams)?;
            vm.start()?;
            return Ok(vm.print_name(output)?);
        }
        check_that_it_can_boot(&spec)?;
        Ok(run_here(spec, trace)?)
    }
}

/// Creates a background VM, from an image if the arguments select one.
pub(crate) fn create_background_vm(
    spec: VmSpec,
    image: &ImageArguments,
    streams: &StreamArguments,
) -> Result<CreatedVm, Failure> {
    if image.has_image() {
        let purpose = Purpose::Background(streams.background_input());
        image.plan(spec, purpose)?.create()
    } else {
        check_that_it_can_boot(&spec)?;
        BackgroundVm::create(spec)
    }
}

/// Checks that a VM without a container image has a kernel or firmware. The user may have forgotten
/// the image, or `--net` may have received it as its value.
fn check_that_it_can_boot(spec: &VmSpec) -> Result<(), Failure> {
    if spec.boot.kernel.is_some() || spec.boot.firmware.is_some() {
        return Ok(());
    }
    let tap = spec.networks.iter().find_map(|card| card.tap.as_ref());
    Err(Failure {
        code: ErrorCode::MissingField,
        detail: "the VM has no container image, no kernel and no firmware".to_owned(),
        fix: Some(match tap {
            Some(tap) => format!("write `--net -- {tap}` if `{tap}` is a container image"),
            None => {
                "add a container image, a kernel with `--kernel`, or firmware with `--firmware`"
                    .to_owned()
            }
        }),
    })
}

/// The notice for a user whose terminal is the console.
const CONSOLE_NOTICE: &str = "connected to the console of the VM; press Ctrl-] to kill the VM";

/// Runs a VM in this process until it stops. The trace of the command ends when the guest runs.
fn run_here(mut spec: VmSpec, trace: &mut CommandTrace) -> Result<(), Failure> {
    let directory = RuntimeDirectory::of_user().vm(spec.name.as_deref().unwrap_or_default());
    complete(&mut spec, Some(&directory))?;
    let on_stop = &mut spec.lifecycle.on_stop;
    on_stop.get_or_insert(OnStop::Exit);
    let claim = claim_if_usable(directory)?;
    raise_open_file_limit();
    limit_waits();
    // This must precede the start of other threads, so that they inherit the blocked signals.
    let signals =
        EndSignals::block().map_err(|error| host_failure("to receive signals", &error))?;
    let terminal = match spec.serial.output {
        SerialOutput::Terminal => Some(Terminal::open(Some(CONSOLE_NOTICE))?),
        SerialOutput::File | SerialOutput::Fifo | SerialOutput::None => None,
    };
    let keep = spec.serial.keep;
    let written = Event::new();
    let written = written.map_err(|error| host_failure("to observe the console", &error))?;
    let console = terminal
        .as_ref()
        .map(|terminal| console_files(terminal, keep, &written));
    let has_console = console.is_some();
    let console = console.transpose()?;
    let files = duplicates(&spec.descriptors())?;
    let provisions = Provisions {
        files: files.into_iter().collect(),
        ..console.into()
    };
    let mut vm = Vm::new(spec, provisions)?;
    vm.prepare_to_run()?;
    let mut server = claim.as_ref().map(|claim| serve(claim, &vm)).transpose()?;
    let own_paths = claim.as_ref().map(|claim| claim.directory().own_paths());
    confine_control_thread(&own_paths.unwrap_or_default(), &vm)?;
    let mut vm = OneVm::of(vm);
    vm.start()?;
    trace.end();
    let turn = take_turns(&mut vm, server.as_mut(), &signals, terminal.as_ref())?;
    let result = vm.conclude();
    let was_killed = tell_if_killed(&result);
    let has_ended_by_itself = turn == Turn::Done && !was_killed;
    // The VM no longer exists for other commands, whatever the reader of the console does.
    drop(vm);
    drop(server);
    drop(claim);
    if has_console && has_ended_by_itself {
        wait_for_last_output(&written, &signals)?;
    }
    result.map(drop)
}

/// Serves the VM until it ends, or a signal ends the command. The guest has the terminal only while
/// it runs, because a VM with `on_stop=stay` remains after its stop.
fn take_turns(
    vm: &mut OneVm,
    mut server: Option<&mut Server>,
    signals: &EndSignals,
    terminal: Option<&Terminal>,
) -> Result<Turn, Failure> {
    loop {
        let turn = take_turns_until(OneVm::is_over, signals, server.as_deref_mut(), vm)?;
        if let Some(terminal) = terminal {
            terminal.release();
        }
        if turn != Turn::Done || vm.is_finished() {
            return Ok(turn);
        }
        tell(format_args!(
            "the VM has stopped; press Ctrl-C or run `kiln rm` to remove it"
        ));
        let is_enough = |vm: &OneVm| vm.is_finished() || !vm.is_over();
        let turn = take_turns_until(is_enough, signals, server.as_deref_mut(), vm)?;
        if turn != Turn::Done || vm.is_finished() {
            return Ok(turn);
        }
        // Another command has started the VM again.
        if let Some(terminal) = terminal {
            terminal.use_again(CONSOLE_NOTICE);
        }
    }
}

/// Tells the user if the VM was killed, and returns whether it was.
fn tell_if_killed(end: &Result<Option<StopReason>, Failure>) -> bool {
    match end {
        Ok(Some(StopReason::Killed) | None) => {
            tell(format_args!("the VM was killed"));
            true
        }
        Ok(Some(StopReason::Deadline)) => {
            tell(format_args!(
                "the VM was killed, because its deadline has passed"
            ));
            true
        }
        Ok(Some(_)) | Err(_) => false,
    }
}

/// Claims the directory for the files of a VM, or returns `None` if the directory is not usable. It
/// is only for other commands, and the VM can run without it.
fn claim_if_usable(directory: VmDirectory) -> Result<Option<Claim>, Failure> {
    match directory.claim() {
        Ok(claim) => Ok(Some(claim)),
        Err(failure) if failure.code == ErrorCode::RuntimeDirectoryNotUsable => {
            log::warn!("other commands cannot access this VM: {}", failure.detail);
            Ok(None)
        }
        Err(failure) => Err(failure),
    }
}

/// Waits until the reader of the console has accepted all output. This can take any time, for
/// example with a pager as the reader, so a signal ends the wait.
fn wait_for_last_output(written: &Event, signals: &EndSignals) -> Result<(), Failure> {
    loop {
        let mut files = [
            PollFd::new(written, PollFlags::IN),
            PollFd::new(signals, PollFlags::IN),
        ];
        wait(&mut files, None)?;
        let [written, _] = files;
        if !written.revents().is_empty() || signals.next().is_some() {
            return Ok(());
        }
    }
}

/// Returns the console files of a guest. If standard output is a file, `keep` is the size of the
/// newest output to keep. `written` is signalled after the last write.
fn console_files(
    terminal: &Terminal,
    keep: Option<ByteSize>,
    written: &Event,
) -> Result<ConsoleFiles, Failure> {
    let output = ConsoleOutput::standard(terminal::output()?, keep);
    let written = written.try_clone();
    Ok(ConsoleFiles {
        input: Some(terminal::input()?),
        output: output.map_err(|error| host_failure("to use the terminal", &error))?,
        end_key: terminal.end_key(),
        written: Some(written.map_err(|error| host_failure("to observe the console", &error))?),
    })
}

/// Makes a VM visible to other commands, and serves its API.
fn serve(claim: &Claim, vm: &Vm) -> Result<Server, Failure> {
    let directory = claim.directory();
    let server = Server::bind(&directory.api_socket(), version::of_this_process())?;
    directory.write_vm(&document(vm))?;
    Ok(server)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_vm_needs_a_kernel_or_firmware() {
        let check = |boot| {
            let spec = serde_json::from_value(json!({ "boot": boot })).unwrap();
            check_that_it_can_boot(&spec)
        };
        check(json!({ "kernel": "vmlinux" })).unwrap();
        check(json!({ "firmware": "CLOUDHV.fd" })).unwrap();
        let failure = check(json!({})).unwrap_err();
        assert!(failure.fix.unwrap().contains("`--firmware`"));
    }
}
