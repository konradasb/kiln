package kiln

// CPUProfile limits the CPU features of a guest, so that it can move between
// hosts with different CPU models. With Level or Features, the guest has only
// these features. Without both, the guest has those of the host.
//
// The command `kiln cpu common` prints a profile for several hosts.
type CPUProfile struct {
	// Architecture is the architecture of the hosts. The default is CPUX86_64.
	Architecture CPUArchitecture `json:"architecture,omitempty"`

	// Level is an x86-64 microarchitecture level. The guest also has the
	// vulnerability mitigations of the host.
	Level CPULevel `json:"level,omitempty"`

	// Features are additional features, by their Linux names, such as aes. The
	// host must support all of them.
	Features []string `json:"features,omitempty"`

	// Without contains features to hide from the guest, together with all features
	// that depend on them.
	Without []string `json:"without,omitempty"`

	// Vendor is the required CPU vendor of an x86-64 host. The default is any
	// vendor.
	Vendor CPUVendor `json:"vendor,omitempty"`

	// Signature is the CPU model that the guest sees, on x86-64. The default is
	// that of the host.
	Signature *CPUSignature `json:"signature,omitempty"`

	// MIDR is the required CPU model of an aarch64 host: the value of MIDR_EL1 in
	// hexadecimal notation, such as 0x413fd0c1. The default is any model.
	MIDR string `json:"midr,omitempty"`

	// AddressBits is the width of physical addresses. The default is that of the
	// host.
	AddressBits int `json:"address_bits,omitempty"`
}

// CPUSignature is a CPU model, with the numbers that lscpu prints.
type CPUSignature struct {
	// Family is the family.
	Family int `json:"family"`

	// Model is the model within the family.
	Model int `json:"model"`

	// Stepping is the revision of the model.
	Stepping int `json:"stepping"`
}

// CPUArchitecture is a processor architecture.
type CPUArchitecture string

// The processor architectures.
const (
	// CPUX86_64 is the 64-bit architecture of Intel and AMD.
	CPUX86_64 CPUArchitecture = "x86-64"
	// CPUAArch64 is the 64-bit architecture of Arm.
	CPUAArch64 CPUArchitecture = "aarch64"
)

// CPULevel is an x86-64 microarchitecture level.
type CPULevel string

// The microarchitecture levels.
const (
	// CPULevelV2 includes SSE4.2 and POPCNT, which CPUs have since about 2009.
	CPULevelV2 CPULevel = "x86-64-v2"
	// CPULevelV3 includes AVX2, BMI and FMA: Intel since Haswell, AMD since Zen.
	CPULevelV3 CPULevel = "x86-64-v3"
	// CPULevelV4 includes AVX-512: Intel servers since Skylake, AMD since Zen 4.
	CPULevelV4 CPULevel = "x86-64-v4"
)

// CPUVendor is a CPU vendor.
type CPUVendor string

// The CPU vendors.
const (
	// IntelCPU is Intel.
	IntelCPU CPUVendor = "intel"
	// AMDCPU is AMD or Hygon.
	AMDCPU CPUVendor = "amd"
)
