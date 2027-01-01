//! The vCPUs of a VM, and the processor that the guest sees.

use kiln_cpu_profile::{CpuProfile, ProfileError};
use kiln_units::ByteSize;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::{Step, nearest};
use crate::validation::check_count;
use crate::{MemorySpec, SpecError};

/// The maximum number of vCPUs.
const MAX_VCPUS: u32 = 255;

/// The features of nested virtualization on Intel and on AMD processors.
const NESTED_VIRTUALIZATION: [&str; 2] = ["vmx", "svm"];

/// The size of the guest physical address space that is not memory: the gap for devices, and the
/// alignment of growable memory.
const OTHER_ADDRESSES: ByteSize = ByteSize::from_gib(8);

/// The vCPUs of a VM.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct CpuSpec {
    /// The number of vCPUs. With a `max`, the number can be changed while the VM runs.
    #[schemars(range(min = 1, max = 255))]
    #[schemars(extend("x-kiln-host-resource" = [{ "kind": "vcpu" }]))]
    pub count: u32,
    /// The maximum number of vCPUs while the VM runs. By default, the number is fixed. Each
    /// possible vCPU needs a thread and some memory of the host, even if the guest cannot use it.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = 255))]
    #[schemars(extend("x-kiln-host-resource" = [{ "kind": "vcpu" }]))]
    pub max: Option<u32>,
    /// Whether the guest can use hardware performance counters. They make some boots slower.
    pub performance_counters: bool,
    /// Whether the guest can run VMs itself. This exposes more of the host's kernel to the guest.
    /// Only for x86-64.
    pub nested_virtualization: bool,
    /// Whether the guest has the Hyper-V interface of KVM. Windows requires it for an efficient
    /// clock, and for not failing when the VM was paused. Linux guests do not need it. Only for
    /// x86-64.
    pub hyper_v: bool,
    /// The CPU features of the guest, for guests that move between hosts with different processors.
    /// The default is all features of the host.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<CpuProfile>,
}

impl Default for CpuSpec {
    fn default() -> Self {
        Self {
            count: 1,
            max: None,
            performance_counters: false,
            nested_virtualization: false,
            hyper_v: false,
            profile: None,
        }
    }
}

impl CpuSpec {
    /// Returns the maximum number of vCPUs while the VM runs.
    #[must_use]
    pub fn possible(&self) -> u32 {
        self.max.unwrap_or(self.count)
    }

    /// Returns the settings with a new number of vCPUs.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not support this number.
    pub fn resized(&self, count: u32) -> Result<Self, SpecError> {
        let message = match self.max {
            None if count == self.count => return Ok(self.clone()),
            Some(max) if (1..=max).contains(&count) => {
                return Ok(Self {
                    count,
                    ..self.clone()
                });
            }
            None => format!(
                "{count} is invalid: the number is fixed at {}, because the VM has no `cpu.max`",
                self.count
            ),
            Some(max) => format!("{count} is invalid: must be from 1 to {max}, which is `cpu.max`"),
        };
        let error = SpecError::invalid(message);
        Err(error.within_field("count").within_field("cpu"))
    }

    /// Checks that a hypervisor supports the maximum number of vCPUs. `limit` is its limit for a
    /// VM, which can be lower than that of the spec.
    ///
    /// # Errors
    ///
    /// Fails if the VM has more vCPUs.
    pub fn check_hypervisor_limit(&self, limit: usize) -> Result<(), SpecError> {
        let count = self.possible();
        if usize::try_from(count).is_ok_and(|count| count <= limit) {
            return Ok(());
        }
        let field = if self.max.is_some() { "max" } else { "count" };
        let message =
            format!("{count} is invalid: the hypervisor of this host supports at most {limit}");
        let error = SpecError::invalid(message);
        Err(error.within_field(field).within_field("cpu"))
    }

    /// Checks the vCPUs of a VM with this memory.
    pub(crate) fn check(&self, memory: &MemorySpec) -> Result<(), SpecError> {
        check_count(self.count, MAX_VCPUS).map_err(|error| error.within_field("count"))?;
        if let Some(max) = self.max {
            check_count(max, MAX_VCPUS).map_err(|error| error.within_field("max"))?;
            if max < self.count {
                let message = format!("{max} is invalid: must be at least `count`, {}", self.count);
                return Err(SpecError::invalid(message).within_field("max"));
            }
        }
        let Some(profile) = &self.profile else {
            return Ok(());
        };
        profile
            .check()
            .map_err(|error| error_of_profile(profile, error))
            .and_then(|()| check_addresses(profile, memory))
            .map_err(|error| error.within_field("profile"))?;
        if self.performance_counters && profile.is_exact() {
            let error = SpecError::invalid(
                "performance counters differ between processor models, and are not available \
                 with a `profile` that lists features",
            );
            return Err(error.within_field("performance_counters"));
        }
        self.check_nested_virtualization(profile)
    }

