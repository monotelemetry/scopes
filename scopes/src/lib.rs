// Copyright 2026 MonoTelemetry Developers
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

//! Typed bindings for synchronous and asynchronous work.
//!
//! Declare a static [`Key`] for each value. A binding lasts for the lifetime of its [`ScopeGuard`]
//! on the current thread. Use [`ScopedExt`] to capture a [`Scope`] for work that may run later or
//! on another thread. Enable the `stream` feature for stream support.
//!
//! ```
//! use scopes::Key;
//! use scopes::ScopedExt;
//!
//! static REQUEST_ID: Key<String> = Key::new();
//!
//! let log_request = {
//!     let _request = REQUEST_ID.bind("req-42".into());
//!     (|| format!("handled {}", REQUEST_ID.get().unwrap())).in_current_scope()
//! };
//! assert_eq!(REQUEST_ID.get(), None);
//! assert_eq!(
//!     std::thread::spawn(log_request).join().unwrap(),
//!     "handled req-42"
//! );
//! ```

use std::any::Any;
use std::cell::RefCell;
use std::fmt;
use std::future::Future;
use std::iter;
use std::marker::PhantomData;
use std::pin::Pin;
use std::ptr;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicU8;
use std::task;
use std::task::Poll;

#[cfg(feature = "stream")]
use futures_core::Stream;

/// A typed binding identifier distinguished by its address, even among keys of the same type.
///
/// Declare each key as a `static`. A `const` creates a temporary at each use and cannot supply
/// the stable address required by a binding.
///
/// ```compile_fail,E0716
/// use scopes::Key;
///
/// const USER: Key<&str> = Key::new();
/// let _g = USER.bind("alice");
/// ```
pub struct Key<T> {
    // Interior mutability prevents promotion of a const key to a shared static address.
    id: AtomicU8,
    marker: PhantomData<fn(T) -> T>,
}

impl<T> Key<T> {
    /// Creates a key for a static declaration.
    #[expect(clippy::new_without_default, reason = "keys require a static identity")]
    pub const fn new() -> Self {
        Self {
            id: AtomicU8::new(0),
            marker: PhantomData,
        }
    }
}

impl<T> fmt::Debug for Key<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Key")
            .field("addr", &ptr::from_ref(&self.id))
            .finish()
    }
}

impl<T: Send + Sync + 'static> Key<T> {
    /// Shadows this key on the current thread until the returned guard is dropped.
    ///
    /// Other bindings remain visible. Drop the guard before awaiting.
    pub fn bind(&'static self, value: T) -> ScopeGuard {
        let entry = Entry {
            id: &self.id,
            value: Arc::new(value),
        };
        Scope::current().insert(entry.clone()).push(Some(entry))
    }

    /// Clones the current thread's binding for this key, or returns `None` if it is absent.
    ///
    /// Use [`Scope::get`] to borrow the value from a snapshot instead.
    #[inline]
    pub fn get(&'static self) -> Option<T>
    where
        T: Clone,
    {
        Scope::current().get(self).cloned()
    }
}

#[derive(Clone)]
struct Entry {
    id: &'static AtomicU8,
    value: Arc<dyn Any + Send + Sync>,
}

/// An immutable snapshot of bindings that can be shared across threads.
///
/// Cloning a snapshot shares its values. Later changes to the current scope do not affect it.
#[derive(Clone, Default)]
#[must_use = "Enter the returned scope or bind it to work."]
pub struct Scope(Option<Arc<[Entry]>>);

impl fmt::Debug for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Scope")
            .field("len", &self.0.as_ref().map_or(0, |e| e.len()))
            .finish()
    }
}

struct Frame {
    id: usize,
    scope: Scope,
    binding: Option<Entry>,
}

thread_local! {
    static CURRENT: RefCell<Vec<Frame>> = const { RefCell::new(Vec::new()) };
}

/// A thread-local guard that removes its binding or entered scope when dropped.
///
/// Guards may be dropped out of order. Later [`Key::bind`] bindings remain in effect over the
/// surviving scope. A later [`Scope::enter`] keeps its entire snapshot intact.
///
/// Keep the guard on its original thread and drop it before awaiting so unrelated work cannot
/// observe the synchronous scope.
#[must_use = "Keep the guard alive for the synchronous scope. Drop it before awaiting."]
pub struct ScopeGuard {
    id: Option<usize>,
    thread: PhantomData<Rc<()>>,
}

impl fmt::Debug for ScopeGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScopeGuard")
            .field("active", &self.id.is_some())
            .finish()
    }
}

