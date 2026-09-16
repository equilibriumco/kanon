//! What the daemon actually logged, so a test can assert on severity.
//!
//! The reason this exists is a review point on #81 worth keeping in front of
//! whoever reads these tests next. A test named for a severity that only checks
//! `Level::pages()` is checking the taxonomy the severity is *derived* from, not
//! the severity: `log_balance` could log `Low` at info, or `Ample` at warn, and
//! every such test would stay green. The classification and the emission are two
//! things, and only the second is what a log pipeline filtered to "warning and
//! above" -- which is most of them -- actually sees.
//!
//! Included by path from each suite that needs it, the way
//! `e2e/tests/support/chain.rs` is, so no library edge exists to drag a test
//! subscriber into anything shipped.

#![allow(dead_code)] // Each suite asserts on a different part of what it captures.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use tracing::field::{Field, Visit};
use tracing::subscriber::DefaultGuard;
use tracing_subscriber::layer::{Context, Layer};
use tracing_subscriber::prelude::*;

/// One emitted event, flattened to what an assertion can reach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// The severity it was emitted at -- the thing that is not observable from
    /// the level taxonomy alone.
    pub level: tracing::Level,
    /// The event's message, which is the `message` field under the hood.
    pub message: String,
    /// Every other field, as its `Display` or `Debug` rendering.
    pub fields: BTreeMap<String, String>,
}

impl Event {
    /// The value of one field, for the fields a log pipeline groups by.
    #[must_use]
    pub fn field(&self, name: &str) -> Option<&str> {
        self.fields.get(name).map(String::as_str)
    }
}

/// Events captured while this is alive.
///
/// A `set_default` guard rather than a global subscriber, so two tests in the
/// same binary do not capture each other's events. It holds across `.await`
/// because the guard is per-thread and these suites run on a current-thread
/// runtime -- every poll happens on the thread that installed it.
pub struct Capture {
    events: Arc<Mutex<Vec<Event>>>,
    _guard: DefaultGuard,
}

impl Capture {
    /// Starts capturing on this thread.
    #[must_use]
    pub fn start() -> Self {
        let events = Arc::new(Mutex::new(Vec::new()));
        let layer = CaptureLayer {
            events: Arc::clone(&events),
        };
        let guard = tracing::subscriber::set_default(tracing_subscriber::registry().with(layer));
        Self {
            events,
            _guard: guard,
        }
    }

    /// Everything captured so far.
    #[must_use]
    pub fn events(&self) -> Vec<Event> {
        self.events
            .lock()
            .expect("no test panicked mid-log")
            .clone()
    }

    /// The one event whose `reason` field is `reason`, or a failure naming what
    /// was captured instead.
    ///
    /// Panics rather than returning an `Option` on purpose: "the event is
    /// missing" is the failure these tests exist to catch, and the message has
    /// to say what *was* logged or the next reader has to rerun with
    /// `--nocapture` to find out.
    #[must_use]
    pub fn reason(&self, reason: &str) -> Event {
        let events = self.events();
        events
            .iter()
            .find(|event| event.field("reason") == Some(reason))
            .unwrap_or_else(|| {
                panic!("no event carried reason={reason:?}; what was logged: {events:#?}")
            })
            .clone()
    }

    /// The events whose message is exactly `message`.
    #[must_use]
    pub fn with_message(&self, message: &str) -> Vec<Event> {
        self.events()
            .into_iter()
            .filter(|event| event.message == message)
            .collect()
    }
}

struct CaptureLayer {
    events: Arc<Mutex<Vec<Event>>>,
}

impl<S> Layer<S> for CaptureLayer
where
    S: tracing::Subscriber,
{
    fn on_event(&self, event: &tracing::Event<'_>, _context: Context<'_, S>) {
        let mut visitor = Collect {
            message: String::new(),
            fields: BTreeMap::new(),
        };
        event.record(&mut visitor);
        self.events
            .lock()
            .expect("no test panicked mid-log")
            .push(Event {
                level: *event.metadata().level(),
                message: visitor.message,
                fields: visitor.fields,
            });
    }
}

struct Collect {
    message: String,
    fields: BTreeMap<String, String>,
}

impl Visit for Collect {
    fn record_str(&mut self, field: &Field, value: &str) {
        // Strings separately from `record_debug`, which would wrap them in
        // quotes and turn `reason = "ample"` into `"\"ample\""` -- an assertion
        // on a field value would then be asserting on the escaping.
        if field.name() == "message" {
            value.clone_into(&mut self.message);
        } else {
            self.fields
                .insert(field.name().to_owned(), value.to_owned());
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        let rendered = format!("{value:?}");
        if field.name() == "message" {
            self.message = rendered;
        } else {
            self.fields.insert(field.name().to_owned(), rendered);
        }
    }
}
