package main

import (
	_ "embed"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

// examplePipeline is part of the test program, because a lab host has only the
// program.
//
//go:embed example-project/pipeline.json
var examplePipeline []byte

func TestAPipelineIsRead(t *testing.T) {
	path := filepath.Join(t.TempDir(), "pipeline.json")
	if err := os.WriteFile(path, examplePipeline, 0o600); err != nil {
		t.Fatal(err)
	}
	read, err := readPipeline(path)
	if err != nil {
		t.Fatal(err)
	}
	limits := []time.Duration{time.Minute, defaultTimeLimit}
	for index, each := range read.Jobs {
		if time.Duration(each.TimeLimit) != limits[index] {
			t.Errorf("%s has the time limit %v", each.Name, time.Duration(each.TimeLimit))
		}
	}
}

func TestInvalidPipelinesAreRefused(t *testing.T) {
	for document, want := range map[string]string{
		`{}`:                                "no jobs",
		`{"jobs": [{"name": "../../etc"}]}`: "does not match",
		`{"jobs": [{"name": "a"}, {"name": "a"}]}`:                  "two jobs",
		`{"jobs": [{"name": "a", "time_limit": "-1s"}]}`:            "negative",
		`{"jobs": [{"name": "a", "time_limit": "soon"}]}`:           "invalid duration",
		`{"jobs": [{"name": "a", "image": "docker.io/evil:last"}]}`: "unknown field",
	} {
		path := filepath.Join(t.TempDir(), "pipeline.json")
		if err := os.WriteFile(path, []byte(document), 0o600); err != nil {
			t.Fatal(err)
		}
		if _, err := readPipeline(path); err == nil || !strings.Contains(err.Error(), want) {
			t.Errorf("%s: the error is %v, and not %q", document, err, want)
		}
	}
}
