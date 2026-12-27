// Command reference writes the reference documentation of this module, as one
// Markdown page, to docs/sdk/go.md. Run it after a change of the public API:
//
//	go -C sdk/go run ./internal/reference
//
// A test fails until then. It also fails if a public item has no comment.
package main

import (
	"bytes"
	"errors"
	"fmt"
	"go/ast"
	"go/build"
	"go/doc"
	"go/doc/comment"
	"go/parser"
	"go/printer"
	"go/token"
	"log"
	"os"
	"path"
	"path/filepath"
	"slices"
	"strings"
)

const (
	// module is the import path of the SDK.
	module = "github.com/konradasb/kiln/sdk/go"
	// pagePath is the path of the page, relative to the module.
	pagePath = "../../docs/sdk/go.md"
)

// packages are the directories of the public packages, relative to the module.
var packages = []string{".", "memoryserver", "diskserver"}

func main() {
	log.SetFlags(0)
	page, err := generate(".")
	if err != nil {
		log.Fatal(err)
	}
	if err := os.WriteFile(pagePath, page, 0o644); err != nil {
		log.Fatal(err)
	}
}

// generate returns the page for the module in a directory. It fails if a public
// item has no comment.
func generate(root string) ([]byte, error) {
	var page bytes.Buffer
	page.WriteString(`<!-- Written by sdk/go/internal/reference. Do not edit. -->

# Go SDK reference

All public types and functions of the [Go SDK](../../sdk/go/README.md). The [guide](README.md) shows
the main tasks. On a computer with Go, ` + "`go doc`" + ` prints the same text.

`)
	for _, directory := range packages {
		fmt.Fprintf(&page, "- [Package %s](#package-%[1]s)\n", packageName(directory))
	}
	var missing []error
	for _, directory := range packages {
		section, err := newSection(root, directory)
		if err != nil {
			return nil, err
		}
		section.write()
		page.Write(section.text.Bytes())
		missing = append(missing, section.missing...)
	}
	return page.Bytes(), errors.Join(missing...)
}

// packageName returns the name of the package in a directory.
func packageName(directory string) string {
	if directory == "." {
		return "kiln"
	}
	return directory
}

// section is the part of the page about one package.
type section struct {
	text    bytes.Buffer
	files   *token.FileSet
	pkg     *doc.Package
	printer *comment.Printer
	// missing has an error for each public item without a comment.
	missing []error
}

// newSection parses a package. The files are those of a build for Linux, on
// which VMs run.
func newSection(root, directory string) (*section, error) {
	linux := build.Default
	linux.GOOS, linux.GOARCH, linux.CgoEnabled = "linux", "amd64", false
	source := filepath.Join(root, directory)
	listed, err := linux.ImportDir(source, 0)
	if err != nil {
		return nil, err
	}
	files := token.NewFileSet()
	var parsed []*ast.File
	for _, name := range listed.GoFiles {
		file, err := parser.ParseFile(files, filepath.Join(source, name), nil, parser.ParseComments)
		if err != nil {
			return nil, err
		}
		parsed = append(parsed, file)
	}
	pkg, err := doc.NewFromFiles(files, parsed, path.Join(module, directory))
	if err != nil {
		return nil, err
	}
	s := &section{files: files, pkg: pkg, printer: pkg.Printer()}
	s.printer.HeadingLevel = 3
	s.printer.HeadingID = func(*comment.Heading) string { return "" }
	s.printer.DocLinkURL = s.linkURL
	return s, nil
}

// linkURL returns the target of a link in a comment. The items of this module
// are on this page.
func (s *section) linkURL(link *comment.DocLink) string {
	name := link.Name
	if link.Recv != "" {
		name = link.Recv + "." + name
	}
	for _, one := range s.pkg.Types {
		// A field has no anchor of its own.
		if link.ImportPath == "" && one.Name == link.Recv && slices.Contains(fieldNames(one), link.Name) {
			name = link.Recv
		}
	}
	if link.ImportPath == "" {
		return "#" + s.anchor(name)
	}
	if _, directory, found := strings.Cut(link.ImportPath+"/", module+"/"); found {
		return "#" + packageName(path.Clean("./"+directory)) + "." + name
	}
	return link.DefaultURL("https://pkg.go.dev")
}

// fieldNames returns the names of the public fields of a struct.
func fieldNames(one *doc.Type) []string {
	var names []string
	for _, field := range structFields(one) {
		for _, name := range field.Names {
			names = append(names, name.Name)
		}
	}
	return names
}

// structFields returns the public fields of a type, if it is a struct.
func structFields(one *doc.Type) []*ast.Field {
	for _, spec := range one.Decl.Specs {
		if typed, ok := spec.(*ast.TypeSpec); ok {
			if structure, ok := typed.Type.(*ast.StructType); ok {
				return structure.Fields.List
			}
		}
	}
	return nil
}

// anchor returns the anchor of an item of this package.
func (s *section) anchor(name string) string {
	return s.pkg.Name + "." + name
}