    /// Checks that the profile does not contradict the field `nested_virtualization`, and does not
    /// enable the feature by itself.
    fn check_nested_virtualization(&self, profile: &CpuProfile) -> Result<(), SpecError> {
        let find = |names: &[String]| {
            let mut names = names.iter();
            names.position(|name| NESTED_VIRTUALIZATION.contains(&name.as_str()))
        };
        if let Some(position) = find(&profile.features) {
            let error = SpecError::invalid(format!(
                "`{}` cannot be part of a profile: set `cpu.nested_virtualization` instead",
                profile.features[position]
            ));
            let error = error.within(Step::Entry(position));
            return Err(error.within_field("features").within_field("profile"));
        }
        if !self.nested_virtualization {
            return Ok(());
        }
        let problem = if profile.is_exact() {
            "nested virtualization differs between processor models, and is not available with a \
             `profile` that lists features"
        } else if find(&profile.without).is_some() {
            "the `profile` hides nested virtualization"
        } else {
            return Ok(());
        };
        Err(SpecError::invalid(problem).within_field("nested_virtualization"))
    }
}

/// Checks that the guest physical address space is large enough for the memory.
fn check_addresses(profile: &CpuProfile, memory: &MemorySpec) -> Result<(), SpecError> {
    let Some(bits) = profile.address_bits else {
        return Ok(());
    };
    let most = memory.max.unwrap_or(memory.size).max(memory.size);
    let end = most.checked_add(OTHER_ADDRESSES);
    if end.is_none_or(|end| end.as_u64() > 1 << bits) {
        let error = format!("{bits} address bits are not sufficient for {most} of memory");
        return Err(SpecError::invalid(error).within_field("address_bits"));
    }
    Ok(())
}