impl ScopeGuard {
    fn pop(&mut self) -> Option<Scope> {
        let id = self.id.take()?;
        CURRENT
            .try_with(|slot| {
                let mut stack = slot.borrow_mut();
                if stack.last()?.id == id {
                    return stack.pop();
                }
                let index = stack.iter().rposition(|frame| frame.id == id)?;
                let removed = stack.remove(index);
                let (previous, children) = stack.split_at_mut(index);
                let mut parent = previous.last().map(|frame| &frame.scope);
                for child in children {
                    let Some(entry) = &child.binding else { break };
                    child.scope = parent.unwrap_or(&Scope::new()).insert(entry.clone());
                    parent = Some(&child.scope);
                }
                Some(removed)
            })
            .ok()
            .flatten()
            .map(|frame| frame.scope)
    }
}

impl Drop for ScopeGuard {
    fn drop(&mut self) {
        self.pop();
    }
}

struct Restore<'a> {
    scope: &'a mut Scope,
    guard: ScopeGuard,
}

impl Drop for Restore<'_> {
    fn drop(&mut self) {
        if let Some(scope) = self.guard.pop() {
            *self.scope = scope;
        }
    }
}

impl AsRef<Scope> for Scope {
    fn as_ref(&self) -> &Scope {
        self
    }
}

impl Scope {
    /// Creates an empty snapshot.
    pub const fn new() -> Self {
        Self(None)
    }

    /// Captures the current thread's scope, or an empty snapshot if none is active.
    /// During thread teardown, returns an empty snapshot if thread-local storage has already been
    /// destroyed.
    #[inline]
    pub fn current() -> Self {
        CURRENT
            .try_with(|slot| slot.borrow().last().map(|frame| frame.scope.clone()))
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    /// Borrows the value bound to `key` in this snapshot, or returns `None` if absent.
    #[inline]
    pub fn get<T: Send + Sync + 'static>(&self, key: &'static Key<T>) -> Option<&T> {
        self.0
            .as_ref()?
            .iter()
            .find(|e| ptr::eq(e.id, &key.id))?
            .value
            .downcast_ref()
    }

    /// Returns a snapshot with `value` bound to `key`, replacing any previous binding for it.
    pub fn with<T: Send + Sync + 'static>(&self, key: &'static Key<T>, value: T) -> Self {
        self.insert(Entry {
            id: &key.id,
            value: Arc::new(value),
        })
    }

    fn insert(&self, entry: Entry) -> Self {
        let entries = self.0.as_deref().unwrap_or_default();
        let index = entries
            .iter()
            .position(|e| ptr::eq(e.id, entry.id))
            .unwrap_or(entries.len());
        let next = entries[..index]
            .iter()
            .cloned()
            .chain(iter::once(entry))
            .chain(entries.get(index + 1..).unwrap_or_default().iter().cloned())
            .collect();
        Self(Some(next))
    }

    /// Returns a snapshot omitting `key`, preserving all other bindings.
    pub fn without<T>(&self, key: &'static Key<T>) -> Self {
        let Some(entries) = &self.0 else {
            return self.clone();
        };
        let Some(index) = entries.iter().position(|e| ptr::eq(e.id, &key.id)) else {
            return self.clone();
        };
        if entries.len() == 1 {
            return Self::new();
        }
        let next = entries[..index]
            .iter()
            .chain(&entries[index + 1..])
            .cloned()
            .collect();
        Self(Some(next))
    }

    /// Makes this snapshot current on this thread until the returned guard is dropped.
    ///
    /// Keys absent from this snapshot are hidden even if bound in the enclosing scope.
    pub fn enter(&self) -> ScopeGuard {
        self.clone().push(None)
    }

    #[inline]
    fn push(&mut self, binding: Option<Entry>) -> ScopeGuard {
        let id = CURRENT
            .try_with(|slot| {
                let mut stack = slot.borrow_mut();
                let id = stack.last().map_or(0, |frame| frame.id + 1);
                stack.push(Frame {
                    id,
                    scope: std::mem::take(self),
                    binding,
                });
                id
            })
            .ok();
        ScopeGuard {
            id,
            thread: PhantomData,
        }
    }

    fn enter_mut(&mut self) -> Restore<'_> {
        let guard = self.push(None);
        Restore { scope: self, guard }
    }
}

/// Extension methods for binding futures, streams and sendable zero-argument closures to a scope.
///
/// Futures and streams produce a [`Scoped`] wrapper. Closures produce a boxed [`FnOnce`] that
/// enters the snapshot for the call and restores the caller's scope on return or unwind.
/// Dropping an uncalled closure does not enter the snapshot.
pub trait ScopedExt<K: ?Sized = ()>: Sized {
    /// The work with its captured scope.
    type Scoped;

    /// Binds this work to the supplied snapshot without running it.
    fn in_scope(self, scope: impl Into<Scope>) -> Self::Scoped;

    /// Captures the current thread's scope now and binds this work to it.
    fn in_current_scope(self) -> Self::Scoped {
        self.in_scope(Scope::current())
    }
}

