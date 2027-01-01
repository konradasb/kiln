//! Forks of background VMs.
//!
//! The confined process of a VM cannot open files, so this module creates the resources of a child:
//! its directory, its networks and its overlays. It also computes the contents of the `vm.json`
//! files from the recorded spec of the parent. The responses of the processes are not trusted for
//! this. A compromised process could otherwise name arbitrary files, which Kiln would open at the
//! next start of the VM.

mod child_networks;
mod interrupted;
mod new_child;
mod new_overlays;
mod settling;

use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::path::PathBuf;

use kiln_api::{CreateForks, ForkedChild, Forks, Vm, VmState};
use kiln_error_codes::ErrorCode;
use kiln_sdk::fork_files::{OverlayNames, without_unaccepted_vhost};
use kiln_sdk::{Error as ClientError, MAX_PASSED_FILES};
use kiln_spec::{NetworkBackend, NetworkSpec, VmSpec};

use super::change::Change;
use super::kill_points::{KillPoint, reach};
use super::launching::last_words;
use super::{BackgroundVm, PATIENCE};
use crate::failure::Failure;
use crate::open_file_limit::raise_open_file_limit;
use crate::runtime_directory::{Claim, Overlays, RuntimeDirectory, UnfinishedFork};
use crate::vm_client::{is_gone, leaves_files_unused};
use child_networks::check_networks;
use new_child::NewVm;
use new_overlays::NewOverlays;
use settling::{VmNow, check_overlays};

pub(crate) use child_networks::ChildNetworks;

/// The options of a fork.
#[derive(Debug)]
pub(crate) struct ForkOptions {
    /// The names of the children.
    pub(crate) names: ChildNames,
    /// Whether the children run or stay paused.
    pub(crate) start: bool,
    /// The directory for temporary overlays of the children, if requested.
    pub(crate) temporary_overlays: Option<PathBuf>,
    /// The tap devices or the published ports of the children, by the ID of the network card.
    pub(crate) networks: BTreeMap<String, ChildNetworks>,
}

/// The names of the children of a VM.
#[derive(Debug)]
pub(crate) enum ChildNames {
    /// These names.
    Given(Vec<String>),
    /// The name of the parent with a number, for this number of children.
    Numbered(NonZeroU32),
}

impl BackgroundVm {
    /// Forks the VM. Returns the name of each child, or the reason for its failure.
    ///
    /// A signal such as Ctrl-C ends this process only once the current children are recorded, and
    /// prevents further ones. Otherwise, children would run that no command can find, and the VM
    /// would start again without the data that it has written since the fork.
    pub(crate) fn fork(
        &self,
        options: &ForkOptions,
    ) -> Result<Vec<Result<String, Failure>>, Failure> {
        let change = self.begin_change()?;
        let mut recorded = self.recorded()?;
        let size = children_at_once(&recorded.spec)?;
        raise_open_file_limit();
        let claims = self.claim_children(&options.names, &change)?;
        check_networks(&options.networks, &recorded.spec, claims.len())?;
        // All children continue from the same moment, even if several requests are necessary.
        let has_to_pause = claims.len() > size && self.vm()?.state == VmState::Running;
        if has_to_pause {
            self.client.pause()?;
        }
        let forked = self.fork_in_turns(claims, size, options, &mut recorded, &change);
        let resumed = if has_to_pause {
            self.client.resume()
        } else {
            Ok(())
        };
        outcomes_of(self.directory.name(), forked, resumed)
    }

    /// Forks the VM in as many requests as necessary.
    fn fork_in_turns(
        &self,
        claims: Vec<Claim>,
        size: usize,
        options: &ForkOptions,
        recorded: &mut Vm,
        change: &Change,
    ) -> Result<Vec<Result<String, Failure>>, Failure> {
        let mut names = OverlayNames::default();
        let mut claims = claims.into_iter().enumerate().peekable();
        let mut outcomes = Vec::new();
        while claims.peek().is_some() && change.signals.are_absent() {
            let turn: Vec<_> = claims.by_ref().take(size).collect();
            match self.fork_once(turn, options, recorded, &mut names) {
                Ok(children) => outcomes.extend(children),
                // The user must learn of the children from earlier requests.
                Err(failure) if !outcomes.is_empty() => {
                    outcomes.push(Err(failure));
                    break;
                }
                Err(failure) => return Err(failure),
            }
        }
        Ok(outcomes)
    }

