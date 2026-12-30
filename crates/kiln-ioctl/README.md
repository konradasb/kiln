# kiln-ioctl

Requests to the drivers of Linux (`ioctl`).

**Used by** [`kiln-tap`](../kiln-tap/README.md), [`kiln-vhost`](../kiln-vhost/README.md) and
[`kiln-passthrough`](../kiln-passthrough/README.md) · **Works on** Linux, and fails with an error on
macOS · **Uses `unsafe`** for the system call

Programs control many drivers of Linux with the system call `ioctl`. It takes the number of a
request and the address of its argument, whose type depends on the request. The compiler cannot
check this type. Each of the crates above therefore defines its requests in a small module of its
own, and issues them with the functions of this crate.

macOS has none of these drivers. Every request fails there with an error that says so. The crates
above need no other code for macOS.

| File | Contents |
|---|---|
| `lib.rs` | one function for each kind of argument |
| `issue.rs`, `issue/absent.rs` | the system call on Linux, and the error on other systems |