impl<F: Future> ScopedExt for F {
    type Scoped = Scoped<F>;

    fn in_scope(self, scope: impl Into<Scope>) -> Self::Scoped {
        Scoped::new(scope.into(), self)
    }
}

#[cfg(feature = "stream")]
#[cfg_attr(docsrs, doc(cfg(feature = "stream")))]
impl<S: Stream> ScopedExt<dyn Stream<Item = S::Item>> for S {
    type Scoped = Scoped<S>;

    fn in_scope(self, scope: impl Into<Scope>) -> Self::Scoped {
        Scoped::new(scope.into(), self)
    }
}

impl<'a, F, R> ScopedExt<dyn FnOnce() -> R + Send + 'a> for F
where
    F: FnOnce() -> R + Send + 'a,
{
    type Scoped = Box<dyn FnOnce() -> R + Send + 'a>;

    fn in_scope(self, scope: impl Into<Scope>) -> Self::Scoped {
        let scope = scope.into();
        Box::new(move || {
            let _guard = scope.enter();
            self()
        })
    }
}

// Keep Scoped free of inherent &self methods. Pin auto-deref would borrow the whole wrapper,
// retagging a suspended Freeze coroutine in inner as SharedReadOnly (Stacked Borrows) or
// Frozen (Tree Borrows) and invalidating mutable self-borrows held across suspension.
/// A future or stream that enters its captured scope for each poll and stream size hint.
///
/// The caller's scope is restored between polls, including when a poll unwinds. A completed
/// future is dropped in its scope before its output is returned. A stream remains wrapped
/// after it yields `None`.
///
/// # Cancellation
///
/// Dropping the wrapper drops any remaining work in its captured scope, even before its first poll.
/// During thread teardown, the captured scope cannot be entered if thread-local storage has already
/// been destroyed.
#[must_use = "Scoped work does nothing unless polled or run."]
pub struct Scoped<T> {
    scope: Scope,
    inner: Option<T>,
}

impl<T: fmt::Debug> fmt::Debug for Scoped<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Scoped")
            .field("scope", &self.scope)
            .field("inner", &self.inner)
            .finish()
    }
}

impl<T> Scoped<T> {
    fn new(scope: Scope, inner: T) -> Self {
        Self {
            scope,
            inner: Some(inner),
        }
    }

    fn project(self: Pin<&mut Self>) -> (&mut Scope, Pin<&mut Option<T>>) {
        // SAFETY: Scoped is not repr(packed) and relies solely on compiler-generated Unpin,
        // so Scoped<T>: Unpin iff T: Unpin. Poll and Drop replace inner only in place.
        #[expect(unsafe_code, reason = "structural pin projection of Scoped::inner")]
        unsafe {
            let this = self.get_unchecked_mut();
            (&mut this.scope, Pin::new_unchecked(&mut this.inner))
        }
    }
}

impl<T> Drop for Scoped<T> {
    fn drop(&mut self) {
        // Match the discriminant in place. is_some() would create an &Option<T> and retag
        // the suspended Freeze coroutine, invalidating its mutable self-borrows.
        let Some(_) = self.inner else { return };
        let _guard = self.scope.enter_mut();
        // Assignment drops the pinned value in place before writing None.
        self.inner = None;
    }
}

impl<F: Future> Future for Scoped<F> {
    type Output = F::Output;

    /// Polls the future in its captured scope.
    ///
    /// # Panics
    ///
    /// Panics if polled again after returning [`Poll::Ready`].
    fn poll(self: Pin<&mut Self>, cx: &mut task::Context<'_>) -> Poll<F::Output> {
        let (scope, mut inner) = self.project();
        let _guard = scope.enter_mut();
        let result = inner
            .as_mut()
            .as_pin_mut()
            .expect("scoped future polled after completion")
            .poll(cx);
        if result.is_ready() {
            inner.set(None);
        }
        result
    }
}

#[cfg(feature = "stream")]
#[cfg_attr(docsrs, doc(cfg(feature = "stream")))]
impl<S: Stream> Stream for Scoped<S> {
    type Item = S::Item;

    /// Polls the stream in its captured scope.
    ///
    /// # Panics
    ///
    /// May panic if the underlying stream is polled again after yielding `None`.
    fn poll_next(self: Pin<&mut Self>, cx: &mut task::Context<'_>) -> Poll<Option<Self::Item>> {
        let (scope, inner) = self.project();
        let _guard = scope.enter_mut();
        inner.as_pin_mut().unwrap().poll_next(cx)
    }

    /// Queries the underlying stream's size hint in its captured scope.
    fn size_hint(&self) -> (usize, Option<usize>) {
        let _guard = self.scope.enter();
        self.inner.as_ref().unwrap().size_hint()
    }
}
