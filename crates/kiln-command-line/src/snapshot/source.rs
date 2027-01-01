//! The source of a snapshot: a directory or a stream.
//!
//! The process of the new VM reads the stream. This process needs the name of the VM first, which
//! is also in the stream, and a pipe can be read only once. It therefore reads the start of the
//! stream, and then forwards the whole stream through a new pipe. A stream in a file needs no pipe,
//! because the other process can read the start again.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write, pipe};
use std::iter;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};

use kiln_spec::{VmSpec, descriptor_in};
use kiln_thread::thread;
use kiln_vmm::{MachineState, PassedFiles, SavedVm};

use super::stream_file::{about_stream, enlarge_pipe, open_stream};
use crate::absolute_paths::absolute;
use crate::failure::{Failure, host_failure};
use crate::inherited_files::duplicates;

/// The source of a snapshot.
#[derive(Debug)]
pub(crate) enum SnapshotSource {
    /// A directory.
    Directory(SourceDirectory),
    /// A stream.
    Stream(StreamRelay),
}

/// The directory of a snapshot.
#[derive(Debug)]
pub(crate) struct SourceDirectory {
    /// The absolute path.
    pub(crate) path: PathBuf,
    /// The inherited files in place of files in this directory and in those of the parents, by the
    /// absolute paths of the replaced files.
    pub(crate) files: BTreeMap<PathBuf, PathBuf>,
}

/// The VM in a snapshot.
#[derive(Debug)]
pub(crate) struct Contents {
    /// Its spec.
    pub(crate) spec: VmSpec,
    /// The IDs of the disks in a snapshot directory. A new persistent overlay cannot refer to the
    /// disks in a stream, so they are not listed.
    pub(crate) disks: Vec<String>,
}

/// A stream whose start has already been read.
#[derive(Debug)]
pub(crate) struct StreamRelay {
    /// The stream.
    input: File,
    /// The path of the stream, or `-` for standard input.
    path: PathBuf,
    /// The bytes that have been read.
    beginning: Vec<u8>,
}

/// The path of a snapshot for the VM process.
#[derive(Debug)]
pub(crate) struct SourcePath {
    /// The path, or `/dev/fd/N` for a stream.
    pub(crate) path: PathBuf,
    /// The stream, which must stay open until the VM exists.
    _stream: Option<OwnedFd>,
}

impl SourcePath {
    /// Returns the path that refers to a stream.
    fn of_open_file(stream: OwnedFd) -> Self {
        Self {
            path: format!("/dev/fd/{}", stream.as_raw_fd()).into(),
            _stream: Some(stream),
        }
    }
}

impl SnapshotSource {
    /// Opens a directory, a stream in a file or a named pipe, or standard input.
    pub(crate) fn open(path: &Path) -> Result<Self, Failure> {
        if path.is_dir() {
            return Self::open_directory(path, BTreeMap::new());
        }
        Ok(Self::Stream(StreamRelay {
            input: open_stream(path)?,
            path: path.to_owned(),
            beginning: Vec::new(),
        }))
    }

    /// Opens a directory in which inherited files replace the files at these absolute paths. The
    /// directory need not exist if they replace all of its files.
    pub(crate) fn open_directory(
        path: &Path,
        files: BTreeMap<PathBuf, PathBuf>,
    ) -> Result<Self, Failure> {
        let path = absolute(path)?;
        Ok(Self::Directory(SourceDirectory { path, files }))
    }

    /// Checks that the processor of this host can continue the VM.
    pub(crate) fn check_processor(self) -> Result<(), Failure> {
        let checked = match self {
            Self::Directory(directory) => directory.open()?.state().check_processor(),
            Self::Stream(mut relay) => relay.state()?.check_processor(),
        };
        Ok(checked?)
    }

    /// Reads the description of the VM in the snapshot.
    pub(crate) fn contents(&mut self) -> Result<Contents, Failure> {
        Ok(match self {
            Self::Directory(directory) => {
                let saved = directory.open()?;
                let disks = saved.description().disks.iter();
                Contents {
                    spec: saved.spec().clone(),
                    disks: disks.map(|disk| disk.id.clone()).collect(),
                }
            }
            Self::Stream(relay) => Contents {
                spec: relay.state()?.spec,
                disks: Vec::new(),
            },
        })
    }

    /// Returns the snapshot directory, or `None` for a stream.
    pub(crate) fn directory(&self) -> Option<&SourceDirectory> {
        match self {
            Self::Directory(directory) => Some(directory),
            Self::Stream(_) => None,
        }
    }

    /// Makes the snapshot available to another process.
    pub(crate) fn into_path(self) -> Result<SourcePath, Failure> {
        match self {
            Self::Directory(directory) => Ok(SourcePath {
                path: directory.path,
                _stream: None,
            }),
            Self::Stream(relay) => relay
                .start()
                .map_err(|error| host_failure("to create a pipe", &error)),
        }
    }
}

impl SourceDirectory {
    /// Reads the snapshot, except for the memory.
    fn open(&self) -> Result<SavedVm, Failure> {
        let passed: PassedFiles = duplicates(&self.descriptors())?.into_iter().collect();
        let passed = passed.replacing(self.files.clone());
        Ok(SavedVm::open_passed(&self.path, &passed)?)
    }

    /// Returns the numbers of the inherited files.
    pub(crate) fn descriptors(&self) -> BTreeSet<u32> {
        let paths = iter::once(&self.path).chain(self.files.values());
        paths.filter_map(descriptor_in).collect()
    }
}

impl Read for StreamRelay {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.input.read(buffer)?;
        self.beginning.extend(buffer.iter().take(count));
        Ok(count)
    }
}

impl StreamRelay {
    /// Reads the state at the start of the stream.
    fn state(&mut self) -> Result<MachineState, Failure> {
        let state = SavedVm::state_in_stream(&mut *self);
        state.map_err(|error| about_stream(error, &self.path))
    }

    /// Makes the stream available from its start. A file can be read again, so only other streams
    /// are forwarded.
    fn start(mut self) -> io::Result<SourcePath> {
        let read = i64::try_from(self.beginning.len()).unwrap_or(i64::MAX);
        if self
            .input
            .seek(SeekFrom::Current(read.saturating_neg()))
            .is_ok()
        {
            return Ok(SourcePath::of_open_file(self.input.into()));
        }
        let (reader, writer) = pipe()?;
        enlarge_pipe(&writer);
        thread("snapshot-relay").spawn(move || {
            // The kernel copies between the files, without a buffer in this process.
            let mut writer = File::from(OwnedFd::from(writer));
            let sent = writer.write_all(&self.beginning);
            // After a failure here, the reader either has all the data that it needs, or detects
            // the incomplete stream.
            let _ = sent.and_then(|()| io::copy(&mut self.input, &mut writer));
        })?;
        Ok(SourcePath::of_open_file(reader.into()))
    }
}
