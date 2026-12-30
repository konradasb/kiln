# Console

The console of a VM is its first serial port, `ttyS0` in Linux:

```console
$ kiln logs --follow web
$ kiln console web
```

## Configuration

`serial.output` sets where the guest's output goes:

| `output` | Destination | Default for |
|---|---|---|
| `terminal` | Standard output of the VM process. Standard input goes to the guest | `kiln run`, `kiln serve` |
| `file` | The file in `path` | Background VMs, with `console.log` in the [runtime directory](INTERFACE.md#files) |
| `fifo` | The named pipe in `path` | |
| `none` | Nowhere. Clients can still attach | |

The reference lists the [fields of the serial port](vm.schema.json#serial).

## Behaviour

- **`kiln console` attaches your terminal** to the console of a background VM, and Ctrl-] detaches
  it. Up to 16 clients can be attached at once. The configured destination still receives all
  output.
- **The guest never blocks on the console.** If a reader is too slow, Kiln drops the oldest output
  that it has not read yet, and the guest keeps running.
- **`kiln run` in a pipeline** waits at its end until the reader has accepted all output of the
  guest. A signal, such as SIGTERM, ends this wait. If the VM is killed, `kiln run` waits at most
  one second.
- **A FIFO can have no reader.** A program can open it before or after the VM starts, close it and
  reopen it.
- **The guest cannot fill the host with output.** The `console.log` of a background VM keeps the
  newest 4 MiB, or `serial.keep`. A file named in the spec keeps all output, unless `keep` is set.
  The minimum of `keep` is 64 KiB. `kiln logs` reports how much output was discarded.
- **`serial.rate_limit`** limits the output per second. Data over the limit is lost.

## Security

Do not trust the output of an untrusted guest. `kiln console` passes every byte on, and terminal
escape sequences can control your terminal.

## API

`GET /v1/vms/{vm}/console` with the headers `Connection: Upgrade` and `Upgrade: kiln-console` turns
the connection into a byte stream in both directions. It carries the output from then on, and ends
with the VM. The [SDKs](api.md#client-libraries) offer it as a stream.

## Internals

| Crate | Content |
|---|---|
| [`kiln-devices`](../crates/kiln-devices/README.md) | the serial port |

Decision records:

- [0033](decisions/0033-clients-of-a-console.md): Console clients
- [0039](decisions/0039-output-that-a-file-keeps.md): Size limit for console log files
