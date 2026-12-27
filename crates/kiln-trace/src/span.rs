//! Spans, and the current span of a thread.

use std::borrow::Cow;
use std::cell::Cell;
use std::marker::PhantomData;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::context::{SpanId, TraceContext, TraceId};
use crate::record::{Attribute, AttributeValue, SpanKind, SpanRecord, Status, UnixNanoseconds};
use crate::recorder::{is_recording, record};

thread_local! {
    /// The context of new spans in this thread, or `None` outside a request.
    static CURRENT: Cell<Option<TraceContext>> = const { Cell::new(None) };
}

/// An operation in progress. It is recorded when it is dropped. If it is not part of a recorded
/// trace, it has no effect.
///
/// Each new span reads a random number from the kernel, so the confinement of its thread must allow
/// `getrandom`. This is the case for the control thread and the loader.
#[derive(Debug)]
#[must_use = "the span ends when it is dropped"]
pub struct Span(Option<Box<OpenSpan>>);

/// The content of a span.
#[derive(Debug)]
struct OpenSpan {
    /// The record, without its end time.
    record: SpanRecord,
    /// The start time on the monotonic clock, which determines the duration.
    started: Instant,
}

impl Span {
    /// Returns a span that has no effect.
    pub const fn none() -> Self {
        Self(None)
    }

    /// Begins the span of a request. The parent is the context that the client has sent. Without a
    /// parent, the span starts a new trace.
    pub fn begin(
        name: impl Into<Cow<'static, str>>,
        kind: SpanKind,
        parent: Option<TraceContext>,
    ) -> Self {
        if !is_recording() || parent.is_some_and(|parent| !parent.is_sampled) {
            return Self(None);
        }
        Self::open(name.into(), kind, parent)
    }

    /// Begins a child of the current span. Has no effect outside a recorded request.
    pub fn child(name: &'static str) -> Self {
        match current() {
            Some(parent) if parent.is_sampled && is_recording() => {
                Self::open(name.into(), SpanKind::Internal, Some(parent))
            }
            _ => Self(None),
        }
    }

    /// Begins a recorded span.
    fn open(name: Cow<'static, str>, kind: SpanKind, parent: Option<TraceContext>) -> Self {
        let trace = parent.map_or_else(TraceId::random, |parent| Some(parent.trace));
        let (Some(trace_id), Some(span_id)) = (trace, SpanId::random()) else {
            return Self(None);
        };
        let since_1970 = SystemTime::now().duration_since(UNIX_EPOCH);
        let start = since_1970.unwrap_or_default().as_nanos();
        let start = UnixNanoseconds(u64::try_from(start).unwrap_or(u64::MAX));
        Self(Some(Box::new(OpenSpan {
            record: SpanRecord {
                trace_id,
                span_id,
                parent_span_id: parent.map(|parent| parent.span),
                name,
                kind,
                start_time_unix_nano: start,
                end_time_unix_nano: start,
                attributes: Vec::new(),
                status: None,
            },
            started: Instant::now(),
        })))
    }

    /// Returns the context for the children of the span, unless the span has no effect.
    #[must_use]
    pub fn context(&self) -> Option<TraceContext> {
        self.0.as_ref().map(|span| TraceContext {
            trace: span.record.trace_id,
            span: span.record.span_id,
            is_sampled: true,
        })
    }

    /// Adds an attribute. The value must not contain secrets. A long text is truncated.
    pub fn set(&mut self, key: &'static str, value: impl Into<AttributeValue>) {
        if let Some(span) = &mut self.0 {
            span.record.attributes.push(Attribute {
                key: key.into(),
                value: value.into(),
            });
        }
    }

    /// Marks the operation as failed.
    pub fn fail(&mut self) {
        if let Some(span) = &mut self.0 {
            span.record.status = Some(Status::ERROR);
        }
    }

    /// Makes this span the parent of all spans that the thread begins until the result is dropped.
    pub fn enter(&self) -> Entered {
        enter(self.context())
    }
}

/// Records the span.
impl Drop for Span {
    fn drop(&mut self) {
        if let Some(span) = &mut self.0 {
            let duration = u64::try_from(span.started.elapsed().as_nanos()).unwrap_or(u64::MAX);
            let start = span.record.start_time_unix_nano.0;
            span.record.end_time_unix_nano = UnixNanoseconds(start.saturating_add(duration));
            record(&span.record);
        }
    }
}

/// A period during which a thread has another current span. The previous one is restored on drop.
#[derive(Debug)]
#[must_use = "the previous span is restored on drop"]
pub struct Entered {
    /// The previous context.
    previous: Option<TraceContext>,
    /// The value belongs to its thread.
    _thread: PhantomData<*const ()>,
}

impl Drop for Entered {
    fn drop(&mut self) {
        CURRENT.set(self.previous);
    }
}

/// Returns the context of the current span, to continue the trace in another thread or later.
#[must_use]
pub fn current() -> Option<TraceContext> {
    CURRENT.get()
}

/// Continues a trace in this thread until the result is dropped.
pub fn enter(context: Option<TraceContext>) -> Entered {
    Entered {
        previous: CURRENT.replace(context),
        _thread: PhantomData,
    }
}

/// Performs an operation as a child of the current span.
pub fn in_span<T>(name: &'static str, operation: impl FnOnce() -> T) -> T {
    let span = Span::child(name);
    let _entered = span.enter();
    operation()
}

/// Like [`in_span`], and marks the span as failed if the operation returns an error.
///
/// # Errors
///
/// Returns the error of the operation.
pub fn try_in_span<T, E>(
    name: &'static str,
    operation: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    let mut span = Span::child(name);
    let result = {
        let _entered = span.enter();
        operation()
    };
    if result.is_err() {
        span.fail();
    }
    result
}

#[cfg(test)]
mod tests;
