package main

import (
	"bytes"
	"fmt"
	"os"
	"path/filepath"
	"regexp"
	"testing"
)

func TestReferenceIsUpToDate(t *testing.T) {
	root := filepath.Join("..", "..")
	page, err := generate(root)
	if err != nil {
		t.Fatal(err)
	}
	written, err := os.ReadFile(filepath.Join(root, pagePath))
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(page, written) {
		t.Error("docs/sdk/go.md is out of date: run cargo xtask generate-sdk-reference")
	}
}

func TestEachLinkHasATarget(t *testing.T) {
	page, err := generate(filepath.Join("..", ".."))
	if err != nil {
		t.Fatal(err)
	}
	for _, link := range regexp.MustCompile(`\]\(#([^)]+\.[^)]+)\)`).FindAllSubmatch(page, -1) {
		if !bytes.Contains(page, fmt.Appendf(nil, `<a name="%s"></a>`, link[1])) {
			t.Errorf("nothing has the anchor %s", link[1])
		}
	}
}
