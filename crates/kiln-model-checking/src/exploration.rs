//! The executions of a model.

use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use loom::model::Builder;

thread_local! {
    /// The mistake in the current model. Loom runs all threads of a model on the thread of the
    /// test.
    static MISTAKE: Cell<Option<Mistake>> = const { Cell::new(None) };
}

/// A mistake in the production code, which its model must find.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mistake {
    /// All accesses to atomics are relaxed.
    RelaxedOrderings,
    /// Events and condition variables wake no thread.
    NoWakeups,
}

impl Mistake {
    /// Returns whether the current model has this mistake.
    pub(crate) fn is_made(self) -> bool {
        MISTAKE.get() == Some(self)
    }
}

/// The executions in which a model runs. By default, these are all executions, without a mistake.
#[derive(Clone, Copy, Debug, Default)]
pub struct Exploration {
    /// The mistake.
    mistake: Option<Mistake>,
    /// The maximum number of preemptions in an execution, or `None` without a limit.
    preemptions: Option<usize>,
}

impl Exploration {
    /// Limits the executions to those with at most this many preemptions.
    #[must_use]
    pub fn with_preemptions(count: usize) -> Self {
        Self {
            preemptions: Some(count),
            ..Self::default()
        }
    }

    /// Adds a mistake.
    #[must_use]
    pub fn with(self, mistake: Mistake) -> Self {
        Self {
            mistake: Some(mistake),
            ..self
        }
    }

    /// Returns whether `model` returns `true` in any execution.
    ///
    /// # Panics
    ///
    /// Panics if the model does, or if all its threads sleep.
    #[must_use]
    pub fn can_happen(self, model: impl Fn() -> bool + Send + Sync + 'static) -> bool {
        // Not an atomic of loom, because the value outlives the single execution.
        let has_happened = Arc::new(AtomicBool::new(false));
        let result = Arc::clone(&has_happened);
        let mut builder = Builder::new();
        builder.preemption_bound = self.preemptions;
        MISTAKE.set(self.mistake);
        builder.check(move || {
            if model() {
                result.store(true, Ordering::Relaxed);
            }
        });
        MISTAKE.set(None);
        has_happened.load(Ordering::Relaxed)
    }

    /// Returns whether all threads of `model` can sleep at the same time.
    ///
    /// # Panics
    ///
    /// Panics if the model does.
    #[must_use]
    pub fn can_deadlock(self, model: impl Fn() + Send + Sync + 'static) -> bool {
        let run = || {
            self.can_happen(move || {
                model();
                false
            })
        };
        let Err(panic) = catch_unwind(AssertUnwindSafe(run)) else {
            return false;
        };
        MISTAKE.set(None);
        let message = panic.downcast_ref::<String>().map(String::as_str);
        let message = message.or_else(|| panic.downcast_ref::<&str>().copied());
        if !message.is_some_and(|message| message.contains("deadlock")) {
            resume_unwind(panic);
        }
        true
    }
}