// write writes the section.
func (s *section) write() {
	fmt.Fprintf(&s.text, "\n## Package %s\n\n```go\nimport \"%s\"\n```\n\n", s.pkg.Name, s.pkg.ImportPath)
	s.comment("package "+s.pkg.Name, s.pkg.Doc)
	s.index()
	s.values(s.pkg.Consts)
	s.values(s.pkg.Vars)
	s.functions(s.pkg.Funcs, "###")
	for _, one := range s.pkg.Types {
		s.heading("###", "type "+one.Name, one.Name)
		s.comment(one.Name, one.Doc)
		s.declaration(one.Decl)
		s.fields(one)
		s.values(one.Consts)
		s.values(one.Vars)
		s.functions(one.Funcs, "####")
		s.functions(one.Methods, "####")
	}
}

// index writes a list of the functions and types, with the methods of each type.
func (s *section) index() {
	s.text.WriteString("### Index of package " + s.pkg.Name + "\n\n")
	link := func(name, label string) string {
		return fmt.Sprintf("[`%s`](#%s)", label, s.anchor(name))
	}
	for _, function := range s.pkg.Funcs {
		s.text.WriteString("- " + link(function.Name, function.Name) + "\n")
	}
	for _, one := range s.pkg.Types {
		s.text.WriteString("- " + link(one.Name, one.Name))
		var members []string
		for _, function := range one.Funcs {
			members = append(members, link(function.Name, function.Name))
		}
		for _, method := range one.Methods {
			members = append(members, link(one.Name+"."+method.Name, "."+method.Name))
		}
		if len(members) > 0 {
			s.text.WriteString(": " + strings.Join(members, ", "))
		}
		s.text.WriteString("\n")
	}
	s.text.WriteString("\n")
}

// heading writes a heading with an anchor.
func (s *section) heading(level, title, name string) {
	fmt.Fprintf(&s.text, "<a name=\"%s\"></a>\n%s %s\n\n", s.anchor(name), level, title)
}

// comment writes the comment of an item.
func (s *section) comment(name, text string) {
	if strings.TrimSpace(text) == "" {
		s.missing = append(s.missing, fmt.Errorf("%s: %s has no comment", s.pkg.ImportPath, name))
		return
	}
	parser := s.pkg.Parser()
	parser.LookupSym = s.hasSymbol
	for _, block := range parser.Parse(text).Content {
		if code, ok := block.(*comment.Code); ok {
			fmt.Fprintf(&s.text, "```go\n%s```\n\n", code.Text)
			continue
		}
		s.text.Write(s.printer.Markdown(&comment.Doc{Content: []comment.Block{block}}))
		s.text.WriteString("\n")
	}
}

// hasSymbol returns whether a link in a comment names an item of the package.
// In contrast to go/doc, it also knows the fields of structs.
func (s *section) hasSymbol(receiver, name string) bool {
	if s.pkg.Parser().LookupSym(receiver, name) {
		return true
	}
	return slices.ContainsFunc(s.pkg.Types, func(one *doc.Type) bool {
		return one.Name == receiver && slices.Contains(fieldNames(one), name)
	})
}

// declaration writes a declaration as code, without its own comment.
func (s *section) declaration(node ast.Node) {
	s.text.WriteString("```go\n")
	configuration := printer.Config{Mode: printer.UseSpaces, Tabwidth: 4}
	if err := configuration.Fprint(&s.text, s.files, node); err != nil {
		s.missing = append(s.missing, err)
	}
	s.text.WriteString("\n```\n\n")
}

// values writes groups of constants or variables.
func (s *section) values(groups []*doc.Value) {
	for _, group := range groups {
		for _, name := range group.Names {
			fmt.Fprintf(&s.text, "<a name=\"%s\"></a>", s.anchor(name))
		}
		s.text.WriteString("\n\n")
		if group.Doc != "" {
			s.comment(group.Names[0], group.Doc)
		} else {
			s.specs(group)
		}
		s.declaration(group.Decl)
	}
}

// specs verifies that each value of a group without a common comment has its own.
func (s *section) specs(group *doc.Value) {
	for _, spec := range group.Decl.Specs {
		value, ok := spec.(*ast.ValueSpec)
		if ok && value.Doc == nil && value.Comment == nil {
			s.comment(value.Names[0].Name, "")
		}
	}
}

// fields verifies that each public field of a struct has a comment.
func (s *section) fields(one *doc.Type) {
	for _, field := range structFields(one) {
		if len(field.Names) > 0 && field.Doc == nil && field.Comment == nil {
			s.comment(one.Name+"."+field.Names[0].Name, "")
		}
	}
}

// functions writes functions or methods.
func (s *section) functions(functions []*doc.Func, level string) {
	for _, function := range functions {
		name, title := function.Name, "func "+function.Name
		if function.Recv != "" {
			name = strings.TrimPrefix(function.Recv, "*") + "." + name
			title = fmt.Sprintf("func (%s) %s", strings.ReplaceAll(function.Recv, "*", `\*`), function.Name)
		}
		s.heading(level, title, name)
		s.declaration(function.Decl)
		s.comment(name, function.Doc)
	}
}
