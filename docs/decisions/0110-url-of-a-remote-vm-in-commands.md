# 0110: URL of a remote VM in commands

**Context.** The Rust SDK connects to VMs behind `kiln expose`
([0109](0109-remote-clients-in-the-rust-sdk.md)). The commands found a VM only by its name in the
runtime directory of the host.

**Choice.**

- **A command takes the URL of a remote VM in place of its name**, as in
  `kiln stop https://10.0.0.2:7443`. A name contains no slash, so the two cannot be confused. The
  URL is sufficient, because each VM has its own process and its own `kiln expose`.
  [0226](0226-access-tokens-for-remote-clients.md) adds the name of the VM for gateways.
- **One command can name local and remote VMs together**, for example `kiln metrics`.
- **The credentials are files with fixed names in one directory**: `client.pem`, `client.key` and
  `authority.pem`, in `KILN_CREDENTIALS` or `~/.config/kiln/credentials`.
- **Commands that need files or sockets of the host fail** with `KILN-E1004`: `exec`, `cp`, `logs`,
  `fork` and `snapshot record`. Without that check, they would report that there is no VM with this
  name. [0118](0118-vsock-over-the-api.md) removes `exec` and `cp` from this list.
- **An unreachable host has a code of its own**, `KILN-E1003`.

**Rejected.**

- *Options for the address and three files in every command.* They would take more space in each
  help text than the options of the command.
- *A configuration file with names for remote VMs.* It would have to follow every new VM. Shell
  variables serve the same purpose.
- *A list of remote VMs in `kiln ps`.* Kiln has no daemon that knows them.

**Consequence.** `BackgroundVm` contained every request to a VM. The requests that are the same for
a remote VM are now in `VmClient`.

**Known limits.**

- `kiln rm` with a URL ends the VM and its process. If the VM is a background VM of the other host,
  its logs remain there until `kiln rm --stopped`.
- `kiln start` with a URL cannot start a background VM whose process is gone.
- The commands exist only in the Linux build. [0152](0152-client-commands-on-macos.md) adds them to
  the macOS build.
