package main

import (
	"archive/tar"
	"context"
	"encoding/json"
	"errors"
	"io"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/konradasb/kiln/sdk/go"
)

// startAgent is the script of the init process. The test guest does not start
// the agent itself, and has no link for tar.
const startAgent = "busybox mount -t devtmpfs none /dev; busybox mount -t proc none /proc; " +
	"busybox mount -t sysfs none /sys; busybox mount -t tmpfs none /tmp; " +
	"busybox ln -s busybox /bin/tar; exec kiln-agent"

// labMachine describes a VM with the guest that "cargo xtask test" installs on a
// lab host. Elsewhere, it skips the test.
func labMachine(t *testing.T) machine {
	lab := os.Getenv("KILN_LAB_DIRECTORY")
	if lab == "" {
		t.Skip("needs a lab host")
	}
	kernel, image := "guest/vmlinux-x86_64", "guest/rootfs-x86_64.ext4"
	if runtime.GOARCH == "arm64" {
		kernel, image = "guest/Image-aarch64", "guest/rootfs-aarch64.ext4"
	}
	return machine{
		Kiln:            filepath.Join(lab, "programs/kiln"),
		Kernel:          filepath.Join(lab, kernel),
		Image:           filepath.Join(lab, image),
		KernelArguments: `rw init=/bin/sh -- -c "` + startAgent + `"`,
		CPUs:            1,
		Memory:          128 * kiln.MiB,
	}
}

// MarshalText writes a duration in the format that UnmarshalText reads.
func (d duration) MarshalText() ([]byte, error) {
	return []byte(time.Duration(d).String()), nil
}

// runInLab runs a pipeline with real guests, and returns its results. The
// directory receives the project and the directory results.
func runInLab(
	ctx context.Context, t *testing.T, directory string, machine machine, pipeline pipeline,
	parallel int,
) (map[string]result, error) {
	t.Helper()
	project := filepath.Join(directory, "project")
	document, err := json.Marshal(pipeline)
	if err != nil {
		t.Fatal(err)
	}
	if err := errors.Join(
		os.Mkdir(project, 0o755),
		os.WriteFile(filepath.Join(project, "pipeline.json"), document, 0o644),
		os.WriteFile(filepath.Join(project, "source"), []byte("the source\n"), 0o644),
	); err != nil {
		t.Fatal(err)
	}
	results := filepath.Join(directory, "results")
	runErr := runPipeline(ctx, options{
		machine: machine, project: project, results: results, parallel: parallel,
	}, io.Discard)

	summary, err := os.ReadFile(filepath.Join(results, "summary.json"))
	if err != nil {
		t.Fatal(errors.Join(runErr, err))
	}
	var list []result
	if err := json.Unmarshal(summary, &list); err != nil {
		t.Fatal(err)
	}
	byName := make(map[string]result)
	for _, each := range list {
		byName[each.Name] = each
	}
	return byName, runErr
}

func TestJobsRunInClones(t *testing.T) {
	jobs := []job{
		{Name: "output", Script: "cat prepared; mkdir output; cat source >output/copy"},
		{Name: "failure", Script: "echo before; false; echo after"},
		{Name: "endless", Script: "sleep 60", TimeLimit: duration(time.Second)},
		{Name: "flood", Script: "while true; do echo endless; done"},
		{Name: "shutdown", Script: "echo o >/proc/sysrq-trigger; sleep 60"},
		{Name: "no-network", Script: "test \"$(ls /sys/class/net)\" = lo"},
	}
	// Every clone sees the prepared project, and not the changes of the others.
	for _, name := range strings.Fields("a b c d e f g h i j k l") {
		jobs = append(jobs, job{Name: name, Script: "test ! -e mark; touch mark; cat prepared"})
	}
	directory := t.TempDir()
	results, err := runInLab(t.Context(), t, directory, labMachine(t), pipeline{
		Prepare: "echo prepared >prepared", Jobs: jobs,
	}, 4)
	if !errors.Is(err, errJobsFailed) {
		t.Errorf("the pipeline ended with %v", err)
	}
	for name, want := range map[string]string{
		"failure":  "exit status 1",
		"endless":  errTimeLimit.Error(),
		"flood":    kiln.ErrGuestDataTooLarge.Error(),
		"shutdown": "kiln",
	} {
		if got := results[name]; got.Passed || !strings.Contains(got.Error, want) {
			t.Errorf("%s: %v", name, got)
		}
		delete(results, name)
	}
	for _, result := range results {
		if !result.Passed {
			t.Error(result)
		}
	}
	expectFile(t, filepath.Join(directory, "results/output/log"), "prepared\n")
	expectFile(t, filepath.Join(directory, "results/failure/log"), "before\n")
	expectArchive(t, filepath.Join(directory, "results/output/output.tar"), "output/copy", "the source\n")
	expectNoVMs(t)
}

