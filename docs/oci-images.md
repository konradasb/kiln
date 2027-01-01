# Container images

Kiln starts a VM from an OCI image, such as those on Docker Hub, without Docker and without root.
The VM runs the program of the image, and ends with it:

```console
$ kiln run alpine echo hello
hello
$ kiln run --detach --name web --net ports=8080:80 nginx
$ kiln run --detach --name db --env POSTGRES_PASSWORD=secret postgres:17
```

The image needs no changes, no init system and no agent. `kiln exec`, `kiln stop`,
[snapshots](snapshots.md) and [forks](forks.md) work with these VMs as with all others. Kiln stores
each image as one disk, which all its VMs share.

## Options of the program

Options that `docker run` also has mean the same:

| Option | Effect |
|---|---|
| `-e`, `--env` | sets environment variables |
| `-u`, `--user` | runs the program as another user |
| `-w`, `--workdir` | selects the working directory |
| `--entrypoint` | replaces the entrypoint of the image |
| `--hostname`, `--stop-signal` | replace the host name and the stop signal |
| `-d`, `--detach`, `--name` | start a background VM, and name it |
| `-i`, `--interactive`, `-t`, `--terminal` | keep an input or a terminal for [`kiln attach`](#background-programs) |
| `--pull missing`, `--pull always`, `--pull never` | decide when Kiln asks the registry |

Some options have another name or another effect:

| Docker | Kiln |
|---|---|
| `-p 8080:80` | `--net ports=8080:80` |
| `-v /src:/mnt` | `--share path=/src`, which [the guest mounts](#data-of-a-vm) |
| `-m 512m` | `--memory 512MiB` |
| `--rm` | the default, except with `--detach` |

All options for the VM work too, such as `--memory 2GiB`, `--cpus 4`, `--net` and
[`--share`](shared-directories.md). They precede the image, and everything after the image belongs
to the program. [`kiln run`](commands.md#kiln-run) has the complete list.

- **In the foreground**, the program uses the standard files of the command. It has a terminal if
  standard input and output are one. The VM and its data are removed at the end.
- **In the background**, `kiln logs` shows the output, and `kiln attach` attaches to the program.
  The data remain until `kiln rm`, so the VM can be stopped and started again.
- **The exit code** is that of the program. If a signal ends it, the code is 128 plus the number of
  the signal. 125 means that Kiln has failed, 126 that the program cannot be executed, and 127 that
  it does not exist.
- **Signals.** The first `SIGTERM`, `SIGINT`, `SIGHUP` or `SIGQUIT` goes to the program, and the
  second one kills the VM. If the program does not read its input, the first signal waits behind the
  input. `kiln stop` sends the stop signal of the image.

## Background programs

`kiln attach` connects the terminal to the program of a background VM:

```console
$ kiln run --detach -it --name shell alpine
shell
$ kiln attach shell
attached to the program of `shell`; press Ctrl-] to detach
/ #
```

- **Detaching does not end the program.** With `--terminal`, all keys go to the program except
  Ctrl-], which detaches. Without it, Ctrl-C detaches. Then `kiln attach` can be used again.
- **Input needs `--interactive` or `--terminal`** in `kiln run --detach` or `kiln create`. Without
  them, the program reads the end of its input at its start, and `kiln attach` only shows the
  output.
- **The end of the input of `kiln attach` is not that of the program.**
  `echo reload | kiln attach web` sends a line, and continues to show the output.
- **Only new output is shown.** `kiln logs` prints the earlier output, and also contains the output
  that an attached client has received.
- **The exit code** of `kiln attach` is that of the program, or 0 after it was detached.
- **One client can be attached at a time.** `kiln logs --follow` has no such limit. A client that
  reads no output for 5 s is detached, so that it does not stop the program.
- **Snapshots and forks.** Connections do not survive them, but clients can attach to the new VM.
- **An older VM.** The guest agent of a VM stays the same until the VM is created again. That of
  Kiln 1.0 does not support `kiln attach` ([KILN-E0909](errors.md#kiln-e0909)).

## Names of images

| Name | Image |
|---|---|
| `alpine` | `docker.io/library/alpine:latest` |
| `ghcr.io/example/app:1.2` | a tag in another registry |
| `alpine@sha256:…` | always the same content |
| `localhost:5000/app` | a registry on this host, without TLS |
| `./image.tar`, `/srv/layout` | an archive of `docker save`, or an OCI layout as an archive or a directory |
| `3f8a01` | the first digits of a digest in `kiln image list` |

A path begins with `.` or `/`. An image with several platforms is used for the architecture of the
host.

By default, Kiln downloads an image only if the store does not contain its name. A tag such as
`latest` therefore does not change by itself. `--pull always` and `kiln image pull` ask the registry
for a newer image.

## Registries

Kiln downloads from Docker Hub, the GitHub Container Registry, Quay, Amazon ECR and other registries
that implement the OCI distribution protocol.

- **Credentials.** Kiln uses those of `docker login` and `podman login`, and credential helpers such
  as `docker-credential-ecr-login`. Public images need no credentials.
  [KILN-E1108](errors.md#kiln-e1108) lists the files, and shows how to write one without these
  programs.
- **Certificates.** Kiln trusts the certificate authorities of the host. `SSL_CERT_FILE` selects
  another file. For one registry, Kiln also trusts the files `*.crt` in
  `/etc/docker/certs.d/REGISTRY` and `/etc/containers/certs.d/REGISTRY`, where `REGISTRY` includes
  the port: `registry.example:5000`. Certificates of the client are not supported.
- **Proxies.** `HTTPS_PROXY=http://proxy.example:3128` selects an HTTP proxy, optionally with
  `USER:PASSWORD@` before the host. `NO_PROXY=registry.lan,10.0.0.0/8` lists the domains and
  addresses that Kiln reaches directly. The proxy forwards the encrypted connection, and cannot read
  or change it. Connections without TLS never use the proxy.
- **A registry without TLS** in your network needs a permission for each image:

  ```sh
  kiln image pull --plain-http registry.lan:5000/app
  kiln run registry.lan:5000/app
  ```

- **Interrupted downloads** continue by themselves while the command runs. After Ctrl-C or a longer
  loss of the network, the next `kiln image pull` or `kiln run` requests only the missing parts of
  the layers. Kiln keeps the incomplete layers for 24 hours, and at most 8 GiB of them
  ([0241](decisions/0241-continued-image-downloads.md)).

## Images without a registry

`docker save` and `skopeo copy` write files that Kiln reads:

```sh
docker build --tag app .
docker save app | kiln image import -
kiln run app

skopeo copy docker://alpine oci:layout:alpine
kiln run ./layout
```

If a file contains several images, `kiln image import --select NAME` chooses one of them. A second
`skopeo copy` to the same tag keeps the replaced image in the layout without a name. Remove the
layout first, or import the new image with `--select`.

## Stored images

```console
$ kiln image pull hello-world
hello-world:latest
$ kiln image list
NAME                DIGEST        SIZE  IMPORTED
hello-world:latest  5099b89d7666  1MiB  2026-12-27T03:07:24Z
$ kiln image remove hello-world
```

- **The store** is `~/.local/share/kiln/images`, or `/var/lib/kiln/images` for root. `KILN_IMAGES`
  selects another directory. With `sudo`, Kiln uses the store of root.
- **Kiln never removes an image by itself.** `kiln image remove` refuses while a VM needs the disk,
  also if the VM is stopped, or belongs to another host or runtime directory that uses the store.
  Kiln does not know all snapshots: a snapshot can be restored only while the disk of its image
  exists. A new import of the same image creates the same disk again, byte for byte, if it has the
  same version of the format, such as `-v3` in the name of the file.
- **An update of Kiln leaves the existing disks as they are.** `kiln run` continues to use them.
  After an update with a new version of the format, `kiln image pull` or `kiln image import` converts
  the image again. The new disk is then used for new VMs.
- **The storage** is that of the files without compression. The free space of the disk occupies
  none.

## Data of a VM

All changes go to an [overlay](disks.md#overlays), and the image stays unchanged. The root disk has
8 GiB of free space. For data that must survive the VM, or need more space, use a directory of the
host or a disk of their own:

```sh
kiln run --share data alpine sh -c 'mount -t virtiofs share0 /mnt && ls /mnt'
```

The program has to mount it ([shared directories](shared-directories.md)).

The files of a background VM are in the directory `vms` of the store. After a restart of the host,
the VM is stopped. `kiln start NAME` starts it with its data and the same options, and
`kiln rm NAME` deletes it ([restart of the host](operations.md#restart-of-the-host)).

A snapshot always contains the changes to the root disk, and each VM that is restored from it has an
overlay of its own in the store of the user who restores it. The original VM can continue to run, or
no longer exist:

```console
$ kiln snapshot create web /snapshots/web
$ kiln snapshot restore --name web2 /snapshots/web
```

The restored VM reads the snapshot during its whole life, so keep the directory until `kiln rm
web2`.

A child of a fork uses the files of its parent, which remain until the last of these VMs is removed.
A snapshot after a fork needs them too: restore it before you remove the last VM, or create the
snapshot before the fork.

## Environment in the guest

- **The guest looks like a container.** It has `/proc`, `/sys`, `/dev` and cgroups. Kiln writes
  `/etc/hostname`, `/etc/hosts` and `/etc/resolv.conf`.
- **A network needs `--net`**, as in other VMs. `--net ports=8080:80` publishes a port. Without
  root, networks need [passt](networks.md#userspace-networking), or [gvproxy](macos.md#networks) on a
  Mac. Write `--` before the image if
  `--net` has no value: `kiln run --net -- nginx`.
- **The program is not process 1.** An init process of Kiln starts it, and reaps orphaned processes.
- **The program is the superuser of its own kernel** unless the image or `--user` selects another
  user. It can mount file systems and create devices, as `docker run --privileged` permits, but only
  in the VM.

## Kernel

An image contains no kernel. The archives of Kiln contain one, `vmlinux`, and `kiln doctor` shows
whether it is installed. `--kernel` selects another kernel for one VM, and the environment variable
`KILN_KERNEL` one for all. It must contain these drivers, and not as modules:

| Option | Purpose |
|---|---|
| `CONFIG_BLK_DEV_INITRD`, `CONFIG_DEVTMPFS`, `CONFIG_TMPFS` | the start of the agent, and the virtual file systems |
| `CONFIG_VIRTIO_PCI`, `CONFIG_VIRTIO_BLK`, `CONFIG_EXT4_FS` | the root disk |
| `CONFIG_VIRTIO_VSOCKETS` | the connection to the host |
| `CONFIG_UNIX98_PTYS` | terminals |
| `CONFIG_VIRTIO_NET` | only with `--net` |
| `CONFIG_INPUT_EVDEV`, `CONFIG_ACPI_BUTTON` | only for `kiln stop`, which otherwise kills the VM after its time limit |
| `CONFIG_CGROUPS`, `CONFIG_POSIX_MQUEUE`, `CONFIG_BINFMT_SCRIPT` | only for programs that use them |

From a [unified kernel image](guest-distributions.md#unified-kernel-images), the VM uses only the
kernel, and neither the initramfs nor the command line. `--extra-arguments` adds kernel arguments.

If one of the first six is missing, the guest ends with an error that names the option
([KILN-E0911](errors.md#kiln-e0911)).

## Failures

| Error | Cause |
|---|---|
| [KILN-E1101](errors.md#kiln-e1101) | The store or the registry has no such image |
| [KILN-E1102](errors.md#kiln-e1102) | The image is invalid or not supported |
| [KILN-E1103](errors.md#kiln-e1103) | The store cannot be written, often because the disk is full |
| [KILN-E1105](errors.md#kiln-e1105) | The kernel or the guest agent is not installed |
| [KILN-E1106](errors.md#kiln-e1106) | The image does not support the architecture of the host |
| [KILN-E1107](errors.md#kiln-e1107) | The content differs from its digest |
| [KILN-E1108](errors.md#kiln-e1108) | The registry denies access. Many registries also respond like this if the image does not exist |
| [KILN-E1109](errors.md#kiln-e1109) | The registry accepts no more requests for now |
| [KILN-E1110](errors.md#kiln-e1110) | There is no connection to the registry |
| [KILN-E1111](errors.md#kiln-e1111) | The server does not behave like a registry |
| [KILN-E0911](errors.md#kiln-e0911) | The program cannot start |

A failed or cancelled download adds no image. Kiln keeps the incomplete layers for the [next
attempt](#registries).

## Limits

- **Proxies** must use HTTP. SOCKS proxies, and proxies that expect TLS themselves, are not
  supported.
- **Registries that require a certificate of the client** are not supported.
- **A registry on a loopback address** is always used without TLS.
- **`systemd` as the program of an image** does not work, because it must be process 1. Use the disk
  of a [distribution](guest-distributions.md).
- **Images with a common base** share no storage and no memory, because each one is a disk of its
  own.
- **Signatures** of images are not verified. A name with a digest fixes the content.
- **A tap device** has to be configured by a program in the guest.

## Security

- **The image is untrusted.** Kiln checks the digest of every part. One process downloads the image,
  and another one without a network or credentials decompresses and converts it. The host never
  mounts the disk ([threat model](threat-model.md#container-images)).
- **The program is isolated like any guest**, by KVM and the confinement of the VM process. For
  untrusted programs, follow [the checklist](threat-model.md#what-you-have-to-do).
- **Secrets.** The values of `--env` are in the memory of the guest, and in the directory of a
  background VM, which only its user can read. They are not in the stored image.

## API

The API and the SDKs receive the converted image as an ordinary spec. This command prints it, and
writes the initramfs with the configuration of the program:

```sh
kiln image spec --name web --write-initramfs web.cpio nginx >web.json
kiln serve --socket web.sock &
jq '{ spec: ., start: true }' web.json |
  curl --unix-socket web.sock --data-binary @- http://kiln/v1/vms
```

The options are those of `kiln run`. The spec names files in the store, so the process of the VM
must be able to open them. Use a new initramfs for each VM if their options differ.

## Internals

| Crate | Content |
|---|---|
| [`kiln-registry`](../crates/kiln-registry/README.md) | the client for registries |
| [`kiln-oci-image`](../crates/kiln-oci-image/README.md) | the conversion to a disk with ext4 |
| [`kiln-image-store`](../crates/kiln-image-store/README.md) | the store, and the confined processes |
| [`kiln-agent`](../crates/kiln-agent/README.md) | the init process in the guest |

Decision records:

- [0200](decisions/0200-oci-images.md): OCI images as root disks
- [0245](decisions/0245-hash-indexes-of-directories.md): Hash indexes of directories in converted images
- [0225](decisions/0225-clients-of-a-running-program.md): Clients of a running program
- [0241](decisions/0241-continued-image-downloads.md): Continued image downloads
