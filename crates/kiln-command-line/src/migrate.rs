//! `kiln migrate`: moves a running VM to another process, usually on another host.

use std::io::Write;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::time::Duration;

use clap::Args;
use kiln_api::Vm;
use kiln_error_codes::ErrorCode;
use kiln_sdk::{Client, MigrationOptions};

use crate::Error;
use crate::background::BackgroundVm;
use crate::command_trace;
use crate::deferred_signals::DeferredSignals;
use crate::failure::Failure;
use crate::named_vm::NamedVm;
use crate::override_flags::OverrideFlags;
use crate::snapshot::ProgressLine;
use crate::{host_vm, remote_vm};

/// The arguments of `kiln migrate`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln migrate web https://10.0.0.3:7443
  kiln migrate web fra2/web
  kiln migrate web web2
  kiln migrate --max-pause 50 --net net0=tap7 web https://10.0.0.3:7443
  kiln migrate --vsock /run/web2.vsock web /run/web2.sock
  kiln migrate --copy-overlay disk0 web https://10.0.0.3:7443

The destination is a process without a VM, which `kiln serve --detach --name web2` starts. On this
host, its name is the destination. On a host of `kiln host ls`, the destination is HOST/NAME, and the
connection uses SSH. Otherwise, run `kiln expose` on the other host, and use its URL. For a process
of `kiln serve --socket` or `kiln jail` on this host, use the path of its socket. A path must contain
a slash, such as `./web2.sock`.

The guest runs while its memory is copied, except for a short pause at the end. It then continues at
the destination, and the command removes the VM here and prints its name at the destination. If the
migration fails, or if you press Ctrl-C, the guest continues here.

All disks must be on storage that both hosts share, except the contents of a `temporary_overlay`,
which are copied. `--copy-overlay` also copies the persistent overlay of a disk to a new file at the
destination, which then needs only the image and the layers of the disk. The file at the source
remains, and is outdated. The CPU of the destination must have all features that the guest uses: see
`kiln cpu`. By default, the VM uses the same paths and tap devices at the destination. Flags replace
these resources, but cannot change what the guest sees.")]
pub(crate) struct Migrate {
    /// Maximum pause of the guest for the memory and the copied overlays that remain at the end, in
    /// milliseconds. If the guest writes too fast for this pause, the migration fails [default:
    /// 300].
    #[arg(long, value_name = "MILLISECONDS")]
    max_pause: Option<NonZeroU32>,
    /// ID of a disk, such as `disk0`, whose persistent overlay is copied to the destination. The
    /// file must not exist there. Can be repeated.
    #[arg(long = "copy-overlay", value_name = "ID")]
    copy_overlays: Vec<String>,
    /// The host resources at the destination.
    #[command(flatten)]
    overrides: OverrideFlags,
    /// Name of the VM, or a unique prefix of it.
    #[arg(value_name = "VM")]
    vm: String,
    /// Name of the process at the destination, HOST/NAME, its URL, or the path of its API socket.
    #[arg(value_name = "DESTINATION")]
    destination: String,
}

impl Migrate {
    /// Migrates the VM, removes it here and prints its name.
    pub(crate) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        if let Some((host, name)) = host_vm::split(&self.vm) {
            return Err(source_on_host(host, name, &self.destination).into());
        }
        let vm = NamedVm::find(&self.vm)?;
        if let NamedVm::Remote(_) = vm {
            return Err(remote_vm::not_possible(&self.vm).into());
        }
        let destination = self.destination()?;
        let options = MigrationOptions {
            overrides: self.overrides.overrides()?,
            max_pause: self
                .max_pause
                .map(|pause| Duration::from_millis(pause.get().into())),
            copy_overlays: self.copy_overlays.clone(),
        };
        let signals = DeferredSignals::block()?;
        let source = vm.client().cancelled_by(signals.file()?);
        let progress = ProgressLine::show(&source);
        let migrated = source.migrate(&destination, &options)?;
        drop(progress);
        // A stopped background VM can be started again, which must not happen to this one.
        vm.remove()?;
        // The destination can have reserved another name. The migration has succeeded even if the
        // destination does not answer any more.
        let arrived = destination.vms().ok().and_then(only_one);
        let arrived = arrived.unwrap_or(migrated);
        writeln!(output, "{}", arrived.name)?;
        Ok(())
    }

    /// Returns the client of the process at the destination.
    fn destination(&self) -> Result<Client, Failure> {
        let destination = &self.destination;
        if remote_vm::is_url(destination) {
            return remote_vm::client_at(destination);
        }
        if let Some((host, name)) = host_vm::split_known(destination)? {
            let client = host_vm::host(host)?.client(name);
            return Ok(command_trace::continued_by(client));
        }
        // The name of a VM cannot contain a slash.
        if destination.contains('/') {
            let client = Client::new(PathBuf::from(destination));
            return Ok(command_trace::continued_by(client));
        }
        let process = BackgroundVm::named(destination)?;
        if process.is_waiting() {
            Ok(process.client().patient().clone())
        } else {
            Err(Failure {
                code: ErrorCode::VmExists,
                detail: format!("`{destination}` is a VM, not a process that waits for one"),
                fix: Some(
                    "start a process without a VM with `kiln serve --detach --name NAME`"
                        .to_owned(),
                ),
            })
        }
    }
}

/// Returns the failure for a VM on another host. The memory of the guest would pass through this
/// computer, whose connection to the hosts is often much slower than that between them.
fn source_on_host(host: &str, name: &str, destination: &str) -> Failure {
    Failure {
        code: ErrorCode::NotPossibleRemotely,
        detail: format!("the command must run on the host of `{host}/{name}`"),
        fix: Some(format!(
            "run `kiln --host {host} migrate {name} {destination}`. The host `{host}` then connects \
             to the destination itself, so it needs its own access"
        )),
    }
}

/// Returns the VM of a process. A gateway at the destination may have several VMs.
fn only_one(vms: Vec<Vm>) -> Option<Vm> {
    let [vm] = <[Vm; 1]>::try_from(vms).ok()?;
    Some(vm)
}