    /// Creates the resources of the children, forks the VM, and records the result.
    fn fork_once(
        &self,
        claims: Vec<(usize, Claim)>,
        options: &ForkOptions,
        recorded: &mut Vm,
        names: &mut OverlayNames,
    ) -> Result<Vec<Result<String, Failure>>, Failure> {
        // Without a record of its new overlays, the VM could not start again.
        self.directory.check_writable(recorded)?;
        check_overlays(&recorded.spec, &self.earlier_overlays()?)?;
        // The recorded specs of the children keep `vhost`, for their next start.
        let parent = without_unaccepted_vhost(&self.client.quick(), recorded.spec.clone())?;
        let mut own = NewOverlays::default();
        let mut request = CreateForks {
            children: Vec::new(),
            disks: own.create(&recorded.spec, None, names)?,
            start: options.start,
        };
        let mut children = Vec::new();
        for (index, claim) in claims {
            let (child, sent) = NewVm::prepare(claim, index, &parent, options, names)?;
            children.push(child);
            request.children.push(sent);
        }
        // From here on, a kill of this command loses neither a child nor an overlay: the next
        // command finds these files.
        let new_overlays = self.announce(&recorded.spec, &own, &children)?;
        // A restored guest may have to load all its memory first.
        let forked = self
            .client
            .patient()
            .fork_with_files(self.directory.name(), request);
        let own_overlays = own.files();
        own.keep();
        reach(KillPoint::Forked);
        if let Err(failure) = self.record_overlays(recorded, &new_overlays, &own_overlays, &forked)
        {
            // The overlays of the children are removed, so their processes must end first.
            abandon_all(children, &recorded.spec);
            return Err(failure);
        }
        reach(KillPoint::ForkRecorded);
        match forked {
            Ok(forks) => {
                let mut forked = forks.children.into_iter();
                let children = children.into_iter();
                Ok(children
                    .map(|child| finish(child, forked.next(), &recorded.spec))
                    .collect())
            }
            Err(error) => {
                abandon_all(children, &recorded.spec);
                Err(self.client.failure(error))
            }
        }
    }

    /// Writes what the next command needs to complete this fork if this command is killed. Returns
    /// all new overlays that the VM may use afterwards, with those of earlier forks.
    fn announce(
        &self,
        parent: &VmSpec,
        own: &NewOverlays,
        children: &[NewVm],
    ) -> Result<Overlays, Failure> {
        let earlier = self.earlier_overlays()?;
        let mut overlays = earlier.clone();
        // The current overlay, and possibly those of earlier forks, become layers of the children.
        let mut of_parent = earlier.clone();
        for disk in &parent.disks {
            if let (Some(id), Some(overlay)) = (&disk.id, &disk.overlay) {
                let paths = of_parent.entry(id.clone()).or_default();
                paths.push(overlay.clone());
            }
        }
        for (id, new) in own.files() {
            overlays.entry(id).or_default().extend(new);
        }
        if !overlays.is_empty() {
            self.directory
                .write_unfinished_fork(&UnfinishedFork::Parent {
                    new_overlays: overlays.clone(),
                })?;
        }
        reach(KillPoint::ForkAnnounced);
        for child in children {
            child
                .announce(parent, of_parent.clone())
                // The caller removes the new overlays, and a child could then have such a path.
                .inspect_err(|_| self.withdraw(&overlays, &earlier))?;
        }
        reach(KillPoint::ChildrenAnnounced);
        Ok(overlays)
    }

    /// Forgets the new overlays of a fork that has failed before its request.
    fn withdraw(&self, overlays: &Overlays, earlier: &Overlays) {
        if let Err(failure) = self.replace_new_overlays(overlays, earlier.clone()) {
            log::warn!("{}", failure.detail);
        }
    }

    /// Records the overlays that the VM uses after a request for a fork. The VM may have new ones
    /// even after a failed fork. Only its process knows: the record still has the old ones.
    fn record_overlays(
        &self,
        recorded: &mut Vm,
        new_overlays: &Overlays,
        own: &Overlays,
        forked: &Result<Forks, ClientError>,
    ) -> Result<(), Failure> {
        if new_overlays.is_empty() {
            return Ok(());
        }
        let now = match forked {
            Ok(forks) => VmNow::Uses(Box::new(forks.vm.spec.clone())),
            Err(_) => match self.client.vm(PATIENCE) {
                Ok(vm) => VmNow::Uses(Box::new(vm.spec)),
                Err(error) if is_gone(&error) => VmNow::Ended,
                // The process could still complete the fork. The next command settles this.
                Err(_) => return Ok(()),
            },
        };
        // After an answer, the process no longer has the request.
        let is_answered = forked.as_ref().map_or_else(leaves_files_unused, |_| true);
        let of_answered = is_answered.then_some(own);
        self.settle_overlays(recorded, new_overlays, &now, of_answered)
    }

    /// Creates the directories of the children. A signal cancels this, for example after a wrong
    /// number of children.
    fn claim_children(&self, names: &ChildNames, change: &Change) -> Result<Vec<Claim>, Failure> {
        // The new overlays of the children are next to those of the parent.
        let store = self.directory.store()?;
        let directories = RuntimeDirectory::of_user().with_store(store);
        match names {
            ChildNames::Given(names) => {
                let mut claims = Vec::new();
                for name in names {
                    kiln_spec::check_name(name)?;
                    claims.push(directories.vm(name).claim()?);
                }
                Ok(claims)
            }
            ChildNames::Numbered(count) => {
                let mut claims = Vec::new();
                let mut numbers = 1_u32..;
                while claims.len() < usize::try_from(count.get()).unwrap_or(usize::MAX) {
                    if !change.signals.are_absent() {
                        return Err(ClientError::Cancelled.into());
                    }
                    let number = numbers.next().unwrap_or(u32::MAX);
                    let name = format!("{}-{number}", self.directory.name());
                    kiln_spec::check_name(&name)?;
                    match directories.vm(&name).claim() {
                        Ok(claim) => claims.push(claim),
                        Err(failure) if failure.code == ErrorCode::NameTaken => {}
                        Err(failure) => return Err(failure),
                    }
                }
                Ok(claims)
            }
        }
    }
}

