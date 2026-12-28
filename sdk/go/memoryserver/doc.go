// Package memoryserver implements a memory server for lazy restores of Kiln.
//
// A VM can be restored before its memory is on the host. Kiln then requests
// each page from a memory server when the guest first accesses it. This package
// implements such a server, independently of the storage of the memory, which
// can be object storage, a cache or another host. The caller provides a
// function that fetches a chunk:
//
//	server := memoryserver.Server{
//		Open: func(ctx context.Context, vm memoryserver.VM) (*memoryserver.Memory, error) {
//			manifest, err := store.Manifest(ctx, vm.Snapshot)
//			if err != nil {
//				return nil, err
//			}
//			return &memoryserver.Memory{
//				Size:      manifest.MemoryBytes,
//				ChunkSize: 2 << 20,
//				Identity:  manifest.Digest,
//				IsZero:    manifest.IsZero,
//				Fetch: func(ctx context.Context, index int) (memoryserver.Chunk, error) {
//					data, err := store.Get(ctx, manifest.Chunks[index])
//					return memoryserver.Bytes(data), err
//				},
//			}, nil
//		},
//	}
//	listener, err := memoryserver.Listen("/run/memory.sock")
//	if err != nil {
//		return err
//	}
//	return server.Serve(ctx, listener)
//
// The snapshot is then restored with kiln.WithMemoryServer.
//
// Chunks that a vCPU waits for have priority. The others are prefetched in the
// order that Kiln and [Memory.Ahead] specify.
//
// If a chunk cannot be fetched, the VM is killed, because a guest cannot
// continue with a part of its memory missing. Fetch should therefore retry as
// long as success is possible.
//
// A server can be restarted while VMs load their memory, if [Memory.Identity] is
// set. The VMs connect to the next server at the same path, which fetches only
// the chunks that they do not have. Until then, their guests wait for missing
// memory, but not longer than the timeout in kiln.WithMemoryServer. The next
// server must not change a file from which the previous one has offered chunks.
//
// VM processes are untrusted, because a guest may have taken one over. The
// package therefore limits what a VM process can do to the server and to other
// VMs:
//   - An invalid message ends the connection.
//   - The server processes no further messages of a VM that does not read the
//     answers.
//   - At most 64 chunks are fetched or offered at the same time for each VM.
//   - A process can have at most 256 connections by default, so it cannot use up
//     the open files of the server.
//   - A VM receives the file of a chunk for reading only. This is not effective
//     if the VM process has permission to open the file for writing. Run it as
//     another user, for example in a jail.
//
// The caller has to do the rest:
//   - Create one socket for each VM if a VM must not read the content of others.
//     A process that can connect to a socket can request every memory that Open
//     returns, and Open does not know which VM asks.
//   - Limit the number of processes of a forkable VM. The limit of connections
//     applies to each process, and does not apply to one that is not visible in
//     the PID namespace of the server.
//
// A panic in a function of the caller ends only the connection that it belongs
// to, and is logged.
//
// The file docs/memory-server-protocol.md in the repository of Kiln describes
// the protocol.
package memoryserver
