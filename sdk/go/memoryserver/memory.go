package memoryserver

import (
	"context"
	"errors"
	"fmt"
	"os"
	"unicode/utf8"
)

const (
	// pageSize is the alignment of positions and sizes.
	pageSize = 4096
	// maxChunks is the maximum number of chunks. The server keeps the state of each
	// chunk.
	maxChunks = 64 << 20
	// maxIdentity is the maximum length of an identity in bytes.
	maxIdentity = 256
)

// VM describes a VM that requests its memory. The values come from the VM
// process, which is untrusted. Check them before you use them, for example in a
// path.
type VM struct {
	// Snapshot is the ID of the snapshot, which is in the first line of its file
	// "state".
	Snapshot string
	// MemoryBytes is the memory size of the guest.
	MemoryBytes int64
}

// Memory is the memory of one VM, which corresponds to the file "memory" of a
// full snapshot. It consists of chunks of equal size.
type Memory struct {
	// Size is the memory size in bytes. It must equal that of the VM. Take it from
	// the snapshot rather than from [VM.MemoryBytes], because the memory use of the
	// server depends on it.
	Size int64
	// ChunkSize is the size of each chunk except the last, which can be shorter.
	// It must be a multiple of 4096. A multiple of 2 MiB allows huge pages, which
	// make the guest faster. A memory has at most 67,108,864 chunks.
	ChunkSize int64
	// Identity names the content, so that VMs survive a restart of the server. They
	// connect again, and continue only if the memory has the same identity. If it
	// is empty, they are killed when the server ends.
	//
	// The guest already has a part of the content, and would be corrupted by a part
	// of another one. The identity must therefore be different for each content. The
	// ID of the snapshot is sufficient if the content is stored under this ID and
	// never changes. Otherwise, use a hash. An identity has at most 256 bytes of
	// valid UTF-8.
	Identity string
	// Fetch returns the chunk with this index, starting with 0. It is called once
	// for each chunk, from several goroutines concurrently. Its context ends when
	// the chunk is no longer needed.
	Fetch func(ctx context.Context, index int) (Chunk, error)
	// IsZero returns whether a chunk is known to contain only zeros, so that it
	// does not need to be fetched. Such chunks use no memory until the guest
	// writes to them. IsZero can be nil.
	IsZero func(index int) bool
	// Ahead contains the chunks to prefetch, in descending order of priority. They
	// are fetched after those that Kiln specifies. Ahead can be empty.
	Ahead []int
	// Waited is called when the guest waits for a chunk, at most once for each
	// chunk and never concurrently. It must return immediately, and can be nil. It
	// is not called for chunks that were prefetched in time. The best Ahead for
	// the next restore of the same snapshot consists of this Ahead followed by the
	// chunks passed to Waited.
	Waited func(index int)
}

// check verifies the fields.
func (m *Memory) check(vm VM) error {
	switch {
	case m == nil:
		return errors.New("the memory of this snapshot does not exist")
	case m.Size != vm.MemoryBytes:
		return fmt.Errorf("the memory has a size of %d bytes, but the VM has %d bytes", m.Size, vm.MemoryBytes)
	case m.ChunkSize <= 0 || m.ChunkSize%pageSize != 0:
		return fmt.Errorf("the chunk size of %d bytes is not a multiple of %d", m.ChunkSize, pageSize)
	case (m.Size-1)/m.ChunkSize >= maxChunks:
		return fmt.Errorf("the memory has more than %d chunks", maxChunks)
	case len(m.Identity) > maxIdentity || !utf8.ValidString(m.Identity):
		return fmt.Errorf("Memory.Identity is not valid UTF-8 of at most %d bytes", maxIdentity)
	case m.Fetch == nil:
		return errors.New("Memory.Fetch is not set")
	}
	for _, index := range m.Ahead {
		if index < 0 || index >= m.chunks() {
			return fmt.Errorf("Memory.Ahead contains chunk %d, but the memory has %d chunks", index, m.chunks())
		}
	}
	return nil
}

// chunks returns the number of chunks.
func (m *Memory) chunks() int {
	return int((m.Size-1)/m.ChunkSize) + 1
}

// part returns the memory range of consecutive chunks. The last chunk can be
// shorter.
func (m *Memory) part(first, count int) part {
	position := int64(first) * m.ChunkSize
	return part{Position: position, Size: min(int64(count)*m.ChunkSize, m.Size-position)}
}

// chunkRange contains the chunks from first up to, but not including, end.
type chunkRange struct{ first, end int }

// overlapping returns the chunks that overlap a memory range.
func (m *Memory) overlapping(part part) (chunkRange, error) {
	if err := part.check(m.Size); err != nil {
		return chunkRange{}, err
	}
	last := (part.Position + part.Size - 1) / m.ChunkSize
	return chunkRange{first: int(part.Position / m.ChunkSize), end: int(last) + 1}, nil
}

// within returns the chunks that a memory range contains completely.
func (m *Memory) within(part part) (chunkRange, error) {
	if err := part.check(m.Size); err != nil {
		return chunkRange{}, err
	}
	first, end := (part.Position+m.ChunkSize-1)/m.ChunkSize, (part.Position+part.Size)/m.ChunkSize
	if part.Position+part.Size == m.Size {
		end = int64(m.chunks())
	}
	return chunkRange{first: int(first), end: int(end)}, nil
}

// Chunk is the content of a chunk of memory. [File], [Bytes] and [Zeros] create
// chunks.
type Chunk struct {
	contents contents
	file     *os.File
	offset   int64
	release  func()
	data     []byte
}

// contents is the location of the content of a chunk.
type contents int

const (
	// unknown is the value of an uninitialized Chunk. It ensures that an ignored
	// error does not become zeros in a guest.
	unknown contents = iota
	inFile
	inBytes
	onlyZeros
)

// File returns a chunk whose content starts at offset in a file. This is the
// fastest option, because Kiln reads the file directly. The file can be longer
// than the chunk. It must stay open and unchanged until release is called,
// which can be nil.
//
// The VM process can read the whole file, not only the chunk. It receives a
// descriptor for reading, even if the file is also open for writing. In this
// case, the server removes the write permissions of all users except the owner,
// so the file must belong to the user of the server. A process can change the status flags of a descriptor, such as O_DIRECT, for all its
// users. Therefore open the file separately for each VM.
func File(file *os.File, offset int64, release func()) Chunk {
	return Chunk{contents: inFile, file: file, offset: offset, release: release}
}

// Bytes returns a chunk with content from the memory of this program. It
// requires one more copy than [File].
func Bytes(data []byte) Chunk {
	return Chunk{contents: inBytes, data: data}
}

// Zeros returns a chunk that contains only zeros.
func Zeros() Chunk {
	return Chunk{contents: onlyZeros}
}

// done releases the chunk.
func (c Chunk) done() {
	if c.release != nil {
		c.release()
	}
}