/// Returns the outcomes of a fork, with that of the resumption of the VM `name` afterwards. If the
/// VM remains paused, the user learns of this too, whether or not there are children.
fn outcomes_of(
    name: &str,
    forked: Result<Vec<Result<String, Failure>>, Failure>,
    resumed: Result<(), Failure>,
) -> Result<Vec<Result<String, Failure>>, Failure> {
    let Err(failure) = resumed else {
        return forked;
    };
    let not_resumed = Failure {
        detail: format!("cannot resume `{name}` after the fork: {}", failure.detail),
        fix: failure
            .fix
            .or_else(|| Some(format!("resume it with `kiln resume {name}`"))),
        ..failure
    };
    let mut outcomes = forked.unwrap_or_else(|failure| vec![Err(failure)]);
    outcomes.push(Err(not_resumed));
    Ok(outcomes)
}

/// Removes the children of a failed fork, and logs which of them remain.
fn abandon_all(children: Vec<NewVm>, parent: &VmSpec) {
    for child in children {
        if let Err(failure) = child.abandon(None, parent) {
            let fix = failure.fix.unwrap_or_default();
            log::error!("{}; {fix}", failure.detail);
        }
    }
}

/// Records a child once it responds, and returns its name. `forked` is the result from the process
/// of the VM, which can lack a child. All resources of a child that fails are removed, unless its
/// process does not end.
fn finish(child: NewVm, forked: Option<ForkedChild>, parent: &VmSpec) -> Result<String, Failure> {
    let vm = child.vm();
    let (process, problem) = forked.map_or((None, None), |child| (child.process, child.problem));
    let Some(process) = process else {
        child.abandon(None, parent)?;
        let problem = problem.map(|problem| ClientError::Problem(Box::new(problem)));
        let unknown = || not_started(vm.directory.name(), "no process was created");
        return Err(problem.map_or_else(unknown, Into::into));
    };
    let answer = vm.client.vm(PATIENCE);
    let recorded = match answer {
        Ok(answer) => child.write_down(Some(&answer), process.clone(), parent),
        Err(ClientError::Interrupted(_) | ClientError::NotConnected { .. }) => {
            let reason = last_words(&vm.directory.kiln_log());
            Err(not_started(vm.directory.name(), &reason))
        }
        Err(error) => Err(error.into()),
    };
    match recorded {
        Ok(()) => {
            reach(KillPoint::ChildRecorded);
            Ok(child.keep())
        }
        Err(failure) => {
            child.abandon(Some(process), parent)?;
            Err(failure)
        }
    }
}

/// Returns the failure of a child that did not start.
fn not_started(name: &str, reason: &str) -> Failure {
    Failure {
        code: ErrorCode::ProcessNotStarted,
        detail: format!("cannot create the child `{name}`: {reason}"),
        fix: None,
    }
}

/// Returns the maximum number of children for one request, with all their files.
///
/// # Errors
///
/// Fails if the files of a single child exceed the limit of a request.
fn children_at_once(spec: &VmSpec) -> Result<usize, Failure> {
    // Each overlay requires two descriptors.
    let overlays = 2 * spec.disks.iter().filter(|disk| disk.has_overlay()).count();
    let networks = spec.networks.iter().map(descriptors_of).sum::<usize>();
    // The API socket and the three standard files.
    let of_child = 4 + networks + usize::from(spec.vsock.is_some()) + overlays;
    match MAX_PASSED_FILES.saturating_sub(overlays) / of_child {
        0 => Err(Failure {
            code: ErrorCode::InvalidValue,
            detail: format!(
                "cannot fork the VM: a request for one child requires {} open files, and can contain \
                 {MAX_PASSED_FILES}",
                of_child + overlays
            ),
            fix: Some("create the VM with fewer `queues` for its network cards".to_owned()),
        }),
        count => Ok(count),
    }
}

/// Returns the number of descriptors for the network of a child's network card.
fn descriptors_of(card: &NetworkSpec) -> usize {
    let queues = usize::try_from(card.queues).unwrap_or(usize::MAX);
    match card.backend {
        // Each queue pair has a file of the tap device, and possibly one of vhost-net.
        NetworkBackend::Tap if card.vhost => queues.saturating_mul(2),
        NetworkBackend::Tap => queues,
        // The netlink socket that owns the packet filter rules.
        NetworkBackend::Automatic => queues.saturating_add(1),
        NetworkBackend::User => 1,
    }
}

#[cfg(test)]
mod tests;
