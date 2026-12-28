package kiln

import (
	"encoding/json"
	"go/ast"
	"go/parser"
	"go/token"
	"maps"
	"os"
	"reflect"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"testing"
)

// goTypes contains the type for each object schema of the API.
var goTypes = map[string]any{
	"AddDisk":             addDisk{},
	"AddNetwork":          addNetwork{},
	"AddPmem":             addPmem{},
	"AddVhostUser":        addVhostUser{},
	"AddShare":            addShare{},
	"AddHostDevice":       addHostDevice{},
	"UseMergedLayer":      useMergedLayer{},
	"MergeUnlistedLayers": mergeUnlistedLayers{},
	"LayerCounts":         LayerCounts{},
	"OverlayFiles":        overlayFiles{},
	"BalloonOverrides":    BalloonOverrides{},
	"BalloonSpec":         Balloon{},
	"BalloonStatus":       BalloonStatus{},
	"ReclaimedMemory":     reclaimedMemory{},
	"BootOverrides":       BootOverrides{},
	"CpuProfile":          CPUProfile{},
	"CpuSignature":        CPUSignature{},
	"CpuSpec":             CPU{},
	"CpuUpdate":           CPUUpdate{},
	"CreateForks":         createForks{},
	"CreateDump":          createDump{},
	"StreamedDump":        streamedDump{},
	"Dump":                Dump{},
	"CreateSnapshot":      createSnapshot{},
	"StreamedSnapshot":    streamedSnapshot{},
	"CreateVm":            createVM{},
	"DeadlineSpec":        Deadline{},
	"DiskOverrides":       DiskOverrides{},
	"DiskServerSpec":      DiskServer{},
	"DiskSpec":            Disk{},
	"DiskUpdate":          DiskUpdate{},
	"Event":               Event{},
	"ForkedChild":         forkedChild{},
	"Forks":               forks{},
	"GuestMemoryUse":      GuestMemoryUse{},
	"HostProcess":         HostProcess{},
	"Incremental":         incremental{},
	"IoOverrides":         IO{},
	"IoSpec":              IO{},
	"LayerServerSpec":     LayerServer{},
	"LifecycleOverrides":  LifecycleOverrides{},
	"LifecycleSpec":       Lifecycle{},
	"LifecycleUpdate":     LifecycleUpdate{},
	"MemoryOverrides":     MemoryOverrides{},
	"MemorySpec":          Memory{},
	"MemoryUpdate":        MemoryUpdate{},
	"NetworkOverrides":    NetworkOverrides{},
	"NetworkSpec":         Network{},
	"NetworkUpdate":       NetworkUpdate{},
	"ShareOverrides":      ShareOverrides{},
	"ShareSpec":           Share{},
	"PmemOverrides":       PmemOverrides{},
	"PmemSpec":            Pmem{},
	"PmemUpdate":          PmemUpdate{},
	"HostDeviceSpec":      HostDevice{},
	"VhostUserOverrides":  VhostUserOverrides{},
	"VhostUserSpec":       VhostUser{},
	"SerialUpdate":        SerialUpdate{},
	"NewChild":            newChild{},
	"NewNetwork":          newNetwork{},
	"NewOverlay":          sentOverlay{},
	"NewVsock":            newVsock{},
	"PassedFile":          passedFile{},
	"Problem":             Error{},
	"RateLimitSpec":       RateLimit{},
	"RecordWorkingSet":    recordWorkingSet{},
	"MigrateVm":           migrateVM{},
	"ReceiveVm":           receiveVM{},
	"SavedMemory":         savedMemory{},
	"SavedVm":             savedVM{},
	"SerialOverrides":     Serial{},
	"SerialSpec":          Serial{},
	"Snapshot":            Snapshot{},
	"SnapshotFormats":     SnapshotFormats{},
	"SpecOverrides":       Overrides{},
	"Stop":                Stop{},
	"UpdateVm":            Update{},
	"Version":             Version{},
	"Vm":                  VM{},
	"VmCpu":               VMCPU{},
	"VmDeadline":          VMDeadline{},
	"VmDisk":              VMDisk{},
	"VmList":              vmList{},
	"VmMemory":            VMMemory{},
	"VmSpec":              Spec{},
	"VsockOverrides":      VsockOverrides{},
	"VsockSpec":           Vsock{},
	"WorkingSet":          WorkingSet{},
}

// goEnums contains the type for each schema with a fixed set of strings.
// Schemas without a type are options of functions.
var goEnums = map[string]string{
	"CpuArchitecture": "CPUArchitecture",
	"CpuLevel":        "CPULevel",
	"CpuVendor":       "CPUVendor",
	"DeadlineAction":  "DeadlineAction",
	"DiskFormat":      "DiskFormat",
	"OnDiskTimeout":   "OnDiskTimeout",
	"HugePages":       "HugePages",
	"MemoryLoad":      "",
	"MemoryState":     "MemoryState",
	"MemorySource":    "",
	"NetworkBackend":  "NetworkBackend",
	"OnPanic":         "OnPanic",
	"OnReboot":        "OnReboot",
	"OnStop":          "OnStop",
	"SavedClock":      "",
	"SerialOutput":    "SerialOutput",
	"StopReason":      "StopReason",
	"VhostUserType":   "VhostUserType",
	"VmState":         "State",
}

