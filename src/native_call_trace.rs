//! Debug-only observation of the lexical native-call inventory.

use std::cell::RefCell;
use std::collections::BTreeSet;

thread_local! {
    static ACTIVE: RefCell<Vec<Option<&'static str>>> = const { RefCell::new(Vec::new()) };
    static EDGES: RefCell<Option<BTreeSet<&'static str>>> = const { RefCell::new(None) };
}

#[doc(hidden)]
pub fn record(edge: &'static str) -> ActiveEdge {
    let slot = ACTIVE.with_borrow_mut(|active| {
        let slot = active.len();
        active.push(Some(edge));
        slot
    });
    EDGES.with_borrow_mut(|edges| {
        if let Some(edges) = edges {
            edges.insert(edge);
        }
    });
    ActiveEdge {
        slot,
        _thread: std::marker::PhantomData,
    }
}

/// Keeps a marker live until its call expression returns or unwinds.
/// Only the recording thread owns the slot.
///
/// The caller can obtain and drop a guard on this thread.
///
/// ```
/// let guard: dellingr::native_call_trace::ActiveEdge =
///     dellingr::native_call_trace::record("edge");
/// drop(guard);
/// ```
///
/// ```compile_fail,E0277
/// let guard = dellingr::native_call_trace::record("edge");
/// std::thread::spawn(move || drop(guard));
/// ```
///
/// ```compile_fail,E0451
/// let guard = dellingr::native_call_trace::ActiveEdge {
///     slot: 0,
///     _thread: std::marker::PhantomData,
/// };
/// ```
#[doc(hidden)]
#[must_use = "the marker is live only while its guard is held"]
pub struct ActiveEdge {
    slot: usize,
    _thread: std::marker::PhantomData<*const ()>,
}

impl Drop for ActiveEdge {
    fn drop(&mut self) {
        // Recursive calls can have identical labels. Retire only our slot
        // even on misuse, so younger guards remain valid during unwinding.
        let lifo = ACTIVE.with_borrow_mut(|active| {
            let last = self.slot + 1 == active.len();
            active[self.slot] = None;
            while let Some(None) = active.last() {
                active.pop();
            }
            last
        });
        assert!(
            lifo || std::thread::panicking(),
            "native call markers must be dropped in reverse order"
        );
    }
}

/// Return the currently live call markers when an observer is active.
#[doc(hidden)]
pub fn active_path() -> Option<Vec<&'static str>> {
    is_observing().then(|| ACTIVE.with_borrow(|active| active.iter().flatten().copied().collect()))
}

/// Return whether a native-call observer is active on this thread.
#[doc(hidden)]
pub fn is_observing() -> bool {
    EDGES.with_borrow(Option::is_some)
}

/// Observe the distinct native-call edges on this thread during `observe`.
/// Nested observers are rejected; unwinding clears the observer too.
#[doc(hidden)]
pub fn with_native_call_trace<T>(observe: impl FnOnce() -> T) -> (T, Vec<&'static str>) {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            EDGES.with_borrow_mut(|edges| *edges = None);
        }
    }
    EDGES.with_borrow_mut(|edges| {
        assert!(edges.is_none(), "native-call observers cannot nest");
        *edges = Some(BTreeSet::new());
    });
    let reset = Reset;
    let result = observe();
    let edges = EDGES.with_borrow_mut(|edges| {
        edges
            .take()
            .expect("the observer owns this thread's edge set")
    });
    drop(reset);
    (result, edges.into_iter().collect())
}