/// Converts the error of a profile, and adds the location of the field.
fn error_of_profile(profile: &CpuProfile, error: ProfileError) -> SpecError {
    let message = error.to_string();
    match error {
        ProfileError::UnknownFeature {
            field,
            position,
            name,
        } => {
            let message = match nearest(&name, profile.architecture.feature_names()) {
                Some(nearest) => format!("{message}; did you mean `{nearest}`?"),
                None => message,
            };
            let error = SpecError::invalid(message).within(Step::Entry(position));
            error.within_field(field)
        }
        ProfileError::FeatureOfOtherArchitecture {
            field, position, ..
        } => SpecError::invalid(message)
            .within(Step::Entry(position))
            .within_field(field),
        ProfileError::FieldOfOtherArchitecture { field, .. } => {
            SpecError::invalid(message).within_field(field)
        }
        ProfileError::HidesVulnerability { position, .. } => SpecError::invalid(message)
            .within(Step::Entry(position))
            .within_field("without"),
        ProfileError::OutOfRange { field, .. } => {
            let steps = field.iter().rev();
            steps.fold(SpecError::invalid(message), |error, name| {
                error.within_field(name)
            })
        }
        _ => SpecError::invalid(message).within_field("features"),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::CpuSpec;
    use crate::VmSpec;
    use crate::tests::vm;

    /// Returns the validation error of a spec with these `cpu` fields.
    fn problem_of(cpu: &str) -> Option<String> {
        let toml = format!("memory.max = \"100GiB\"\nboot.kernel = \"vmlinux\"\n[cpu]\n{cpu}");
        let spec = VmSpec::from_toml(&toml).and_then(|spec| spec.validate());
        spec.err()
            .map(|error| format!("{}: {error}", error.pointer()))
    }

    #[test]
    fn an_invalid_profile_has_a_precise_error() {
        for (cpu, expected) in [
            (
                "profile.level = \"x86-64-v5\"",
                "/cpu/profile/level: `cpu.profile.level`: `x86-64-v5` is not one of",
            ),
            (
                "profile.features = [\"sse2\", \"avx521f\"]",
                "/cpu/profile/features/1: `cpu.profile.features[1]`: unknown CPU feature \
                 `avx521f`; did you mean `avx512f`?",
            ),
            (
                "profile.without = [\"rsba\"]",
                "/cpu/profile/without/0: `cpu.profile.without[0]`: `rsba` cannot be hidden",
            ),
            (
                "profile.features = [\"avx2\"]",
                "/cpu/profile/features: `cpu.profile.features`: the CPU feature `avx2` requires",
            ),
            (
                "profile.signature = { family = 6, model = 256, stepping = 0 }",
                "/cpu/profile/signature/model: `cpu.profile.signature.model`: must be from 0",
            ),
            (
                "profile.address_bits = 36",
                "/cpu/profile/address_bits: `cpu.profile.address_bits`: 36 address bits are not \
                 sufficient for 100GiB",
            ),
            (
                "profile.level = \"x86-64-v2\"\nperformance_counters = true",
                "/cpu/performance_counters: `cpu.performance_counters`: performance counters",
            ),
            (
                "profile.level = \"x86-64-v2\"\nnested_virtualization = true",
                "/cpu/nested_virtualization: `cpu.nested_virtualization`: nested virtualization \
                 differs",
            ),
            (
                "profile.without = [\"vmx\", \"svm\"]\nnested_virtualization = true",
                "/cpu/nested_virtualization: `cpu.nested_virtualization`: the `profile` hides",
            ),
            (
                "profile.features = [\"fpu\", \"vmx\"]\nnested_virtualization = true",
                "/cpu/profile/features/1: `cpu.profile.features[1]`: `vmx` cannot be part of a \
                 profile: set `cpu.nested_virtualization`",
            ),
        ] {
            let problem = problem_of(cpu).unwrap();
            assert!(problem.starts_with(expected), "{problem}");
        }
    }

    #[test]
    fn the_memory_and_8_gib_fit_into_the_address_space() {
        for (maximum, is_valid) in [("56GiB", true), ("57GiB", false)] {
            let memory = json!({ "size": "1GiB", "max": maximum });
            let cpu = json!({ "profile": { "address_bits": 36 } });
            let spec = vm(&json!({ "memory": memory, "cpu": cpu }));
            assert_eq!(spec.is_ok(), is_valid, "{maximum}");
        }
    }

    #[test]
    fn a_hypervisor_can_support_fewer_vcpus_than_a_spec() {
        let check = |count, max| {
            let cpu = CpuSpec {
                count,
                max,
                ..CpuSpec::default()
            };
            let checked = cpu.check_hypervisor_limit(64);
            checked.map_err(|error| error.to_string())
        };
        assert_eq!(check(64, None), Ok(()));
        assert_eq!(check(1, Some(64)), Ok(()));
        for (count, max, field) in [(65, None, "count"), (1, Some(65), "max")] {
            let error = check(count, max).unwrap_err();
            let expected = "65 is invalid: the hypervisor of this host supports at most 64";
            assert_eq!(error, format!("`cpu.{field}`: {expected}"));
        }
    }

    #[test]
    fn the_number_of_vcpus_changes_up_to_the_maximum() {
        let cpu = |count, max| CpuSpec {
            count,
            max,
            ..CpuSpec::default()
        };
        assert_eq!(
            (cpu(2, None).possible(), cpu(2, Some(8)).possible()),
            (2, 8)
        );
        assert_eq!(cpu(2, Some(8)).resized(8).unwrap().count, 8);
        assert_eq!(cpu(2, Some(8)).resized(1).unwrap().count, 1);
        assert_eq!(cpu(2, None).resized(2).unwrap().count, 2);
        for (cpu, count, expected) in [
            (
                cpu(2, Some(8)),
                9,
                "`cpu.count`: 9 is invalid: must be from 1 to 8",
            ),
            (
                cpu(2, Some(8)),
                0,
                "`cpu.count`: 0 is invalid: must be from 1 to 8",
            ),
            (
                cpu(2, None),
                3,
                "`cpu.count`: 3 is invalid: the number is fixed at 2",
            ),
        ] {
            let error = cpu.resized(count).unwrap_err().to_string();
            assert!(error.starts_with(expected), "{error}");
        }
        assert_eq!(problem_of("count = 2\nmax = 2"), None);
        for (cpu, expected) in [
            (
                "count = 4\nmax = 2",
                "/cpu/max: `cpu.max`: 2 is invalid: must be at least",
            ),
            ("max = 256", "/cpu/max: `cpu.max`: "),
        ] {
            let problem = problem_of(cpu).unwrap();
            assert!(problem.starts_with(expected), "{problem}");
        }
    }

    #[test]
    fn optional_features_are_available_with_hidden_features() {
        let cpu = "profile.without = [\"avx512f\"]\n\
                   performance_counters = true\nnested_virtualization = true";
        assert_eq!(problem_of(cpu), None);
        assert_eq!(problem_of("profile.address_bits = 39"), None);
    }
}
