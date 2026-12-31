//! Changes of a running VM, and the state of its balloon.

use std::fmt::Display;

use kiln_api::{
    BalloonStatus, DiskUpdate, GuestMemoryUse, LifecycleUpdate, NetworkUpdate, PmemUpdate, Problem,
    ReclaimedMemory, SerialUpdate, UpdateVm,
};
use kiln_error_codes::ErrorCode;
use kiln_spec::{DeadlineSpec, RateLimitSpec, pointer_step};
use kiln_vmm::{
    GuestResourceError, GuestStatistics, LimitError, Limited, MachineError, MetadataError,
    NewSizes, Vm,
};

use crate::failure::Failure;

/// Applies the changes of a client to a VM.
pub(super) fn update(vm: &mut Vm, update: UpdateVm) -> Result<(), Box<Problem>> {
    // The destructuring makes every new field a compile error until it is handled.
    let UpdateVm {
        cpu,
        memory,
        balloon,
        disks,
        pmem,
        networks,
        serial,
        lifecycle,
        rate_limits,
        metadata,
    } = update;
    vm.check_settings_can_change().map_err(Failure::from)?;
    let sizes = NewSizes {
        vcpus: cpu.and_then(|cpu| cpu.count),
        memory: memory.and_then(|memory| memory.size),
        balloon: balloon.and_then(|balloon| balloon.size),
    };
    // A stopped VM has no sizes, but can have a deadline.
    if sizes != NewSizes::default() {
        vm.resize(sizes).map_err(problem)?;
    }
    for (name, limit) in rate_limits {
        let pointer = Pointer::new(["rate_limits", &name]);
        change_limit(vm, &Limited::Group(name), Some(limit), pointer)?;
    }
    if let Some(SerialUpdate { rate_limit }) = serial {
        let pointer = Pointer::new(["serial", "rate_limit"]);
        change_limit(vm, &Limited::Console, rate_limit, pointer)?;
    }
    for (id, update) in disks {
        update_disk(vm, &id, update)?;
    }
    for (id, PmemUpdate { rate_limit }) in pmem {
        let pointer = Pointer::new(["pmem", &id, "rate_limit"]);
        change_limit(vm, &Limited::Pmem(id), rate_limit, pointer)?;
    }
    for (id, update) in networks {
        update_network(vm, &id, update)?;
    }
    metadata
        .map_or(Ok(()), |metadata| vm.replace_metadata(metadata))
        .map_err(|error| match error {
            MetadataError::Invalid(error) => Box::new(Problem::of_spec(&error, "")),
            error => problem_of(Pointer::new(["metadata"]), error.code(), &error),
        })?;
    // This is the last change, so a deadline is never extended by a request that fails.
    if let Some(LifecycleUpdate {
        deadline: Some(deadline),
    }) = lifecycle
    {
        change_deadline(vm, deadline)?;
    }
    Ok(())
}

/// Changes the deadline.
fn change_deadline(vm: &mut Vm, deadline: DeadlineSpec) -> Result<(), Box<Problem>> {
    let pointer = Pointer::new(["lifecycle", "deadline"]);
    vm.change_deadline(deadline).map_err(|error| match error {
        MachineError::Spec(error) => Box::new(Problem::of_spec(&error, &pointer.0)),
        error => {
            let mut problem = problem_of(pointer, error.code(), &error);
            problem.fix = error.fix();
            problem
        }
    })
}

/// Changes a disk.
fn update_disk(vm: &mut Vm, id: &str, update: DiskUpdate) -> Result<(), Box<Problem>> {
    let DiskUpdate { size, rate_limit } = update;
    let pointer = Pointer::new(["disks", id, "rate_limit"]);
    change_limit(vm, &Limited::Disk(id.to_owned()), rate_limit, pointer)?;
    size.map_or(Ok(()), |size| vm.resize_disk(id, size))
        .map_err(|error| problem_of(Pointer::new(["disks", id]), error.code(), &error))
}

/// Changes a network card.
fn update_network(vm: &mut Vm, id: &str, update: NetworkUpdate) -> Result<(), Box<Problem>> {
    let NetworkUpdate {
        reach,
        receive_rate_limit,
        send_rate_limit,
    } = update;
    for (name, limited, limit) in [
        (
            "receive_rate_limit",
            Limited::Received(id.to_owned()),
            receive_rate_limit,
        ),
        (
            "send_rate_limit",
            Limited::Sent(id.to_owned()),
            send_rate_limit,
        ),
    ] {
        change_limit(vm, &limited, limit, Pointer::new(["networks", id, name]))?;
    }
    reach
        .map_or(Ok(()), |reach| vm.allow_only(id, reach))
        .map_err(|error| problem_of(Pointer::new(["networks", id]), error.code(), &error))
}

/// Returns the balloon of a VM.
pub(super) fn document(vm: &Vm) -> Result<BalloonStatus, Box<Problem>> {
    let balloon = vm.balloon_state().map_err(problem)?;
    Ok(BalloonStatus {
        size: balloon.target,
        actual_size: balloon.size,
        guest: balloon.statistics.map(memory_use),
    })
}

/// Reclaims the free memory of a guest.
pub(super) fn reclaim_memory(vm: &mut Vm) -> Result<ReclaimedMemory, Box<Problem>> {
    let size = vm.reclaim_free_memory().map_err(problem)?;
    Ok(ReclaimedMemory { size })
}

/// Returns the memory statistics of a guest.
fn memory_use(statistics: GuestStatistics) -> GuestMemoryUse {
    let GuestStatistics {
        total,
        free,
        available,
        file_caches,
        swapped_in,
        swapped_out,
        major_faults,
        minor_faults,
        out_of_memory_kills,
    } = statistics;
    GuestMemoryUse {
        total,
        free,
        available,
        file_caches,
        swapped_in,
        swapped_out,
        major_faults,
        minor_faults,
        out_of_memory_kills,
    }
}

/// Returns the problem document for an error.
fn problem(error: GuestResourceError) -> Box<Problem> {
    match error {
        GuestResourceError::Invalid(error) => Box::new(Problem::of_spec(&error, "")),
        error => Failure::from(error).into(),
    }
}

/// Changes a rate limit, if the request contains one.
fn change_limit(
    vm: &mut Vm,
    limited: &Limited,
    limit: Option<RateLimitSpec>,
    pointer: Pointer,
) -> Result<(), Box<Problem>> {
    let Some(limit) = limit else {
        return Ok(());
    };
    vm.change_limit(limited, limit)
        .map_err(|error| match error {
            LimitError::Invalid(error) => Box::new(Problem::of_spec(&error, &pointer.0)),
            error => problem_of(pointer, error.code(), &error),
        })
}

/// The position of a value in a request.
struct Pointer(String);

impl Pointer {
    /// Returns the JSON pointer to a field with this path.
    fn new<const COUNT: usize>(names: [&str; COUNT]) -> Self {
        let names = names.map(pointer_step);
        Self(format!("/{}", names.join("/")))
    }
}

/// Returns the problem document for a part that could not be changed.
fn problem_of(pointer: Pointer, code: ErrorCode, error: &impl Display) -> Box<Problem> {
    Box::new(Problem {
        pointer: Some(pointer.0),
        ..Problem::new(code, error.to_string())
    })
}
