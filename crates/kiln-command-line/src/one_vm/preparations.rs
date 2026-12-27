//! The resources that an idle process creates for a future VM.
//!
//! A refused request to create a VM uses up these resources. The process then creates new ones when
//! it is idle again, so that a corrected request is as fast as the first one.

use std::mem;

use kiln_vmm::{Groundwork, Urgency};

/// The resources for a future VM.
#[derive(Debug)]
pub(crate) enum Preparations {
    /// The resources exist. The threads and some other parts can still be missing.
    Exist(Box<Groundwork>),
    /// A request has used the resources.
    Used,
    /// The host cannot provide the resources. A request reports the reason, because the creation of
    /// its VM fails in the same way.
    Impossible,
}

impl Preparations {
    /// Creates the resources that take the longest time.
    pub(crate) fn ahead() -> Self {
        Groundwork::ahead().map_or_else(
            |error| {
                log::warn!("cannot create resources in advance: {error}");
                Self::Impossible
            },
            |groundwork| Self::Exist(Box::new(groundwork)),
        )
    }

    /// Returns whether [`Self::complete`] would do nothing in an idle process.
    pub(super) fn are_complete(&self) -> bool {
        match self {
            Self::Exist(groundwork) => groundwork.is_complete(),
            Self::Used => false,
            Self::Impossible => true,
        }
    }

    /// Creates the missing resources. A waiting request creates used resources itself, in the order
    /// in which it needs them.
    pub(super) fn complete(&mut self, urgency: Urgency) {
        if matches!(self, Self::Used) && urgency == Urgency::Idle {
            *self = Self::ahead();
        }
        if let Self::Exist(groundwork) = self
            && let Err(error) = groundwork.complete(urgency)
        {
            log::warn!("cannot create resources in advance: {error}");
            *self = Self::Impossible;
        }
    }

    /// Returns the resources for the VM of a request, if they exist.
    pub(super) fn take(&mut self) -> Option<Groundwork> {
        if matches!(self, Self::Impossible) {
            return None;
        }
        match mem::replace(self, Self::Used) {
            Self::Exist(groundwork) => Some(*groundwork),
            Self::Used | Self::Impossible => None,
        }
    }
}
