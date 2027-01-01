//! Requests to fork a VM.

mod created_files;

use std::os::fd::{AsFd, OwnedFd};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use kiln_api::{CreateForks, ForkedChild, Forks, PassedFile};

use super::Client;
use super::requests::{check_file_count, path_of, read, to_json};
use crate::endpoint::Endpoint;
use crate::fork_files::{OverlayNames, without_unaccepted_vhost};
use crate::{Child, ChildState, ChildVm, Error, ForkOptions, ForkedVms};
use created_files::CreatedFiles;

/// The time limit for ending the children of a fork without a response, and again for asking the
/// parent what it uses.
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);

impl Client {
    /// Forks a VM. Each child is a VM in a process of its own and continues from the same instant
    /// as the parent, with its memory and disks. The parent is paused for some milliseconds. Its
    /// spec needs `lifecycle.forkable`, and an overlay for each disk that the guest writes to.
    ///
    /// ```no_run
    /// use kiln_sdk::{Child, Client, ForkOptions};
    ///
    /// let child = |name: &str| Child {
    ///     vsock_socket: Some(format!("/run/{name}.vsock").into()),
    ///     ..Child::new(name, format!("/run/{name}.sock"))
    /// };
    /// let client = Client::new("/run/web.sock");
    /// let children = vec![child("web-1"), child("web-2")];
    /// for child in client.fork("web", children, &ForkOptions::default())?.children {
    ///     let child = child?;
    ///     println!("{:?}", child.client.vm(&child.name)?.state);
    /// }
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// The fork creates the sockets and overlays of the children and opens their tap devices. If
    /// the backend of the parent's network is `automatic` or `user`, create another one for each
    /// child with [`create_networks`](crate::create_networks).
    ///
    /// A request has room for [`MAX_PASSED_FILES`](crate::MAX_PASSED_FILES) files, enough for 60
    /// children with two sockets and an overlay each. A tap device needs one more for each queue
    /// pair, or two with `vhost`. For more children, [pause](Self::pause) the VM and fork it
    /// several times.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, is on another host or cannot be forked, or if the resources
    /// of a child cannot be created. There are no children then, and what was created for them is
    /// removed. If the host refuses only some of the children, the others exist, and
    /// [`ForkedVms::children`] has the reasons.
    pub fn fork(
        &self,
        name: &str,
        children: Vec<Child>,
        options: &ForkOptions,
    ) -> Result<ForkedVms, Error> {
        if self.socket().is_none() {
            return Err(Error::FilesNotSent);
        }
        let spec = without_unaccepted_vhost(self, self.vm(name)?.spec)?;
        // The parent and each child get two files for each overlay.
        let overlays = spec.disks.iter().filter(|disk| disk.has_overlay()).count();
        let vms = children.len().saturating_add(1);
        check_file_count(overlays.saturating_mul(2).saturating_mul(vms))?;
        let mut names = OverlayNames::default();
        let mut of_parent = CreatedFiles::default();
        let mut request = CreateForks {
            children: Vec::new(),
            disks: of_parent.overlays(&spec, &options.overlays, &mut names)?,
            start: options.children == ChildState::Running,
        };
        let mut prepared = Vec::new();
        for child in children {
            let mut files = CreatedFiles::default();
            let (name, socket) = (child.name.clone(), child.socket.clone());
            let sent = files.child(&spec, child, &mut names)?;
            request.children.push(sent);
            prepared.push(PreparedChild {
                name,
                socket,
                files,
            });
        }
        let forks = self.fork_with_files(name, request);
        let forks = forks.and_then(|forks| check_count(forks, prepared.len()));
        match forks {
            Ok(forks) => {
                of_parent.keep_used(Some(&forks.vm.spec));
                let children = prepared.into_iter().zip(forks.children);
                let children = children.map(|(child, forked)| self.finish(child, forked));
                Ok(ForkedVms {
                    vm: forks.vm,
                    children: children.collect(),
                })
            }
            Err(error) => {
                self.clean_up(name, &error, &prepared, of_parent);
                Err(error)
            }
        }
    }

