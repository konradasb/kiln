//! Snapshots of VMs.
//!
//! The process of a VM cannot open files, so the client opens the files of a snapshot and sends
//! them with the request. TCP carries no open files, so a VM on another host sends the snapshot as
//! a stream in the response.

mod streamed_response;

use std::fs::File;
use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::path::Path;

use kiln_api::{
    CreateSnapshot, Incremental, PassedFile, RecordWorkingSet, Snapshot, StreamedSnapshot,
    WorkingSet,
};
use kiln_snapshot::{
    CHANGED_PAGES_FILE, MEMORY_FILE, STATE_FILE, SavedDisk, SnapshotDirectory, WORKING_SET_FILE,
    add_file, read_description,
};

use super::Client;
use super::output_stream::OutputStream;
use super::requests::{check_file_count, path_of, read, to_json};
use crate::exchange::CLOSE;
use crate::{Error, SnapshotOptions};
use streamed_response::StreamedResponse;

impl Client {
    /// Saves a VM to a new directory. The guest continues to run while its memory and disks are
    /// copied, except for a short pause, which determines the point in time of the snapshot. This
    /// method returns once the snapshot is on disk.
    /// [`CreateVm::from_snapshot`](kiln_api::CreateVm::from_snapshot) restores it in another
    /// process.
    ///
    /// The directory is always on the host of this client. A VM on another host is paused until all
    /// data has arrived.
    ///
    /// The client creates the files and passes them to Kiln, so the VM process may belong to
    /// another user or be confined to a jail. After an error, no files remain. A snapshot contains
    /// all secrets of the guest, so only the current user can read the files.
    ///
    /// ```no_run
    /// use std::path::Path;
    ///
    /// use kiln_api::CreateVm;
    /// use kiln_sdk::{Client, SnapshotOptions};
    /// use kiln_spec::SpecOverrides;
    ///
    /// let client = Client::new("/run/user/1000/kiln/vms/web/api.sock");
    /// let options = SnapshotOptions::default();
    /// let first = client.create_snapshot("web", Path::new("/snapshots/1"), &options)?;
    ///
    /// // The second snapshot contains only the changes since the first, and depends on it.
    /// let options = SnapshotOptions {
    ///     parent: Some(first.id),
    ///     ..options
    /// };
    /// client.create_snapshot("web", Path::new("/snapshots/2"), &options)?;
    /// client.delete("web")?;
    ///
    /// let other = Client::new("/run/user/1000/kiln/vms/web2/api.sock");
    /// let saved = CreateVm::from_snapshot("/snapshots/2", SpecOverrides::default());
    /// other.create(&saved.with_parents(vec!["/snapshots/1".into()]).started())?;
    /// # Ok::<(), kiln_sdk::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, if it is neither running nor paused, if it lacks a disk in
    /// `options`, or if the directory exists or cannot be created. An incremental snapshot also
    /// fails if the VM has not tracked the changes since its parent.
    pub fn create_snapshot(
        &self,
        name: &str,
        directory: &Path,
        options: &SnapshotOptions,
    ) -> Result<Snapshot, Error> {
        if self.socket().is_none() {
            return self.open_snapshot(name, options)?.store(directory);
        }
        let disks = self.disks_to_save(name, options)?;
        let mut names = vec![STATE_FILE.to_owned(), MEMORY_FILE.to_owned()];
        names.extend(options.parent.iter().map(|_| CHANGED_PAGES_FILE.to_owned()));
        let first_disk = names.len();
        names.extend(disks.iter().map(|id| SavedDisk::file_name(id)));
        check_file_count(names.len())?;
        let directory = SnapshotDirectory::create(directory, &names)?;
        let files: Vec<_> = directory.files().map(AsFd::as_fd).collect();
        let request = CreateSnapshot {
            state: Some(PassedFile { fd: 0 }),
            memory: Some(PassedFile { fd: 1 }),
            incremental: options.parent.as_ref().map(|parent| Incremental {
                parent: parent.clone(),
                changed_pages: PassedFile { fd: 2 },
            }),
            disks: (first_disk..)
                .zip(disks)
                .map(|(fd, id)| (id, PassedFile { fd }))
                .collect(),
            stream: None,
        };
        let snapshot = self.request_snapshot(name, &request, &files)?;
        directory.keep();
        Ok(snapshot)
    }

