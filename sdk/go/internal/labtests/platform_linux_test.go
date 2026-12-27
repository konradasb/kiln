package labtests

import (
	"bytes"
	"context"
	"crypto/sha256"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
	"syscall"
	"time"

	"github.com/konradasb/kiln/sdk/go"
	"github.com/konradasb/kiln/sdk/go/memoryserver"
)

// The paths in each jail. They are identical, so a snapshot can be restored in
// any jail.
const (
	jailKernel       = "/vmlinux"
	jailDisk         = "/disk"
	jailConsole      = "/console"
	jailVsock        = "/vsock.sock"
	jailMemorySocket = "/memory.sock"
	jailSnapshot     = "/snapshot"
)

// firstUser is the user ID of the first jail. No host uses this ID or those
// that follow.
const firstUser = 61300

// digest identifies a chunk by its content.
type digest [sha256.Size]byte

// chunkStore stores the snapshots of a platform, in place of object storage.
type chunkStore struct {
	mu     sync.Mutex
	chunks map[digest][]byte
}

func (s *chunkStore) put(chunk []byte) digest {
	name := digest(sha256.Sum256(chunk))
	s.mu.Lock()
	defer s.mu.Unlock()
	s.chunks[name] = bytes.Clone(chunk)
	return name
}

func (s *chunkStore) get(name digest) ([]byte, bool) {
	s.mu.Lock()
	defer s.mu.Unlock()
	chunk, found := s.chunks[name]
	return chunk, found
}

// checkpoint is a snapshot in the store, for a restore on any host.
type checkpoint struct {
	id     string
	state  []byte
	memory []digest
	disk   []byte
}

// platform runs VMs as a platform for sandboxes does. Each VM has its own jail, and a network
// block device as its disk. Snapshots are stored as chunks.
type platform struct {
	host
	store chunkStore
	runs  int
}

func newPlatform(h host, runs int) *platform {
	h.Helper()
	h.loadBlockDevices(runs)
	return &platform{host: h, store: chunkStore{chunks: make(map[digest][]byte)}}
}

// jailedRun is a VM of a platform.
type jailedRun struct {
	*platform
	*kiln.Process
	name    string
	jail    kiln.Jail
	disk    *blockDevice
	console *console
}

// prepare creates a jail with a disk, a network and a console, and starts its
// process.
func (p *platform) prepare(name string, disk []byte) *jailedRun {
	p.Helper()
	user := firstUser + p.runs
	run := &jailedRun{
		platform: p, name: name, disk: p.serveBlockDevice(p.runs, disk),
		jail: kiln.Jail{
			Root: p.path(name), User: user, NetworkNamespace: p.network(user),
			ControlGroup:       fmt.Sprintf("kiln-test-%d/%s", os.Getpid(), name),
			ControlGroupLimits: map[string]string{"memory.max": "1G"},
		},
	}
	p.runs++
	p.check(os.Mkdir(run.jail.Root, 0o755))
	// Kiln creates the vsock socket in this directory.
	run.give("/")
	var device syscall.Stat_t
	p.check(syscall.Stat(run.disk.path, &device))
	p.check(syscall.Mknod(run.jail.Path(jailDisk), syscall.S_IFBLK|0o600, int(device.Rdev)))
	run.give(jailDisk)
	run.console = p.openConsole(run.jail.Path(jailConsole))
	run.give(jailConsole)

	process, err := kiln.LaunchInJail(p.ctx, exec.Command(filepath.Join(p.lab, "programs/kiln")), run.jail)
	p.check(err)
	run.Process = process
	p.Cleanup(func() {
		run.end()
		group := filepath.Join("/sys/fs/cgroup", run.jail.ControlGroup)
		p.check(os.Remove(group))
		// The last jail also removes the common parent directory.
		_ = os.Remove(filepath.Dir(group))
	})
	return run
}

// end kills the process.
func (r *jailedRun) end() {
	_ = r.Kill()
	_ = r.Exited(context.Background())
}

// give changes the owner of a path in the jail to its user.
func (r *jailedRun) give(path string) {
	r.Helper()
	r.check(os.Lchown(r.jail.Path(path), r.jail.User, r.jail.User))
}