// schema is the part of a schema that these tests check.
type schema struct {
	Const      string            `json:"const"`
	Properties map[string]schema `json:"properties"`
	OneOf      []schema          `json:"oneOf"`
}

// words returns the permitted strings of a schema, if it is a fixed set.
func (s schema) words() []string {
	var words []string
	for _, one := range s.OneOf {
		if one.Const != "" {
			words = append(words, one.Const)
		}
	}
	return words
}

func readSchemas(t *testing.T) map[string]schema {
	t.Helper()
	var document struct {
		Components struct {
			Schemas map[string]schema `json:"schemas"`
		} `json:"components"`
	}
	if err := json.Unmarshal([]byte(readDocumentation(t, "openapi.json")), &document); err != nil {
		t.Fatal(err)
	}
	return document.Components.Schemas
}

func readDocumentation(t *testing.T, name string) string {
	t.Helper()
	text, err := os.ReadFile("../../docs/" + name)
	if err != nil {
		t.Fatal(err)
	}
	return string(text)
}

// constants returns the values of all constants of a type in this package.
func constants(t *testing.T, typeName string) []string {
	t.Helper()
	var values []string
	paths, err := os.ReadDir(".")
	if err != nil {
		t.Fatal(err)
	}
	for _, path := range paths {
		if !strings.HasSuffix(path.Name(), ".go") || strings.HasSuffix(path.Name(), "_test.go") {
			continue
		}
		file, err := parser.ParseFile(token.NewFileSet(), path.Name(), nil, 0)
		if err != nil {
			t.Fatal(err)
		}
		ast.Inspect(file, func(node ast.Node) bool {
			spec, isValue := node.(*ast.ValueSpec)
			if !isValue {
				return true
			}
			if name, isName := spec.Type.(*ast.Ident); isName && name.Name == typeName {
				for _, value := range spec.Values {
					if literal, isLiteral := value.(*ast.BasicLit); isLiteral {
						text, _ := strconv.Unquote(literal.Value)
						values = append(values, text)
					}
				}
			}
			return true
		})
	}
	return values
}

func expectSame(t *testing.T, what string, got, want []string) {
	t.Helper()
	slices.Sort(got)
	slices.Sort(want)
	if !slices.Equal(got, want) {
		t.Errorf("%s:\n got %q\nwant %q", what, got, want)
	}
}

func TestTypesHaveTheFieldsOfTheAPI(t *testing.T) {
	schemas := readSchemas(t)
	for name, schema := range schemas {
		if schema.words() != nil {
			continue
		}
		value, isKnown := goTypes[name]
		if !isKnown {
			t.Errorf("the schema %s has no type", name)
			continue
		}
		wanted := maps.Clone(schema.Properties)
		if wanted == nil {
			wanted = make(map[string]property)
		}
		for _, one := range schema.OneOf {
			maps.Copy(wanted, one.Properties)
		}
		var fields []string
		for _, field := range reflect.VisibleFields(reflect.TypeOf(value)) {
			if field.IsExported() {
				tag, _, _ := strings.Cut(field.Tag.Get("json"), ",")
				fields = append(fields, tag)
			}
		}
		expectSame(t, name, fields, slices.Collect(maps.Keys(wanted)))
	}
	for name := range goTypes {
		if _, exists := schemas[name]; !exists {
			t.Errorf("the schema %s no longer exists", name)
		}
	}
}

// property is the schema of a field.
type property = schema

func TestConstantsAreTheWordsOfTheAPI(t *testing.T) {
	schemas := readSchemas(t)
	for name, schema := range schemas {
		words := schema.words()
		if words == nil {
			continue
		}
		typeName, isKnown := goEnums[name]
		if !isKnown {
			t.Errorf("the schema %s has no type", name)
		}
		if typeName != "" {
			expectSame(t, name, constants(t, typeName), words)
		}
	}
	var events []string
	for _, event := range schemas["Event"].OneOf {
		events = append(events, event.Properties["type"].Const)
	}
	expectSame(t, "Event", constants(t, "EventType"), events)
}

func TestEveryCodeAndFeatureHasAConstant(t *testing.T) {
	first := func(text, pattern string) []string {
		var found []string
		for _, match := range regexp.MustCompile(pattern).FindAllStringSubmatch(text, -1) {
			found = append(found, match[1])
		}
		if len(found) == 0 {
			t.Errorf("the documentation has no match for %s", pattern)
		}
		return found
	}
	codes := first(readDocumentation(t, "errors.md"), `(?m)^#+ (KILN-E\d+)`)
	expectSame(t, "codes", constants(t, "ErrorCode"), codes)

	_, table, _ := strings.Cut(readDocumentation(t, "INTERFACE.md"), "#### Features")
	table, _, _ = strings.Cut(table, "\n## ")
	features := first(table, "(?m)^\\| `([a-z.-]+)` \\|")
	expectSame(t, "features", constants(t, "Feature"), features)
}
