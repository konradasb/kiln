//! The pmem device.

use std::fs::File;
use std::sync::Arc;

use arbitrary::Unstructured;
use kiln_event_loop::Worker;
use kiln_image::{Image, ImageAccess, WhenInUse};
use kiln_memory::RamRange;
use kiln_pmem::Pmem;
use kiln_rate_limit::RateLimit;
use kiln_units::{ByteSize, GuestAddress};
use rustix::fs::{MemfdFlags, memfd_create};

use crate::device_session::{self, any_request};

/// Runs arbitrary driver actions on a writable pmem device.
pub fn pmem(data: &[u8]) {
    let range = RamRange {
        start: GuestAddress::new(5 << 30),
        size: ByteSize::from_mib(2),
    };
    let file = File::from(memfd_create("kiln-fuzz", MemfdFlags::CLOEXEC).unwrap());
    file.set_len(range.size.as_u64()).unwrap();
    let image = Image::from_file(file, ImageAccess::ReadWrite, WhenInUse::Refuse).unwrap();
    let worker = Arc::new(Worker::stepped().unwrap());
    let device = Pmem::new(Arc::clone(&worker), image, range, RateLimit::default());
    device_session::run(
        device,
        &worker,
        &mut (),
        any_request,
        &mut Unstructured::new(data),
    );
}
