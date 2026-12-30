package kiln

import (
	"bytes"
	"compress/zlib"
	"debug/elf"
	"encoding/binary"
	"errors"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"runtime"
	"sync/atomic"
	"testing"
)

// coreFile returns a small crash dump with a page of memory.
func coreFile() []byte {
	const notesPosition, memoryPosition = 64 + 2*56, 4096
	notes := "OSRELEASE=6.18.53\nPAGESIZE=4096\n"
	header := elf.Header64{
		Type: uint16(elf.ET_CORE), Machine: uint16(elf.EM_X86_64), Version: 1,
		Phoff: 64, Ehsize: 64, Phentsize: 56, Phnum: 2,
	}
	copy(header.Ident[:], "\x7fELF\x02\x01\x01")
	var file bytes.Buffer
	for _, part := range []any{
		header,
		elf.Prog64{Type: uint32(elf.PT_NOTE), Off: notesPosition, Filesz: uint64(len(notes))},
		elf.Prog64{Type: uint32(elf.PT_LOAD), Off: memoryPosition, Filesz: 4096, Memsz: 8192},
		[]byte(notes),
	} {
		_ = binary.Write(&file, binary.LittleEndian, part)
	}
	return append(file.Bytes(), make([]byte, memoryPosition+4096-file.Len())...)
}

func TestACrashDumpGoesToANewFile(t *testing.T) {
	var removed atomic.Bool
	client, requests := fakeKiln(t, func(request fakeRequest) (int, string) {
		io.WriteString(request.files[0], "content")
		if removed.Load() {
			return 404, notFound
		}
		return 201, `{"kernel":"6.18.53"}`
	})
	path := filepath.Join(scratch(t), "web.core")
	dump, err := client.CreateDump(t.Context(), "web", path)
	if err != nil || dump.Kernel != "6.18.53" {
		t.Fatalf("got %+v, %v", dump, err)
	}
	expectJSON(t, requests()[0].body, `{"file":{"fd":0}}`)
	if info, _ := os.Stat(path); info.Mode().Perm() != 0o600 || info.Size() != 7 {
		t.Error(info)
	}
	if _, err := client.CreateDump(t.Context(), "web", path); !errors.Is(err, os.ErrExist) {
		t.Error(err)
	}

	removed.Store(true)
	path += "2"
	if _, err := client.CreateDump(t.Context(), "web", path); !errors.Is(err, ErrVMNotFound) {
		t.Error(err)
	}
	if _, err := os.Stat(path); !errors.Is(err, os.ErrNotExist) {
		t.Error(err)
	}
}

func TestADumpOfARemoteVMIsStoredOnThisHost(t *testing.T) {
	complete := coreFile()
	for _, content := range [][]byte{complete, complete[:len(complete)-1], complete[:100], nil} {
		client := remoteClient(t, func(w http.ResponseWriter, r *http.Request) {
			body, _ := io.ReadAll(r.Body)
			expectJSON(t, string(body), `{"stream":{}}`)
			w.Write(content)
		})
		path := filepath.Join(t.TempDir(), "web.core")
		dump, err := client.CreateDump(t.Context(), "web", path)
		stored, _ := os.ReadFile(path)
		if len(content) == len(complete) {
			if err != nil || dump.Kernel != "6.18.53" || !bytes.Equal(stored, complete) {
				t.Errorf("got %+v, %v", dump, err)
			}
		} else if !errors.Is(err, ErrInvalidResponse) || stored != nil {
			t.Errorf("%d bytes: got %d bytes, %v", len(content), len(stored), err)
		}
	}
}

// countingReader counts the bytes that are read from a file.
type countingReader struct {
	*bytes.Reader
	count int64
}

func (r *countingReader) ReadAt(data []byte, position int64) (int, error) {
	count, err := r.Reader.ReadAt(data, position)
	r.count += int64(count)
	return count, err
}

func TestTheNotesOfADumpAreReadOnce(t *testing.T) {
	const segments, size = 1000, 1 << 20
	header := elf.Header64{
		Type: uint16(elf.ET_CORE), Machine: uint16(elf.EM_X86_64), Version: 1,
		Phoff: 64, Ehsize: 64, Phentsize: 56, Phnum: segments,
	}
	copy(header.Ident[:], "\x7fELF\x02\x01\x01")
	var content bytes.Buffer
	_ = binary.Write(&content, binary.LittleEndian, header)
	for range segments {
		_ = binary.Write(&content, binary.LittleEndian, elf.Prog64{Type: uint32(elf.PT_NOTE), Filesz: size})
	}
	content.Write(make([]byte, size-content.Len()))
	file := &countingReader{Reader: bytes.NewReader(content.Bytes())}
	if _, err := readDump(file, size); err != nil {
		t.Fatal(err)
	}
	if file.count > 20*size {
		t.Errorf("%d bytes were read from a file of %d bytes", file.count, size)
	}
}

func TestTheSectionsOfADumpAreNotRead(t *testing.T) {
	const size = 64 << 20
	var compressed bytes.Buffer
	writer := zlib.NewWriter(&compressed)
	_, _ = writer.Write(make([]byte, size))
	_ = writer.Close()
	content := coreFile()
	// The package debug/elf decompresses the names of the sections, which need 64 MiB.
	namesPosition := uint64(len(content))
	names := elf.Section64{
		Type: uint32(elf.SHT_STRTAB), Flags: uint64(elf.SHF_COMPRESSED), Off: namesPosition,
		Size: uint64(compressed.Len()) + 24,
	}
	header := elf.Chdr64{Type: uint32(elf.COMPRESS_ZLIB), Size: size, Addralign: 1}
	for _, part := range []any{header, compressed.Bytes(), names, names} {
		content, _ = binary.Append(content, binary.LittleEndian, part)
	}
	binary.LittleEndian.PutUint64(content[40:], namesPosition+names.Size)
	copy(content[58:], []byte{64, 0, 2, 0, 1, 0})
	// The memory of the guest extends to the end of the file.
	binary.LittleEndian.PutUint64(content[64+56+32:], uint64(len(content)-4096))

	var before, after runtime.MemStats
	runtime.ReadMemStats(&before)
	dump, err := readDump(bytes.NewReader(content), int64(len(content)))
	runtime.ReadMemStats(&after)
	if err != nil || dump.Kernel != "6.18.53" {
		t.Errorf("got %+v, %v", dump, err)
	}
	if used := after.TotalAlloc - before.TotalAlloc; used > size/16 {
		t.Errorf("a dump of %d bytes used %d bytes of memory", len(content), used)
	}
}

func TestADumpEndsWithTheConnection(t *testing.T) {
	client := remoteClient(t, func(w http.ResponseWriter, r *http.Request) {
		// The server closes the connection, because the content is shorter.
		w.Header().Set("Content-Length", "8192")
		w.Write(coreFile()[:100])
	})
	path := filepath.Join(t.TempDir(), "web.core")
	if _, err := client.CreateDump(t.Context(), "web", path); !errors.Is(err, ErrInterrupted) {
		t.Error(err)
	}
	if _, err := os.Stat(path); !errors.Is(err, os.ErrNotExist) {
		t.Error(err)
	}
}
