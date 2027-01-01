//! The requests of the driver, in place of `src/request.rs`.

/// The result of a request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Status {
    /// The data is durable.
    Done,
    /// The data may be lost.
    Failed,
}

/// A flush, or a durable write of a driver without flushes.
#[derive(Debug)]
pub(crate) struct Request {
    /// Whether the driver had received the answer to a failed request before.
    pub(crate) knows_of_failure: bool,
}

/// A completed request.
#[derive(Debug)]
pub(crate) struct Answer {
    /// The request.
    pub(crate) request: Request,
    /// The result.
    pub(crate) status: Status,
}

impl Request {
    pub(crate) fn into_answer(self, status: Status) -> Answer {
        Answer {
            request: self,
            status,
        }
    }
}
