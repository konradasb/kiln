//! The pmem devices.

use kiln_image::{Image, ImageAccess};
use kiln_memory::RamRange;
use kiln_pmem::Pmem;
use kiln_spec::PmemSpec;

use super::{DeviceAssembly, DeviceSubject};
use crate::machine::{MachineError, limit_of_spec};

impl DeviceAssembly<'_> {
    /// Adds a pmem device for an image that is attached to the guest memory at `range`.
    pub(in crate::machine) fn add_pmem(
        &mut self,
        spec: &PmemSpec,
        image: Image,
        range: RamRange,
    ) -> Result<(), MachineError> {
        let worker = match image.access() {
            ImageAccess::ReadOnly => self.done.workers.next()?,
            // Each flush blocks the worker.
            ImageAccess::ReadWrite => self.done.workers.of_pmem()?,
        };
        let limit = spec.rate_limit.as_ref().map_or_default(limit_of_spec);
        let subject = DeviceSubject::Pmem {
            id: spec.id.clone().unwrap_or_default(),
            path: spec.path.clone(),
        };
        let device = self.add(Pmem::new(worker, image, range, limit), subject);
        self.done.io_devices.pmem.push(device);
        Ok(())
    }
}
