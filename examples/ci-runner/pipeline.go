package main

import (
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"regexp"
	"time"
)

// defaultTimeLimit is the time limit for a job without one of its own.
const defaultTimeLimit = 10 * time.Minute

// jobName matches the valid names of jobs. The author of the pipeline chooses
// them, and they become names of files on the host.
var jobName = regexp.MustCompile(`^[a-z0-9][a-z0-9-]{0,31}$`)

// pipeline is the work for one revision of a project.
type pipeline struct {
	// Prepare is a shell script that runs once, before all jobs.
	Prepare string `json:"prepare"`

	// Jobs contains the jobs, which are independent of each other.
	Jobs []job `json:"jobs"`
}

// job is a shell script that runs in a VM of its own.
type job struct {
	// Name is the name of the job and of the directory with its results.
	Name string `json:"name"`

	// Script runs in the directory of the project.
	Script string `json:"script"`

	// TimeLimit is the maximum duration of the script.
	TimeLimit duration `json:"time_limit"`
}

// duration is a duration that JSON represents as a text such as "1m30s".
type duration time.Duration

// UnmarshalText parses the duration.
func (d *duration) UnmarshalText(text []byte) error {
	parsed, err := time.ParseDuration(string(text))
	*d = duration(parsed)
	return err
}

// readPipeline reads and checks the file that describes a pipeline.
func readPipeline(path string) (*pipeline, error) {
	file, err := os.Open(path)
	if err != nil {
		return nil, err
	}
	defer file.Close()
	decoder := json.NewDecoder(file)
	decoder.DisallowUnknownFields()
	var read pipeline
	if err := decoder.Decode(&read); err != nil {
		return nil, fmt.Errorf("%s: %w", path, err)
	}
	if err := read.complete(); err != nil {
		return nil, fmt.Errorf("%s: %w", path, err)
	}
	return &read, nil
}

// complete checks the jobs, and sets the default time limit.
func (p *pipeline) complete() error {
	if len(p.Jobs) == 0 {
		return errors.New("the pipeline has no jobs")
	}
	names := make(map[string]bool)
	for index := range p.Jobs {
		each := &p.Jobs[index]
		switch {
		case !jobName.MatchString(each.Name):
			return fmt.Errorf("the job name %q does not match %s", each.Name, jobName)
		case names[each.Name]:
			return fmt.Errorf("two jobs have the name %q", each.Name)
		case each.TimeLimit < 0:
			return fmt.Errorf("the job %s has a negative time limit", each.Name)
		case each.TimeLimit == 0:
			each.TimeLimit = duration(defaultTimeLimit)
		}
		names[each.Name] = true
	}
	return nil
}