// network creates a network namespace with a tap device for a user, and returns
// its path. All namespaces have identical names and addresses, including the
// hardware address of the tap device, which a restored guest still has in its
// ARP cache.
func (p *platform) network(user int) string {
	p.Helper()
	made, done := make(chan string), make(chan struct{})
	p.Cleanup(func() { close(done) })
	go func() {
		// The namespace exists as long as this thread, which exits with the goroutine
		// because it stays locked.
		runtime.LockOSThread()
		var problem error
		if problem = syscall.Unshare(syscall.CLONE_NEWNET); problem == nil {
			problem = exec.Command("sh", "-ec", fmt.Sprintf(`ip tuntap add tap0 mode tap vnet_hdr user %d
				ip link set tap0 address 02:00:00:00:00:01
				ip address add 10.9.0.1/24 dev tap0; ip link set tap0 up`, user)).Run()
		}
		if problem != nil {
			p.Errorf("no network: %v", problem)
		}
		made <- fmt.Sprintf("/proc/%d/task/%d/ns/net", os.Getpid(), syscall.Gettid())
		<-done
	}()
	return <-made
}

// boot starts a new guest from a disk.
func (p *platform) boot(name string, disk []byte) *jailedRun {
	p.Helper()
	run := p.prepare(name, disk)
	kernel, err := os.ReadFile(filepath.Join(p.lab, kernelFile))
	p.check(err)
	p.check(os.WriteFile(run.jail.Path(jailKernel), kernel, 0o444))
	_, err = run.Run(p.ctx, kiln.Spec{
		Name:     name,
		Boot:     kiln.Boot{Kernel: jailKernel, ExtraArguments: `init=/bin/sh -- -c "` + startAgent + `"`},
		CPU:      kiln.CPU{Count: 2},
		Memory:   kiln.Memory{Size: 256 * kiln.MiB, TrackChanges: true},
		Disks:    []kiln.Disk{{Path: jailDisk}},
		Networks: []kiln.Network{{Tap: "tap0"}},
		Vsock:    &kiln.Vsock{Socket: jailVsock},
		Serial:   kiln.Serial{Output: kiln.SerialFIFO, Path: jailConsole},
	})
	p.check(err)
	return run
}

// resume restores a VM from a checkpoint. Its memory is loaded lazily.
func (p *platform) resume(name string, from *checkpoint) *jailedRun {
	p.Helper()
	run := p.prepare(name, from.disk)
	p.check(os.Mkdir(run.jail.Path(jailSnapshot), 0o755))
	p.check(os.WriteFile(run.jail.Path(jailSnapshot+"/state"), from.state, 0o444))
	run.serveMemory(from)
	began := time.Now()
	_, err := run.Restore(p.ctx, jailSnapshot, kiln.WithMemoryServer(jailMemorySocket, patience),
		kiln.WithOverrides(kiln.Overrides{Name: name}))
	p.check(err)
	restored := time.Since(began)
	p.check(run.agent().Ready(p.ctx))
	p.Logf("%s: restored after %v, and its guest answers after %v", name, restored, time.Since(began))
	return run
}

// serveMemory serves the memory of a checkpoint to the VM in the jail.
func (r *jailedRun) serveMemory(from *checkpoint) {
	r.Helper()
	server := memoryserver.Server{
		Open: func(_ context.Context, vm memoryserver.VM) (*memoryserver.Memory, error) {
			if vm.Snapshot != from.id {
				return nil, fmt.Errorf("the VM requested snapshot %s", vm.Snapshot)
			}
			return &memoryserver.Memory{
				Size: vm.MemoryBytes, ChunkSize: chunkSize,
				IsZero: func(index int) bool { return from.memory[index] == digest{} },
				Fetch: func(_ context.Context, index int) (memoryserver.Chunk, error) {
					chunk, found := r.store.get(from.memory[index])
					if !found {
						return memoryserver.Chunk{}, fmt.Errorf("the chunk %x does not exist", from.memory[index])
					}
					return memoryserver.Bytes(chunk), nil
				},
			}, nil
		},
	}
	listener, err := memoryserver.Listen(r.jail.Path(jailMemorySocket))
	r.check(err)
	r.give(jailMemorySocket)
	ctx, stop := context.WithCancel(context.Background())
	served := make(chan error, 1)
	go func() { served <- server.Serve(ctx, listener) }()
	r.Cleanup(func() {
		// The VM can stop before all memory has arrived.
		r.end()
		stop()
		if err := <-served; err != nil {
			r.Error(err)
		}
	})
}