func TestJobsHaveNetworksOfTheirOwn(t *testing.T) {
	machine := labMachine(t)
	machine.Reach = []string{"dns"}
	results, err := runInLab(t.Context(), t, t.TempDir(), machine, pipeline{Jobs: []job{
		{Name: "first", Script: "cat /sys/class/net/eth0/address"},
		{Name: "second", Script: "cat /sys/class/net/eth0/address"},
	}}, 2)
	if err != nil {
		t.Errorf("the pipeline ended with %v: %v", err, results)
	}
	expectNoVMs(t)
}

func TestAnInterruptEndsAllVMs(t *testing.T) {
	machine, directory := labMachine(t), t.TempDir()
	ctx, interrupt := context.WithCancel(t.Context())
	go func() {
		defer interrupt()
		for ctx.Err() == nil {
			if _, err := os.Stat(filepath.Join(directory, "results/running/log")); err == nil {
				return
			}
			time.Sleep(10 * time.Millisecond)
		}
	}()
	results, err := runInLab(ctx, t, directory, machine, pipeline{Jobs: []job{
		{Name: "running", Script: "sleep 60"}, {Name: "waiting", Script: "sleep 60"},
	}}, 1)
	if !errors.Is(err, errJobsFailed) || results["running"].Passed || results["waiting"].Passed {
		t.Errorf("the pipeline ended with %v: %v", err, results)
	}
	expectNoVMs(t)
}

// expectFile fails the test if a file has another content.
func expectFile(t *testing.T, path, want string) {
	t.Helper()
	if got, err := os.ReadFile(path); err != nil || string(got) != want {
		t.Errorf("%s contains %q (%v), and not %q", path, got, err, want)
	}
}

// expectArchive fails the test if an archive has no file with this content.
func expectArchive(t *testing.T, path, name, want string) {
	t.Helper()
	file, err := os.Open(path)
	if err != nil {
		t.Error(err)
		return
	}
	defer file.Close()
	for archive := tar.NewReader(file); ; {
		header, err := archive.Next()
		if err != nil {
			t.Errorf("%s has no %s: %v", path, name, err)
			return
		}
		if header.Name != name {
			continue
		}
		if got, err := io.ReadAll(archive); err != nil || string(got) != want {
			t.Errorf("%s contains %q (%v), and not %q", name, got, err, want)
		}
		return
	}
}

// expectNoVMs fails the test if a VM of the runner still exists.
func expectNoVMs(t *testing.T) {
	t.Helper()
	remaining := func() []string {
		var found []string
		processes, _ := filepath.Glob("/proc/[0-9]*/cmdline")
		for _, process := range processes {
			command, _ := os.ReadFile(process)
			if strings.Contains(string(command), "/ci-runner-") {
				found = append(found, process)
			}
		}
		return found
	}
	deadline := time.Now().Add(10 * time.Second)
	for len(remaining()) > 0 && time.Now().Before(deadline) {
		time.Sleep(10 * time.Millisecond)
	}
	if left := remaining(); len(left) > 0 {
		t.Errorf("VMs remain: %v", left)
	}
}
