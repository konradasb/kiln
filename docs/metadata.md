# Guest metadata

A guest often needs to learn its identity and configuration: its hostname, the keys of users who may
log in, and what to run. With `metadata` in its spec, a VM can read this over HTTP at
`169.254.169.254`, as in public clouds:

```toml
[metadata]
hostname = "web"

[metadata.latest.meta-data]
instance-id = "i-0123"
local-hostname = "web"
```

```sh
TOKEN=$(curl -X PUT -H "X-aws-ec2-metadata-token-ttl-seconds: 3600" \
  http://169.254.169.254/latest/api/token)
curl -H "X-aws-ec2-metadata-token: $TOKEN" http://169.254.169.254/latest/meta-data/instance-id
```

## Configuration

`[metadata]` is a table with any content. Kiln adds nothing to the document, and gives no part of it
a special meaning. Programs written for EC2 work if the document has the keys that they request. The
document is limited to 64 KiB as JSON.

## Requirements

- **The guest needs a network card.** Any card will do: the VM process answers requests itself, and
  the host's network is not involved. `reach` cannot block this access.
- **The guest needs a route.** A default route to the internet is sufficient, and networks created by
  Kiln provide one. Without one, run `ip route add 169.254.169.254 dev eth0`.

## Guest requests

| Request | Response |
|---|---|
| `PUT /latest/api/token` | A token. The `X-aws-ec2-metadata-token-ttl-seconds` header sets its lifetime in seconds, at most 21600 |
| `GET /a/b` | The value of `b` in the table `a`. The `X-aws-ec2-metadata-token` header carries the token |

Both headers are also accepted without the `aws-ec2-` part.

- **A string is returned as is.** A table is returned as a list of its keys, one per line, with a
  trailing slash on keys that are also tables. All other values are returned as JSON.
- **With `Accept: application/json`**, every value is returned as JSON, and tables include their
  entire contents.
- **In a path**, a number is an index into a list, and `%2F` is a slash within a key.
- **A request without a token** gets only `401`. A program in the guest that can merely be tricked
  into fetching an arbitrary URL therefore leaks nothing.
- **Each connection carries one request.**

## Updates to a running VM

```sh
kiln update web --set 'metadata={"hostname": "web-2"}'
```

`PATCH /v1/vms/{vm}` with `{ "metadata": { … } }` does the same. **The new document replaces the old
one entirely.** Anything you omit can no longer be read. The guest is not notified and has to read
the metadata again.

A VM created without `metadata` cannot receive any later. To set the metadata later, create the VM
with an empty table, `metadata = {}`.

A snapshot includes the metadata. On restore, `overrides.metadata` replaces it. A clone reads the
same metadata as its parent, unless the fork request contains other `metadata` for it, which the
SDKs support. On the command line, change the metadata before the clone resumes:

```sh
kiln fork --paused --name web-1 web
kiln update web-1 --set 'metadata={"hostname": "web-1"}'
kiln resume web-1
```

## Limits

- **Kiln intercepts all traffic to this address.** It never leaves the VM, so the guest cannot reach
  the metadata service of the cloud that hosts your machine either. The only exception is
  VLAN-tagged frames, which are passed on without inspecting their address. If your own tap device
  accepts such frames, block them from reaching that address there.
- **Containers in the guest get no response** if they have their own network. Responses do not
  survive an additional router hop, which prevents a container from reading its host's secrets. A
  container that shares the guest's network can make requests.
- **IPv4 only.**

## Security

- **Every program in the guest can read the metadata,** regardless of which user it runs as.
- **The metadata is not encrypted anywhere.** `kiln inspect` shows it, and a snapshot stores it in
  plain text, as it does the guest's memory.

## Internals

| Crate | Content |
|---|---|
| [`kiln-metadata`](../crates/kiln-metadata/README.md) | the HTTP service and its tokens |

Decision records:

- [0091](decisions/0091-metadata.md): Metadata service