// save creates a checkpoint, which is full or incremental to the last one. The
// VM is paused meanwhile, so that the disk and the memory are consistent.
func (r *jailedRun) save(last *checkpoint) *checkpoint {
	r.Helper()
	_, err := r.Pause(r.ctx, r.name)
	r.check(err)
	directory := r.path(r.name + "-snapshot")
	var options []kiln.SnapshotOption
	if last != nil {
		options = append(options, kiln.ChangesSince(last.id))
	}
	snapshot, err := r.Snapshot(r.ctx, r.name, directory, options...)
	r.check(err)
	state, err := os.ReadFile(filepath.Join(directory, "state"))
	r.check(err)
	return &checkpoint{
		id: snapshot.ID, state: state, disk: r.disk.frozen(),
		memory: r.storeMemory(directory, snapshot, last),
	}
}

// storeMemory stores the memory of a snapshot, and returns the digests of all
// chunks. Unchanged chunks have the digests of the last checkpoint.
func (r *jailedRun) storeMemory(directory string, snapshot *kiln.Snapshot, last *checkpoint) []digest {
	r.Helper()
	ranges, err := kiln.SnapshotMemory(directory)
	r.check(err)
	file, err := os.Open(filepath.Join(directory, "memory"))
	r.check(err)
	defer file.Close()
	memory := make([]digest, int64(snapshot.MemorySize)/chunkSize)
	if last != nil {
		copy(memory, last.memory)
	}
	changed := make(map[int64][]byte)
	for _, part := range ranges {
		for start, end := part.Offset, part.Offset+part.Size; start < end; {
			index := start / chunkSize
			chunk := changed[index]
			if chunk == nil {
				chunk = make([]byte, chunkSize)
				before, _ := r.store.get(memory[index])
				copy(chunk, before)
				changed[index] = chunk
			}
			next := min(end, (index+1)*chunkSize)
			_, err := file.ReadAt(chunk[start-index*chunkSize:next-index*chunkSize], start)
			r.check(err)
			start = next
		}
	}
	for index, chunk := range changed {
		memory[index] = digest{}
		if bytes.Count(chunk, []byte{0}) < len(chunk) {
			memory[index] = r.store.put(chunk)
		}
	}
	r.Logf("%s: %d of %d chunks changed", r.name, len(changed), len(memory))
	return memory
}

// shell runs a script in the guest, and returns its output.
func (r *jailedRun) shell(script string) string {
	r.Helper()
	return r.shellOf(r.agent(), r.name, script)
}

// agent returns the agent in the guest.
func (r *jailedRun) agent() *kiln.Agent {
	return kiln.NewAgent(r.jail.Path(jailVsock), kiln.WithPatience(patience/2))
}

// expect fails the test if the output of a script differs.
func (r *jailedRun) expect(script, want string) {
	r.Helper()
	if got := r.shell(script); got != want {
		r.Errorf("%s in %s printed %q, and not %q", script, r.name, got, want)
	}
}

// console collects the output of the serial port, which arrives through a FIFO.
type console struct {
	mu   sync.Mutex
	text strings.Builder
}

// openConsole creates a FIFO, and reads it until the test ends.
func (p *platform) openConsole(path string) *console {
	p.Helper()
	p.check(syscall.Mkfifo(path, 0o600))
	reader, err := os.OpenFile(path, os.O_RDONLY|syscall.O_NONBLOCK, 0)
	p.check(err)
	// The FIFO has no end of file while a writer has it open.
	writer, err := os.OpenFile(path, os.O_WRONLY, 0)
	p.check(err)
	opened := &console{}
	done := make(chan struct{})
	go func() {
		defer close(done)
		_, _ = io.Copy(opened, reader)
	}()
	p.Cleanup(func() {
		writer.Close()
		reader.Close()
		<-done
	})
	return opened
}

// Write appends output.
func (c *console) Write(text []byte) (int, error) {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.text.Write(text)
}

// has reports whether the guest has written a text.
func (c *console) has(text string) bool {
	c.mu.Lock()
	defer c.mu.Unlock()
	return strings.Contains(c.text.String(), text)
}