    /// Writes a snapshot of a VM to a pipe, a stream socket or a regular file. The VM is paused
    /// until `output` has accepted all of it, and then resumes if it was running.
    ///
    /// The reader can store the stream with [`receive_snapshot`](kiln_snapshot::receive_snapshot),
    /// or restore it by a path such as `/dev/fd/5` in
    /// [`CreateVm::from_snapshot`](kiln_api::CreateVm::from_snapshot). If this fails, the stream is
    /// incomplete, and both refuse it. A success does not mean that the reader has stored the
    /// snapshot.
    ///
    /// Kiln sets `output` to non-blocking mode while it writes, which affects every process that
    /// shares the open file. For a VM on another host, the client writes the data itself and does
    /// not change the mode.
    ///
    /// ```no_run
    /// use std::fs::File;
    ///
    /// use kiln_sdk::{Client, SnapshotOptions};
    ///
    /// let client = Client::new("/run/user/1000/kiln/vms/web/api.sock");
    /// let output = File::create("/snapshots/web.stream")?;
    /// client.stream_snapshot("web", &output, &SnapshotOptions::default())?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, if it is neither running nor paused, or if `output` does not
    /// accept the data. An incremental snapshot also fails if the VM has not tracked the changes
    /// since its parent.
    pub fn stream_snapshot(
        &self,
        name: &str,
        output: impl AsFd,
        options: &SnapshotOptions,
    ) -> Result<Snapshot, Error> {
        if self.socket().is_none() {
            let output = OutputStream::new(output, self.limits())?;
            return self.open_snapshot(name, options)?.copy_to(output);
        }
        let request = self.streamed_snapshot(name, options, Some(0))?;
        self.request_snapshot(name, &request, &[output.as_fd()])
    }

    /// Requests a snapshot as the response.
    fn open_snapshot(
        &self,
        name: &str,
        options: &SnapshotOptions,
    ) -> Result<StreamedResponse, Error> {
        let request = to_json(&self.streamed_snapshot(name, options, None)?)?;
        let path = format!("{}/snapshots", path_of(name));
        let response = self.open_stream("POST", &path, CLOSE, &request)?;
        Ok(StreamedResponse::new(response))
    }

    /// Returns the request for a snapshot as a stream. The stream goes to the open file at the
    /// position `fd`, or into the response.
    fn streamed_snapshot(
        &self,
        name: &str,
        options: &SnapshotOptions,
        fd: Option<usize>,
    ) -> Result<CreateSnapshot, Error> {
        Ok(CreateSnapshot {
            stream: Some(StreamedSnapshot {
                fd,
                parent: options.parent.clone(),
                disks: self.disks_to_save(name, options)?.into_iter().collect(),
            }),
            ..CreateSnapshot::default()
        })
    }

    /// Returns the IDs of the disks to include in a snapshot.
    fn disks_to_save(&self, name: &str, options: &SnapshotOptions) -> Result<Vec<String>, Error> {
        let disks = self.vm(name)?.spec.disks;
        if let Some(id) = options.disks.unknown_in(&disks) {
            return Err(Error::InvalidRequest(format!(
                "the VM has no disk `{id}` with an overlay"
            )));
        }
        let disks = disks.into_iter();
        let disks = disks.filter(|disk| options.disks.include(disk));
        let ids: Vec<_> = disks.filter_map(|disk| disk.id).collect();
        // Each ID becomes a part of a file name.
        let is_usable = |id: &String| SavedDisk::is_file_name(&SavedDisk::file_name(id));
        if let Some(id) = ids.iter().find(|id| !is_usable(id)) {
            return Err(Error::InvalidResponse(format!(
                "the disk ID {id:?} is not usable in a file name"
            )));
        }
        Ok(ids)
    }

    /// Requests a snapshot, and passes the files for it.
    fn request_snapshot(
        &self,
        name: &str,
        request: &CreateSnapshot,
        files: &[BorrowedFd<'_>],
    ) -> Result<Snapshot, Error> {
        let path = format!("{}/snapshots", path_of(name));
        let response = self.send_with_files("POST", &path, &to_json(request)?, files)?;
        read(&response.body)
    }

    /// Records the working set of a restored VM, which is the memory that the guest has used since
    /// the restore, and adds it to the snapshot in `directory`. Later restores of this snapshot
    /// load the working set in advance and are ready sooner. The VM continues to run.
    ///
    /// Call this method once per snapshot, with a restored VM that has just completed its typical
    /// first task.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, if it was not restored from this snapshot, or if the
    /// snapshot already had a working set at the time of the restore. Fails also if the directory
    /// is not writable.
    pub fn record_working_set(&self, name: &str, directory: &Path) -> Result<WorkingSet, Error> {
        let path = directory.join(STATE_FILE);
        let unreadable = |source| Error::SnapshotFile {
            path: path.clone(),
            source,
        };
        let state = File::open(&path).map_err(unreadable)?;
        let description = read_description(state)
            .map_err(|error| unreadable(io::Error::new(io::ErrorKind::InvalidData, error)))?;
        let request = RecordWorkingSet {
            snapshot: description.id.to_string(),
            file: PassedFile { fd: 0 },
        };
        let body = to_json(&request)?;
        let path = format!("{}/working-set", path_of(name));
        add_file(directory, WORKING_SET_FILE, |file| {
            let response = self.send_with_files("POST", &path, &body, &[file.as_fd()])?;
            read(&response.body)
        })
    }
}
