package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"sync"
	"time"

	"github.com/konradasb/kiln/sdk/go"
)

const (
	// maxLogSize is the maximum size of the log of a job.
	maxLogSize = 16 * kiln.MiB

	// maxOutputSize is the maximum size of the files that a job returns.
	maxOutputSize = 256 * kiln.MiB

	// outputTimeLimit is the time limit for the transfer of these files.
	outputTimeLimit = time.Minute
)

// packOutput writes an archive of the directory output to the standard output,
// or nothing if the job has not created this directory.
const packOutput = "test ! -d output || exec tar -cf - output"

// errTimeLimit means that the script of a job took too long.
var errTimeLimit = errors.New("the job exceeded its time limit")

// result is the result of a job.
type result struct {
	Name    string  `json:"name"`
	Passed  bool    `json:"passed"`
	Error   string  `json:"error,omitempty"`
	Seconds float64 `json:"seconds"`
}

// runner runs jobs in clones of the parent VM.
type runner struct {
	parent *parent
	// results is the directory that receives a directory for each job.
	results string
}

// runAll calls run for each job, for at most parallel jobs at the same time. The
// results have the order of the jobs.
func runAll(
	ctx context.Context, jobs []job, parallel int, run func(context.Context, job) result,
) []result {
	results := make([]result, len(jobs))
	places := make(chan struct{}, parallel)
	var running sync.WaitGroup
	for index, each := range jobs {
		places <- struct{}{}
		running.Go(func() {
			defer func() { <-places }()
			results[index] = run(ctx, each)
		})
	}
	running.Wait()
	return results
}

// run runs a job, and stores its log and its output.
func (r runner) run(ctx context.Context, job job) result {
	started := time.Now()
	err := r.runInClone(ctx, job)
	ended := result{Name: job.Name, Passed: err == nil, Seconds: time.Since(started).Seconds()}
	if err != nil {
		ended.Error = err.Error()
	}
	return ended
}

// runInClone runs a job in a VM of its own, which it removes in all cases.
func (r runner) runInClone(ctx context.Context, job job) (err error) {
	if ctx.Err() != nil {
		return context.Cause(ctx)
	}
	directory := filepath.Join(r.results, job.Name)
	if err := os.Mkdir(directory, 0o755); err != nil {
		return err
	}
	vm, err := r.parent.fork(ctx, job.Name)
	if err != nil {
		return fmt.Errorf("cannot create the VM: %w", err)
	}
	defer func() { err = errors.Join(err, vm.remove()) }()
	err = runScript(ctx, vm.agent, job, filepath.Join(directory, "log"))
	if ctx.Err() != nil {
		return context.Cause(ctx)
	}
	// The output of a failed job, such as a test report, is useful too.
	return errors.Join(err, saveOutput(ctx, vm.agent, filepath.Join(directory, "output.tar")))
}

// runScript runs the script of a job, and writes its output to a new file.
func runScript(ctx context.Context, agent *kiln.Agent, job job, path string) error {
	log, err := os.Create(path)
	if err != nil {
		return err
	}
	defer log.Close()
	ctx, cancel := context.WithTimeoutCause(ctx, time.Duration(job.TimeLimit), errTimeLimit)
	defer cancel()
	command := agent.Command("sh", "-ec", job.Script)
	command.Dir = projectDirectory
	command.Stdout, command.Stderr, command.MaxOutput = log, log, maxLogSize
	return errors.Join(command.Run(ctx), log.Close())
}

// saveOutput stores the directory output of the project as an archive.
//
// The guest is not trusted, so the archive is not unpacked: its size is limited
// here, and it can contain links to any path.
func saveOutput(ctx context.Context, agent *kiln.Agent, path string) error {
	archive, err := os.Create(path)
	if err != nil {
		return err
	}
	defer archive.Close()
	ctx, cancel := context.WithTimeout(ctx, outputTimeLimit)
	defer cancel()
	command := agent.Command("sh", "-c", packOutput)
	command.Dir, command.Stdout, command.MaxOutput = projectDirectory, archive, maxOutputSize
	if err := errors.Join(command.Run(ctx), archive.Close()); err != nil {
		// An incomplete archive is of no use.
		return fmt.Errorf("cannot save the output: %w", errors.Join(err, os.Remove(path)))
	}
	if info, err := os.Stat(path); err != nil || info.Size() > 0 {
		return err
	}
	return os.Remove(path)
}

// writeSummary writes the results of all jobs to a new file.
func writeSummary(path string, results []result) error {
	document, err := json.MarshalIndent(results, "", "  ")
	if err != nil {
		return err
	}
	return os.WriteFile(path, append(document, '\n'), 0o644)
}
