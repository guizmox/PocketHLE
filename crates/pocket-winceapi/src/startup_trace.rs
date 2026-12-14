//! Short, thread-local launch history. No file contents or registry values.
use std::{
    cell::RefCell,
    collections::VecDeque,
    time::{Duration, Instant},
};
struct History {
    start: Instant,
    window: Duration,
    lines: VecDeque<String>,
}
thread_local! {
    static ACTIVE: RefCell<Option<History>> = const { RefCell::new(None) };
}

/// A nested guest gets a separate buffer. Drop restores the parent even on error.
#[must_use]
pub struct Capture(Option<History>, std::marker::PhantomData<std::rc::Rc<()>>);
impl Capture {
    pub fn start(window: Duration) -> Self {
        let current = History {
            start: Instant::now(),
            window,
            lines: VecDeque::new(),
        };
        Self(
            ACTIVE.with(|s| s.replace(Some(current))),
            std::marker::PhantomData,
        )
    }
    pub fn finish(self) -> Vec<String> {
        ACTIVE.with(|s| s.take().map(|h| h.lines.into()).unwrap_or_default())
    }
}
impl Drop for Capture {
    fn drop(&mut self) {
        ACTIVE.with(|s| {
            s.replace(self.0.take());
        });
    }
}
pub(crate) fn note(args: std::fmt::Arguments<'_>) {
    ACTIVE.with(|slot| {
        let mut inner = slot.borrow_mut();
        let Some(h) = inner.as_mut() else { return };
        if h.start.elapsed() >= h.window {
            *inner = None;
            return;
        }
        let line: String = args
            .to_string()
            .chars()
            .take(320)
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        if h.lines.back() == Some(&line) {
            return;
        }
        if h.lines.len() == 32 {
            h.lines.pop_front();
        }
        h.lines.push_back(line);
    });
}
#[test]
fn nested_history_is_isolated_and_bounded() {
    let outer = Capture::start(Duration::from_secs(10));
    note(format_args!("outer"));
    let inner = Capture::start(Duration::from_secs(10));
    for i in 0..50 {
        note(format_args!("failure {i}"));
    }
    let lines = inner.finish();
    assert_eq!(lines.len(), 32);
    assert_eq!(lines[0], "failure 18");
    assert_eq!(outer.finish(), ["outer"]);
    let expired = Capture::start(Duration::ZERO);
    note(format_args!("late"));
    assert!(expired.finish().is_empty());
}
