# Cookbook

Complete recipes for common tasks. An automated test runs the commands of all recipes except the
last before every release, and checks that they print the output shown here.

| Task | Needs root |
|---|---|
| [Publish a server in a guest](#publish-a-server-in-a-guest) | no |
| [Cut a guest off the network](#cut-a-guest-off-the-network) | no |
| [Connect VMs to each other](#connect-vms-to-each-other) | yes |
| [Start from a warm snapshot](#start-from-a-warm-snapshot) | no |
| [Back up a running VM](#back-up-a-running-vm) | no |
| [Move a VM to another host](#move-a-vm-to-another-host) | no |
| [Run jobs in parallel from one state](#run-jobs-in-parallel-from-one-state) | no |
| [Keep clones ready](#keep-clones-ready) | no |
| [Try a risky step in a clone](#try-a-risky-step-in-a-clone) | no |
| [Run untrusted code](#run-untrusted-code) | no |
| [Run CI jobs in fresh VMs](#run-ci-jobs-in-fresh-vms) | no |
| [Build a guest image](#build-a-guest-image) | yes |

## Preparation

Install Kiln, and download the small guest of the [quick start](../README.md#quick-start), so that
the current directory contains `guest/vmlinux` and `guest/rootfs.ext4`. The recipes share this spec:

```bash
cat >vm.toml <<END
[boot]
kernel = "guest/vmlinux"

[[disks]]
path = "guest/rootfs.ext4"
temporary_overlay = "."       # discards the guest's writes with the VM

[vsock]                       # for kiln exec and kiln cp
cid = 3
END
```

In your own images, `kiln exec` and `kiln cp` need the [guest agent](guest-agent.md).

The recipes are independent of each other, and some use the same names and ports. Remove the VMs of
a recipe before you start another one: `kiln ps` lists them, and `kiln rm --force NAME` removes one.

## Publish a server in a guest

`ports` forwards a port of the host to the guest. This needs
[passt](networks.md#userspace-networking), and no privileges:

```bash
kiln run --detach --name web -f vm.toml --net ports=8080:80
kiln exec web -- sh -c '
  mkdir /srv/www && echo "hello from the guest" >/srv/www/index.html
  setsid python3 -m http.server --directory /srv/www 80 >/dev/null 2>&1 &'
curl --silent --retry 5 --retry-all-errors --max-time 2 http://127.0.0.1:8080/
```

```text
hello from the guest
```

The port is on the loopback address of the host. `ports=0.0.0.0:8080:80` accepts connections from
other hosts. `setsid` keeps the server running after `kiln exec` has returned. In an image of your
own, start servers with the init system.

## Cut a guest off the network

A build often needs the network for its dependencies, but not for the code that it runs afterwards.
`kiln update` changes what a running guest may reach. In this example, a server on the host takes
the place of a package registry:

```bash
mkdir registry && echo "a dependency" >registry/dependency
python3 -m http.server --directory registry 8000 >/dev/null 2>&1 &
registry=http://$(hostname -I | awk '{ print $1 }'):8000

kiln run --detach --name build -f vm.toml --net backend=user
kiln exec build -- wget -q -O /tmp/dependency "$registry/dependency"

kiln update build --net 'reach=[]'
kiln exec build -- wget -q -T 2 -O /dev/null "$registry/dependency" || echo "no network"
kiln exec build -- cat /tmp/dependency
```

```text
no network
a dependency
```

The new rule applies as soon as the command returns, including to open connections. To allow some
destinations instead of none, list them: `reach=dns+tcp:10.0.0.5:5432` ([egress
policy](networks.md#guest-egress-policy)).

## Connect VMs to each other

VMs on networks that Kiln creates cannot reach each other directly. To connect them, create a bridge
with one tap device for each VM. This needs root:

```bash
ip link add bridge0 type bridge
ip address add 10.0.0.1/24 dev bridge0
ip link set bridge0 up
for name in db app; do
  ip tuntap add "tap-$name" mode tap vnet_hdr
  ip link set "tap-$name" master bridge0 up
done

address() { echo "ip=$1::10.0.0.1:255.255.255.0::eth0:off"; }
kiln run --detach --name db -f vm.toml --net tap-db --extra-arguments "$(address 10.0.0.2)"
kiln run --detach --name app -f vm.toml --net tap-app --extra-arguments "$(address 10.0.0.3)"

kiln exec db -- sh -c 'echo "a row" >/tmp/table
  setsid python3 -m http.server --directory /tmp 5432 >/dev/null 2>&1 &'
kiln exec app -- sh -c 'until wget -q -O - http://10.0.0.2:5432/table; do sleep 0.1; done'
```

```text
a row
```

`ip tuntap add … user USER` lets a user without privileges run the VM. The bridge and the devices
remain until you delete them.

## Start from a warm snapshot

A [snapshot](snapshots.md) of a VM that has finished its slow start makes every later start fast.
This server needs 3 s before it can answer:

```bash
cat >server.py <<END
import http.server, time
time.sleep(3)
class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b"warm\n")
http.server.HTTPServer(("", 80), Handler).serve_forever()
END
kiln run --detach --name template -f vm.toml --net ports=8080:80
kiln cp server.py template:/srv/server.py
kiln exec template -- sh -c '
  setsid python3 /srv/server.py >/dev/null 2>&1 &
  until wget -q -O /dev/null http://127.0.0.1/; do sleep 0.1; done'
kiln snapshot create template warm
kiln rm --force template
```

Each restored VM continues with the server ready. Give each one a name and a port of its own:

```bash
kiln snapshot restore --name web1 --net net0=ports=8081:80 warm
kiln snapshot restore --name web2 --net net0=ports=8082:80 warm
curl --silent --max-time 2 http://127.0.0.1:8081/ http://127.0.0.1:8082/
```

```text
web1
web2
warm
warm
```

To make the first response of later VMs faster, record which memory it needs. Do this once, after a
restored VM has served a typical request:

```bash
kiln snapshot record web1 warm
```

To keep the restored VMs small, let the guest idle for about a second before the snapshot. If kernel
work such as deferred freeing is still pending in the snapshot, every restored VM does this work,
and writes to more of its own memory. With a 1 GiB guest saved right after boot, that was up to 3
MiB per VM.

Do not put secrets into a template: every VM restored from it has them. Pass secrets after the
restore, with `kiln exec`, or with `--set 'metadata={…}'` ([metadata](metadata.md)).

## Back up a running VM

With `track_changes`, a snapshot with a `--parent` contains only the changes since that snapshot.
The guest runs while they are written, except for a short pause:

```bash
kiln run --detach --name db -f vm.toml --set memory.track_changes=true
kiln exec db -- sh -c 'echo monday >>/root/journal'
kiln snapshot create db monday
kiln exec db -- sh -c 'echo tuesday >>/root/journal'
kiln snapshot create --parent monday db tuesday
kiln exec db -- sh -c 'echo wednesday >>/root/journal'
kiln snapshot create --parent tuesday db wednesday
```

To recover the VM, restore the last snapshot. A restore needs all snapshots back to the full one:

```bash
kiln rm --force db
kiln snapshot restore --parent monday --parent tuesday wednesday
kiln exec db -- cat /root/journal
```

```text
monday
tuesday
wednesday
```

Merge the chain from time to time, so that restores need fewer files. Then remove the old snapshots:

```bash
kiln rm --force db
kiln snapshot merge --output merged --parent monday --parent tuesday wednesday
rm -r monday tuesday wednesday
kiln snapshot restore merged
kiln exec db -- tail -n 1 /root/journal
```

```text
wednesday
```

The VM uses a `temporary_overlay`, so its snapshots contain everything that the guest has written.
With another kind of disk, back up the disk too ([contents of a snapshot](snapshots.md#contents)).

## Move a VM to another host

A snapshot can go through a pipe, so it needs no space on the first host. The second host needs the
same disk image at the same path. Pause the VM first: otherwise it resumes on the first host after
the snapshot, and runs on both. [Live migration](migration.md) moves a VM while it runs.

```bash
kiln run --detach --name worker -f vm.toml
kiln exec worker -- sh -c 'echo "state of the worker" >/run/state'

kiln pause worker
kiln snapshot create worker - | ssh other kiln snapshot receive worker.snapshot
kiln rm --force worker
ssh other kiln snapshot restore worker.snapshot
ssh other kiln exec worker -- cat /run/state
```

```text
state of the worker
```

The downtime is the time to transfer the snapshot and to restore it. Open TCP connections survive
only if the guest keeps its address on the new host.

If the hosts have different processors, start the VM with a common [CPU profile](cpu-profiles.md),
such as `--cpu-profile x86-64-v3`. Compress the stream on a slow network, with `| zstd |` before
`ssh` and `zstd -d |` after it.

## Run jobs in parallel from one state

A [fork](forks.md) starts a copy of a prepared VM in 3.2 ms ([median, 512 MiB guest, Intel Xeon
Platinum 8488C](benchmarks/aws-intel.md#live-fork-512-mib)). Prepare once, then run each job in a
clone of its own, where it cannot disturb the others:

```bash
kiln run --detach --name prepared -f vm.toml --set lifecycle.forkable=true
kiln exec prepared -- sh -c 'seq 1 1000 >/srv/data'

kiln fork --count 4 prepared
for job in 1 2 3 4; do
  kiln exec "prepared-$job" -- sh -c "
    awk -v job=$job 'NR % 4 == job - 1 { sum += \$1 } END { print sum }' /srv/data
  " >"result-$job" &
done
wait
awk '{ sum += $1 } END { print "the sum is", sum }' result-*
```

```text
prepared-1
prepared-2
prepared-3
prepared-4
the sum is 500500
```

Clones share the memory that none of them has written to. Forks belong to one tenant: for jobs from
different customers, use [snapshots](#run-ci-jobs-in-fresh-vms).

## Keep clones ready

If a job must start faster than a fork allows, create paused clones in advance. A paused clone runs
0.42 ms after the request to resume it ([same
conditions](benchmarks/aws-intel.md#live-fork-512-mib)):

```bash
kiln run --detach --name template -f vm.toml --set lifecycle.forkable=true
kiln exec template -- sh -c 'echo "ready" >/run/state'

kiln fork --paused --count 3 template
kiln resume template-1
kiln exec template-1 -- cat /run/state
```

```text
template-1
template-2
template-3
ready
```

A paused clone keeps the state that the template had at the fork. Replace the clones when the
template changes.

## Try a risky step in a clone

Fork before a step that can go wrong, such as a migration or an action of an AI agent. If the step
fails, remove the clone. The original is unaffected:

```bash
kiln run --detach --name agent -f vm.toml --set lifecycle.forkable=true
kiln exec agent -- sh -c 'echo "important" >/root/notes'

kiln fork --name attempt agent
if ! kiln exec attempt -- sh -c 'rm /root/notes && false'; then
  kiln rm --force attempt
fi
kiln exec agent -- cat /root/notes
```

```text
attempt
important
```

If the step succeeds, continue with the clone and remove the original. A clone can be forked again.

## Run untrusted code

A VM uses hardware virtualization to isolate code from the host. This sandbox has no network, one
vCPU, 256 MiB of memory and a time limit, and every trace of the code disappears with the VM:

```bash
cat >untrusted.py <<END
import os, socket
print("I am root:", os.getuid() == 0)
try:
    socket.create_connection(("1.1.1.1", 53), timeout=2)
except OSError as error:
    print("no network:", error.strerror)
open("/tmp/result", "w").write("4\n")
while True:
    pass
END
kiln run --detach --name sandbox -f vm.toml --memory 256MiB
kiln cp untrusted.py sandbox:/tmp/untrusted.py
timeout 5 kiln exec sandbox -- python3 -u /tmp/untrusted.py || echo "ended with exit code $?"
kiln cp sandbox:/tmp/result result
kiln rm --force sandbox
cat result
```

```text
I am root: True
no network: Network unreachable
ended with exit code 124
4
```

- **Treat the output as hostile**, including files that you copy out. Limit what you read, and never
  execute it on the host.
- **For code from strangers, add a [jail](jail.md)** with a user and a control group for each VM,
  and follow [the checklist of the threat model](threat-model.md#what-you-have-to-do).
- **For a start in milliseconds**, restore the sandbox from [a
  snapshot](#start-from-a-warm-snapshot).
- **From a program**, use an SDK. Examples run code in a sandbox in
  [Python](../sdk/python/examples/run_code.py) and
  [TypeScript](../sdk/typescript/examples/run-code.ts). The [code
  sandbox](../examples/code-sandbox/README.md) is a complete HTTP service.

## Run CI jobs in fresh VMs

Each CI job runs in a VM of its own. The VM starts from a snapshot with the toolchain, and is
removed after the job. First, create the snapshot. Install your toolchain where this example writes
a file:

```bash
kiln run --detach --name toolchain -f vm.toml --memory 1GiB
kiln exec toolchain -- sh -c 'echo "toolchain 1.0" >/etc/toolchain'
kiln snapshot create toolchain toolchain.snapshot
kiln rm --force toolchain
```

This script runs a job. It copies a directory into the guest, runs a command there, copies the
directory `output` back, and returns the exit code of the command:

```bash
cat >run-job <<'END'
#!/bin/bash
# run-job SOURCE COMMAND...
set -euo pipefail
source=$1
shift
name=job-$$
trap 'kiln rm --force "$name" >/dev/null' EXIT
kiln snapshot restore --name "$name" toolchain.snapshot >/dev/null
kiln cp "$source" "$name:/srv/source"
status=0
timeout 1800 kiln exec "$name" -- sh -c 'cd /srv/source && mkdir -p output && "$@"' sh "$@" || status=$?
kiln cp "$name:/srv/source/output" "$source"
exit "$status"
END
chmod +x run-job
```

Use it from any CI system, with one call for each job. Jobs can run at the same time:

```bash
mkdir project
echo 'cat /etc/toolchain >output/version && echo "tests passed"' >project/build.sh
./run-job project sh build.sh
cat project/output/version
./run-job project sh -c 'exit 3' || echo "the job failed with $?"
kiln ps
```

```text
tests passed
toolchain 1.0
the job failed with 3
NAME  STATE  VCPUS  MEMORY  PROCESS
```

- **Network.** Start `toolchain` with `--net backend=user` if jobs need the network. Each restored
  VM has a network of its own, and `--net net0=reach=internet` keeps a job away from your private
  networks.
- **Jobs from different customers** need separate copies of the snapshot ([shared
  memory](threat-model.md#a-family-of-forks-is-one-tenant)).
- **New toolchain.** Create a new snapshot in a new directory, and switch the script to it. Running
  jobs keep using the old one, even if you delete it immediately.
- **From a program**, use an SDK. The [CI runner](../examples/ci-runner/README.md) in Go runs the
  jobs of a pipeline in forks of a prepared VM.

## Build a guest image

This recipe creates a complete distribution with `systemd`. For the program of a container image,
`kiln run IMAGE` is sufficient ([container images](oci-images.md)).

Kiln boots a Linux kernel and a disk image with a root file system. Any tool that installs a
distribution into a directory can be the basis of the image. This example uses Docker and `mke2fs`,
and the package of the guest agent from the [release](https://github.com/konradasb/kiln/releases):

```sh
cat >Dockerfile <<END
FROM debian:13
COPY kiln-agent-*.deb /tmp/
RUN apt-get update && apt-get install --yes systemd-sysv udev /tmp/kiln-agent-*.deb
END
docker build --tag guest-image .
container=$(docker create guest-image)
mkdir root
docker export "$container" | sudo tar --extract --directory root
docker rm "$container"

truncate --size 2G rootfs.ext4
sudo mke2fs -q -t ext4 -d root rootfs.ext4
sudo chown "$USER" rootfs.ext4
kiln run --kernel guest/vmlinux --disk rootfs.ext4 --vsock cid=3
```

- **Root is needed** only to preserve the ownership of the files.
- **The kernel** can be that of the example guest, that of the
  [distribution](guest-distributions.md) with its initramfs, or your own. Your own kernel needs
  built-in drivers for virtio PCI, block and network devices, vsock and the serial port. The
  [configuration of the example kernel](../guest/kernel) is a starting point.
- **Set a root password** in the image if you want to log in on the console. `kiln exec` needs none.
