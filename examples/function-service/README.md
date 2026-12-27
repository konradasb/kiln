# Function service

An HTTP service that runs functions on demand, like AWS Lambda or Cloud Run. A function without
requests uses no CPU time and no memory, only disk space for a snapshot. When a request arrives, the
service restores a VM in which the function is already running.

```console
$ curl http://127.0.0.1:8000/greeting/reader
{"message": "hello reader", "requests": 1}
```

## How it works

A function is a directory with a program `start`, which starts an HTTP server on 127.0.0.1:8080 in
the guest. The server can be written in any language. When the service starts, it deploys each
function:

```text
deploy:   boot ── copy the function in ── start its server ── snapshot ── remove the VM

request:  restore the snapshot ── pass the request to the server ── response
                  ▲                                                    │
                  └── next request within 60 s: no restore ◄── idle ◄──┘── after 60 s: remove the VM
```

- **The start of the server is not repeated.** The [snapshot](../../docs/snapshots.md) contains the
  memory of the running server, with its imported libraries and open files.
- **Memory is loaded on demand.** After the snapshot, the service sends one request, `GET /`, to a
  first VM, and [records](../../docs/snapshots.md#working-sets) the memory that this needs. Kiln loads
  it in advance in all later VMs.
- **An instance serves one request at a time.** For parallel requests, the service restores several
  VMs from the same snapshot. If `--max-instances` VMs exist, it ends the VM that has been idle for the
  longest time. If all are busy, it responds with status 503.
- **An instance keeps its state between requests**, such as caches and files. After an error or a
  timeout, the service removes the VM, because its state is unknown.
- **The VMs have no network.** Each request goes over vsock to the guest agent, which [connects it to the
  server](../../docs/guest-agent.md#tcp-ports-of-the-guest).

## Run it

This needs Node.js 22.18 or later, which runs TypeScript directly. After the
[preparation](../README.md#preparation), build the SDK in the repository, and start the service with
the [example function](functions/greeting):

```bash
npm --prefix sdk/typescript ci && npm --prefix sdk/typescript run build
npm --prefix examples/function-service install
node examples/function-service/source/main.ts --kernel guest/vmlinux --image guest/rootfs.ext4 \
  --functions examples/function-service/functions --idle-seconds 10
```

The example function needs 3 s for its start, which happens only during the deployment. Send requests
from another terminal. The function counts the requests of its instance:

```bash
curl http://127.0.0.1:8000/greeting/reader
curl http://127.0.0.1:8000/greeting/reader
sleep 15
curl http://127.0.0.1:8000/greeting/reader
```

```text
{"message": "hello reader", "requests": 1}
{"message": "hello reader", "requests": 2}
{"message": "hello reader", "requests": 1}
```

The second request reached the same VM. The third one came after the idle time, and reached a new VM
from the snapshot.

Ctrl-C or `SIGTERM` ends the service. It finishes the requests in progress, and then removes all VMs
and snapshots.

## Rules for functions

- **`GET /` must have no side effects**, because the deployment sends this request.
- **Unique values must be created for each request**, and not at the start. All instances continue from
  the same memory, so a random number, a token or a seed from the start is the same in all of them.
  Linux [reseeds its own generator](../../docs/snapshots.md#restore), so `os.urandom` and `secrets` in
  Python are safe, but the module `random` is not.
- **No secrets in the snapshot.** The files of a snapshot contain the memory of the guest. Pass secrets
  with the request.

## Security

The VM and the [confinement of its process](../../docs/threat-model.md#defences) protect the host from a
function. In addition:

- **Functions share no memory.** Each has its own snapshot. The instances of one function share the
  memory that they only read, so a function must belong to [one
  tenant](../../docs/threat-model.md#a-family-of-forks-is-one-tenant).
- **All functions share the root file system image**, which no VM can change. The time that a read
  takes can show whether [another VM has read the same
  block](../../docs/threat-model.md#side-channels). Give each tenant its own copy of the image.
- **Responses are not trusted.** The service passes status, headers and content on, for as long as the
  time limit allows. A function can set cookies and send scripts, which a browser attributes to the
  origin of the service. Serve each tenant under its own domain.

## Changes for production

- **A jail** for each VM process, with `launchInJail` and a user ID for each VM. Without one, the
  processes run as the user of the service. The [code sandbox](../code-sandbox) shows the necessary
  steps in Python.
- **Authentication and TLS.** The service has neither, and listens on the loopback address.
- **Logs.** The output of a function stays in `/tmp/function.log` of its VM, and is deleted with the VM.
  To keep it, redirect the output to the console of the guest in `deployment.ts`, and set
  [`serial`](../../docs/console.md) to a file with a maximum size.
- **Persistent snapshots.** The service creates the snapshots at each start. To keep them, store them
  under a hash of the function, the image and the version of Kiln.
- **Persistent connections.** The service opens a connection for each request. Reusing a connection
  of an instance saves the time to open one.
- **A network** for functions that need other services: add a network card with an
  [allowlist](../../docs/networks.md#guest-egress-policy) in `deployment.ts`.
- **Remaining processes after a crash.** If the service is killed with `SIGKILL`, its VMs continue to
  run. Run it as a systemd unit, which ends all processes of its control group.

## Files

| File | Content |
|---|---|
| [`main.ts`](source/main.ts) | the command line |
| [`service.ts`](source/service.ts) | the start and the end of the service |
| [`deployment.ts`](source/deployment.ts) | the snapshot of a function |
| [`vm-instance.ts`](source/vm-instance.ts) | a restored VM, and the connection to its server |
| [`instance-pool.ts`](source/instance-pool.ts) | the number of VMs, their reuse and their idle time |
| [`gateway.ts`](source/gateway.ts) | the HTTP server |
| [`tests`](tests), [`labtests`](labtests) | the tests without and with real guests |