    /// Ends the children of a fork that failed, if there are any, and removes the overlays that
    /// the parent does not use.
    fn clean_up(
        &self,
        name: &str,
        error: &Error,
        children: &[PreparedChild],
        of_parent: CreatedFiles,
    ) {
        if !matches!(error, Error::Problem(_) | Error::InvalidRequest(_)) {
            // The children may exist although there is no response. This client has closed their
            // sockets, so no other process listens on them.
            let started = Instant::now();
            for child in children {
                let Some(socket) = child.files.api_socket() else {
                    continue;
                };
                let left = CLEANUP_TIMEOUT.saturating_sub(started.elapsed());
                let client = Self::at(Endpoint::Created(socket.clone())).with_timeout(left);
                // Without a child, the connection fails.
                let _ = client.delete(&child.name);
            }
        }
        // The parent may use its new overlays although the fork failed.
        let parent = Self {
            timeout: Some(CLEANUP_TIMEOUT),
            // The cleanup is necessary after a cancellation too.
            cancellation: None,
            ..self.clone()
        };
        match parent.vm(name) {
            Ok(vm) => of_parent.keep_used(Some(&vm.spec)),
            // The parent is still busy, possibly with the fork.
            Err(Error::TimedOut) => of_parent.keep(),
            Err(_) => of_parent.keep_used(None),
        }
    }

    /// Returns a child after the fork, or the reason why it does not exist. Its files are removed
    /// then.
    fn finish(&self, child: PreparedChild, forked: ForkedChild) -> Result<ChildVm, Error> {
        match (forked.process, forked.problem) {
            (Some(process), _) => {
                child.files.keep();
                Ok(ChildVm {
                    name: child.name,
                    client: Self {
                        endpoint: Endpoint::Socket(child.socket),
                        ..self.clone()
                    },
                    process,
                })
            }
            (None, Some(problem)) => Err(Error::Problem(Box::new(problem))),
            (None, None) => Err(Error::InvalidResponse(
                "a child has neither a process nor a problem".to_owned(),
            )),
        }
    }

    /// Forks a VM with files that the caller has opened. [`fork`](Self::fork) creates these files
    /// itself. The functions in [`fork_files`](crate::fork_files) create single ones.
    ///
    /// A child is ready when its API responds. If it cannot continue, the connection ends instead,
    /// and its standard error has the reason.
    ///
    /// ```no_run
    /// use std::collections::BTreeMap;
    /// use std::path::Path;
    ///
    /// use kiln_sdk::{Client, CreateForks, NewChild, fork_files};
    ///
    /// let child = NewChild {
    ///     name: "web-1".to_owned(),
    ///     listener: fork_files::listen(Path::new("/run/web-1.sock"))?,
    ///     stdin: None,
    ///     stdout: None,
    ///     keep: None,
    ///     stderr: None,
    ///     networks: BTreeMap::from([("net0".to_owned(), fork_files::open_tap("tap1", 1)?)]),
    ///     vsock: None,
    ///     disks: BTreeMap::new(),
    ///     metadata: None,
    /// };
    /// let request = CreateForks {
    ///     children: vec![child],
    ///     disks: BTreeMap::new(),
    ///     start: true,
    /// };
    /// Client::new("/run/web.sock").fork_with_files("web", request)?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, is on another host or cannot be forked, or if a child lacks
    /// a resource. There are no children then. If the host refuses only some of them, the others
    /// exist.
    pub fn fork_with_files(
        &self,
        name: &str,
        request: CreateForks<OwnedFd>,
    ) -> Result<Forks, Error> {
        let mut files = Vec::new();
        let request = request.try_map_files(|file, _| {
            files.push(file);
            Ok::<_, Error>(PassedFile {
                fd: files.len().saturating_sub(1),
            })
        })?;
        let files: Vec<_> = files.iter().map(AsFd::as_fd).collect();
        let path = format!("{}/forks", path_of(name));
        let response = self.send_with_files("POST", &path, &to_json(&request)?, &files)?;
        read(&response.body)
    }
}

/// A child whose files exist, before the fork.
struct PreparedChild {
    /// The name of the child.
    name: String,
    /// The path of its API socket.
    socket: PathBuf,
    /// The files that were created for it.
    files: CreatedFiles,
}

/// Checks that a response describes every child.
fn check_count(forks: Forks, count: usize) -> Result<Forks, Error> {
    if forks.children.len() == count {
        Ok(forks)
    } else {
        Err(Error::InvalidResponse(format!(
            "expected {count} children, found {}",
            forks.children.len()
        )))
    }
}

#[cfg(test)]
mod tests;
