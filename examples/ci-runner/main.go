// Command ci-runner runs the jobs of a CI pipeline in VMs. It prepares one VM
// with the project and its dependencies, and runs each job in a clone.
package main

import (
	"context"
	"errors"
	"flag"
	"fmt"
	"io"
	"os"
	"os/signal"
	"path/filepath"
	"strings"
	"syscall"
	"unicode"

	"github.com/konradasb/kiln/sdk/go"
)

// errJobsFailed means that the runner worked, but not all jobs passed.
var errJobsFailed = errors.New("some jobs failed")

// options contains the options of the command line.
type options struct {
	machine  machine
	project  string
	results  string
	parallel int
}

func main() {
	chosen, err := parseOptions(os.Args[1:])
	if errors.Is(err, flag.ErrHelp) {
		return
	}
	if err != nil {
		os.Exit(2)
	}
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()
	if err := runPipeline(ctx, chosen, os.Stdout); err != nil {
		fmt.Fprintln(os.Stderr, "ci-runner:", printable(err.Error()))
		stop()
		os.Exit(1)
	}
}

// parseOptions parses the arguments, and reports invalid ones on the standard
// error.
func parseOptions(arguments []string) (options, error) {
	var chosen options
	var memory int64
	var reach string
	flags := flag.NewFlagSet("ci-runner", flag.ContinueOnError)
	flags.StringVar(&chosen.machine.Kiln, "kiln", "kiln", "the program kiln")
	flags.StringVar(&chosen.machine.Kernel, "kernel", "", "the guest kernel")
	flags.StringVar(&chosen.machine.Image, "image", "", "the root file system, with kiln-agent")
	flags.IntVar(&chosen.machine.CPUs, "cpus", 1, "the number of vCPUs of each VM")
	flags.Int64Var(&memory, "memory", 512, "the memory of each VM in MiB")
	flags.StringVar(&reach, "reach", "",
		"the destinations that the guests may reach, separated by commas (default: no network)")
	flags.StringVar(&chosen.project, "project", "", "the directory with the project and pipeline.json")
	flags.StringVar(&chosen.results, "results", "results", "the directory for the results, which must not exist")
	flags.IntVar(&chosen.parallel, "parallel", 2, "the number of jobs at the same time")
	if err := flags.Parse(arguments); err != nil {
		return options{}, err
	}
	chosen.machine.Memory = kiln.ByteSize(memory) * kiln.MiB
	if reach != "" {
		chosen.machine.Reach = strings.Split(reach, ",")
	}
	if chosen.machine.Kernel == "" || chosen.machine.Image == "" || chosen.project == "" ||
		chosen.parallel < 1 || flags.NArg() > 0 {
		flags.Usage()
		return options{}, errors.New("invalid arguments")
	}
	var errs [3]error
	chosen.machine.Kernel, errs[0] = filepath.Abs(chosen.machine.Kernel)
	chosen.machine.Image, errs[1] = filepath.Abs(chosen.machine.Image)
	chosen.project, errs[2] = filepath.Abs(chosen.project)
	return chosen, errors.Join(errs[:]...)
}

// runPipeline prepares the parent VM, runs all jobs, and removes all VMs. The
// progress is written to output.
func runPipeline(ctx context.Context, options options, output io.Writer) (err error) {
	pipeline, err := readPipeline(filepath.Join(options.project, "pipeline.json"))
	if err != nil {
		return err
	}
	if err := os.Mkdir(options.results, 0o755); err != nil {
		return err
	}
	log, err := os.Create(filepath.Join(options.results, "prepare.log"))
	if err != nil {
		return err
	}
	defer log.Close()
	parent, err := startParent(ctx, options.machine, options.project, pipeline.Prepare, log)
	if err != nil {
		return err
	}
	defer func() { err = errors.Join(err, parent.close()) }()

	runner := runner{parent: parent, results: options.results}
	results := runAll(ctx, pipeline.Jobs, options.parallel, runner.run)
	if err := writeSummary(filepath.Join(options.results, "summary.json"), results); err != nil {
		return err
	}
	for _, result := range results {
		if !result.Passed {
			err = errJobsFailed
		}
		fmt.Fprintln(output, result)
	}
	return err
}

// String returns a line for the terminal.
func (r result) String() string {
	if r.Passed {
		return fmt.Sprintf("passed %s (%.1f s)", r.Name, r.Seconds)
	}
	return fmt.Sprintf("failed %s (%.1f s): %s", r.Name, r.Seconds, printable(r.Error))
}

// printable replaces control characters. An error can contain a message of the
// guest, which could otherwise control the terminal.
func printable(text string) string {
	return strings.Map(func(letter rune) rune {
		if unicode.IsPrint(letter) {
			return letter
		}
		return ' '
	}, text)
}
