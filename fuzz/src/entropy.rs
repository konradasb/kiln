//! The entropy device.

use std::sync::Arc;

use arbitrary::Unstructured;
use kiln_entropy::Entropy;
use kiln_event_loop::Worker;

use crate::device_session::{self, any_request};

/// Runs arbitrary driver actions on an entropy device.
pub fn entropy(data: &[u8]) {
    let worker = Arc::new(Worker::stepped().unwrap());
    let device = Entropy::new(Arc::clone(&worker));
    device_session::run(
        device,
        &worker,
        &mut (),
        any_request,
        &mut Unstructured::new(data),
    );
}
