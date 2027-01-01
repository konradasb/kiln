//! Crash dumps of VMs.

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use kiln_api::{CreateDump, Dump, PassedFile, StreamedDump};
use kiln_core_file::{ReceivedSize, kernel_release};
use kiln_file_sync::{sync_all, sync_directory_if_possible};

use super::Client;
use super::output_stream::OutputStream;
use super::requests::{path_of, read, to_json};
use crate::Error;
use crate::exchange::CLOSE;

/// The size of a read from a connection.
const PIECE: usize = 256 << 10;

impl Client {
    /// Writes a crash dump of a VM to a new file: an ELF core file with the memory of the guest and
    /// the registers of its vCPUs. Debuggers such as `crash` and `drgn` can read it. The guest
    /// continues to run while its memory is copied, except for a short pause.
    ///
    /// The file is always on the host of this client. A VM on another host is paused until all data
    /// has arrived.
    ///
    /// Only the current user can read the file, because it contains all secrets in the memory of
    /// the guest. After an error, no file remains.
    ///
    /// ```no_run
    /// use std::path::Path;
    ///
    /// use kiln_sdk::Client;
    ///
    /// let client = Client::new("/run/user/1000/kiln/vms/web/api.sock");
    /// let dump = client.create_dump("web", Path::new("/var/crash/web.core"))?;
    /// println!("Linux {}", dump.kernel.unwrap_or_default());
    /// # Ok::<(), kiln_sdk::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, if it is neither running nor paused, or if the file exists
    /// or cannot be written.
    pub fn create_dump(&self, name: &str, path: &Path) -> Result<Dump, Error> {
        let mut options = OpenOptions::new();
        let file = options.write(true).create_new(true).mode(0o600).open(path);
        let file = file.map_err(|source| Error::SnapshotFile {
            path: path.to_owned(),
            source,
        })?;
        let dump = if self.socket().is_some() {
            let request = CreateDump {
                file: Some(PassedFile { fd: 0 }),
                stream: None,
            };
            self.request_dump(name, &request, &file)
        } else {
            self.stream_dump(name, &file)
        };
        // The VM makes the content durable, except that of a dump from another host.
        let dump = dump.and_then(|dump| {
            let synced = sync_all(&file).and_then(|()| sync_directory_if_possible(path));
            let synced = synced.map_err(|source| Error::SnapshotFile {
                path: path.to_owned(),
                source,
            });
            synced.map(|()| dump)
        });
        dump.inspect_err(|_| {
            // The file was created above, and the first error is the more important one.
            let _ = fs::remove_file(path);
        })
    }

    /// Writes a crash dump of a VM to a pipe, a stream socket or a regular file. The VM is paused
    /// until `output` has accepted all of it, and then resumes if it was running. The dump contains
    /// no large ranges of zeros.
    ///
    /// Kiln sets `output` to non-blocking mode while it writes, which affects every process that
    /// shares the open file. For a VM on another host, the client writes the data itself and does
    /// not change the mode.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, if it is neither running nor paused, or if `output` does not
    /// accept the data.
    pub fn stream_dump(&self, name: &str, output: impl AsFd) -> Result<Dump, Error> {
        let stream = |fd| CreateDump {
            file: None,
            stream: Some(StreamedDump { fd }),
        };
        if self.socket().is_some() {
            return self.request_dump(name, &stream(Some(0)), output);
        }
        let output = OutputStream::new(output, self.limits())?;
        let path = format!("{}/dumps", path_of(name));
        let input = self.open_stream("POST", &path, CLOSE, &to_json(&stream(None))?)?;
        receive(input, output)
    }

    /// Requests a dump, and passes the file for it.
    fn request_dump(
        &self,
        name: &str,
        request: &CreateDump,
        file: impl AsFd,
    ) -> Result<Dump, Error> {
        let path = format!("{}/dumps", path_of(name));
        let response = self.send_with_files("POST", &path, &to_json(request)?, &[file.as_fd()])?;
        read(&response.body)
    }
}

/// Copies a dump, and checks that it is complete.
fn receive(mut input: impl Read, mut output: impl Write) -> Result<Dump, Error> {
    let mut size = ReceivedSize::default();
    let mut buffer = vec![0; PIECE];
    loop {
        let count = match input.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(Error::of_connection(error)),
        };
        let bytes = buffer.get(..count).unwrap_or_default();
        size.add(bytes);
        output.write_all(bytes).map_err(Error::of_output)?;
    }
    if !size.is_complete() {
        return Err(Error::IncompleteDump);
    }
    Ok(Dump {
        kernel: size.kernel_note().and_then(kernel_release),
    })
}
