// Package diskserver implements a disk server for Kiln.
//
// A VM can start before the image of its disk is on the host. Kiln then
// requests each piece of the image from a disk server when the guest first
// reads it. This package implements such a server, independently of the storage
// of the image, which can be object storage, a registry or another host. The
// caller provides a function that fetches a piece:
//
//	image, err := diskserver.NewImage(cache, diskserver.Source{
//		Size:      manifest.DiskBytes,
//		PieceSize: 1 << 20,
//		Fetch: func(ctx context.Context, index int) ([]byte, error) {
//			return store.Get(ctx, manifest.Chunks[index])
//		},
//	})
//	if err != nil {
//		return err
//	}
//	server := diskserver.Server{
//		Open: func(ctx context.Context, name string) (*diskserver.Image, error) {
//			return image, nil
//		},
//	}
//	listener, err := diskserver.Listen("/run/disks.sock")
//	if err != nil {
//		return err
//	}
//	return server.Serve(ctx, listener)
//
// The Path of a kiln.Disk is then the path of the socket, and its Server
// contains the name of the image.
//
// All VMs with the same [Image] share its cache file, so each piece is fetched
// once per host. The pieces that a guest waits for have priority over those to
// prefetch.
//
// If a piece cannot be fetched, the guest gets an I/O error for the read, and
// the next read of the piece fetches it again. Fetch should therefore retry as
// long as success is possible within the time limit of the disk.
//
// A server can be restarted while VMs run. They connect to the new server, which
// must use the same cache file.
//
// If the host loses writes to the cache file, for example because its file
// system is full, the server ends all connections with this image, and refuses
// new ones. Stop the VMs, and remove the file.
//
// VM processes are untrusted, because a guest may have taken one over. The
// package therefore limits what a VM process can do to the server and to other
// VMs:
//   - An invalid message ends the connection.
//   - The server processes no further messages of a VM that does not read the
//     answers.
//   - A process can have at most 256 connections by default, so it cannot use up
//     the open files of the server.
//   - The VMs of an image take turns, so a VM that requests the whole disk does
//     not delay the reads of the others.
//   - A VM receives the cache file for reading only. This is not effective if the
//     VM process has permission to open the file for writing. Run it as another
//     user, for example in a jail.
//
// The caller has to do the rest:
//   - Create one socket for each VM if a VM must not read the content of others.
//     A process that can connect to a socket can request every image that Open
//     returns, and Open does not know which VM asks. Several servers can share an
//     [Image].
//   - Limit the number of processes of a forkable VM. The limit of connections
//     applies to each process, and does not apply to one that is not visible in
//     the PID namespace of the server.
//
// A panic in Fetch fails the piece, and a panic in another function of the
// caller ends the connection that it belongs to. Both are logged.
//
// The file docs/disk-server-protocol.md in the repository of Kiln describes the
// protocol.
package diskserver
