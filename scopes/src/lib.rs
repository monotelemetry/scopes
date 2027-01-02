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
//! Use [`Key::value`] to pair a static key with a value. Use [`Scope::bind`] for a synchronous
//! block or [`ScopedExt::bind`] for a future, stream or closure. [`Scope`] captures all bindings
//! for work that may run later or on another thread. Enable the `stream` feature for streams.
//!
//! ```
//! use scopes::Key;
//! use scopes::Scope;
//! use scopes::ScopedExt;
//!
//! static REQUEST_ID: Key<String> = Key::new();
//!
//! let log_request = {
//!     let _request = Scope::bind(REQUEST_ID.value("req-42".into()));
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
/// Declare each key as a `static` so every use refers to the same address.
///
/// ```
/// use scopes::Key;
/// use scopes::Scope;
///
/// static USER: Key<&str> = Key::new();
/// let _guard = Scope::bind(USER.value("alice"));
/// assert_eq!(USER.get(), Some("alice"));
/// ```
///
/// Binding a `const` key fails to compile because each use creates a temporary.
///
/// ```compile_fail,E0716
/// use scopes::Key;
/// use scopes::Scope;
///
/// const USER: Key<&str> = Key::new();
/// let _g = Scope::bind(USER.value("alice"));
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

    /// Creates a binding that makes lookups for this key return `None`.
    pub const fn unset(&'static self) -> Binding {
        Binding {
            id: &self.id,
            value: None,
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
    /// Creates a binding that supplies `value` for this key.
    pub fn value(&'static self, value: T) -> Binding {
        Binding {
            id: &self.id,
            value: Some(Arc::new(value)),
        }
    }

    /// Clones the current thread's binding for this key, or returns `None` if it is absent.
    ///
    /// Use [`Scope::get`] to borrow the value from a snapshot instead.
    #[inline]
    pub fn get(&'static self) -> Option<T>
    where
        T: Clone,
    {
        let value = CURRENT
            .try_with(|slot| {
                let stack = slot.borrow();
                for frame in stack.iter().rev() {
                    match &frame.layer {
                        Layer::Snapshot(scope) => {
                            return scope.find(&self.id)?.value.clone();
                        }
                        Layer::Single(entry) if ptr::eq(entry.id, &self.id) => {
                            return entry.value.clone();
                        }
                        Layer::Single(_) => {}
                    }
                }
                None
            })
            .ok()??;
        value.downcast_ref::<T>().cloned()
    }
}

/// An override for a single `Key`.
///
/// Creating a binding with `Key::value` or `Key::unset` leaves the current scope unchanged.
#[derive(Clone)]
#[must_use]
pub struct Binding {
    id: &'static AtomicU8,
    value: Option<Arc<dyn Any + Send + Sync>>,
}

/// An immutable snapshot of bindings that can be shared across threads.
///
/// Cloning a snapshot shares its values. Later changes to the current scope do not affect it.
#[derive(Clone, Default)]
#[must_use = "Enter the returned scope or bind it to work."]
pub struct Scope(Option<Arc<[Binding]>>);

impl fmt::Debug for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Scope")
            .field("len", &self.0.as_ref().map_or(0, |e| e.len()))
            .finish()
    }
}

#[derive(Clone)]
enum Layer {
    Snapshot(Scope),
    Single(Binding),
}

impl fmt::Debug for Layer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Snapshot(scope) => scope.fmt(f),
            Self::Single(_) => f.write_str("Binding"),
        }
    }
}

struct Frame {
    id: usize,
    layer: Layer,
    cached: Option<Scope>,
}

impl Frame {
    fn snapshot(&self) -> Option<&Scope> {
        match &self.layer {
            Layer::Snapshot(scope) => Some(scope),
            Layer::Single(_) => self.cached.as_ref(),
        }
    }
}

thread_local! {
    static CURRENT: RefCell<Vec<Frame>> = const { RefCell::new(Vec::new()) };
}

/// A thread-local guard that removes its binding or entered scope when dropped.
///
/// Guards may be dropped out of order. Later [`Scope::bind`] calls remain in effect over the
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
    fn pop(&mut self) -> Option<Layer> {
        let id = self.id.take()?;
        CURRENT
            .try_with(|slot| {
                let mut stack = slot.borrow_mut();
                if stack.last()?.id == id {
                    return stack.pop();
                }
                let index = stack.iter().rposition(|frame| frame.id == id)?;
                let removed = stack.remove(index);
                for child in &mut stack[index..] {
                    if matches!(child.layer, Layer::Snapshot(_)) {
                        break;
                    }
                    child.cached = None;
                }
                Some(removed)
            })
            .ok()
            .flatten()
            .map(|frame| frame.layer)
    }
}

impl Drop for ScopeGuard {
    fn drop(&mut self) {
        self.pop();
    }
}

struct Restore<'a> {
    layer: &'a mut Layer,
    guard: ScopeGuard,
}

impl Drop for Restore<'_> {
    fn drop(&mut self) {
        if let Some(layer) = self.guard.pop() {
            *self.layer = layer;
        }
    }
}

impl Scope {
    /// Creates an empty snapshot.
    pub const fn new() -> Self {
        Self(None)
    }

    /// Shadows one key on this thread until the guard drops. Other bindings stay active.
    /// Drop the guard before awaiting. Use [`ScopedExt::bind`] on the future for async work.
    ///
    /// ```
    /// use scopes::Key;
    /// use scopes::Scope;
    ///
    /// static USER: Key<&str> = Key::new();
    /// let _user = Scope::bind(USER.value("alice"));
    /// {
    ///     let _guest = Scope::bind(USER.value("guest"));
    ///     assert_eq!(USER.get(), Some("guest"));
    /// }
    /// assert_eq!(USER.get(), Some("alice"));
    /// ```
    pub fn bind(binding: impl Into<Binding>) -> ScopeGuard {
        Layer::Single(binding.into()).push()
    }

    /// Captures the current thread's scope, or an empty snapshot if none is active.
    /// During thread teardown, returns an empty snapshot if thread-local storage has already been
    /// destroyed.
    #[inline]
    pub fn current() -> Self {
        CURRENT
            .try_with(|slot| {
                let mut stack = slot.borrow_mut();
                let (top, parents) = stack.split_last()?;
                if let Some(scope) = top.snapshot() {
                    return Some(scope.clone());
                }
                let empty = Self::new();
                let (start, base) = parents
                    .iter()
                    .enumerate()
                    .rev()
                    .find_map(|(i, frame)| frame.snapshot().map(|base| (i + 1, base)))
                    .unwrap_or((0, &empty));
                let scope = base.overlay(&stack[start..]);
                stack.last_mut()?.cached = Some(scope.clone());
                Some(scope)
            })
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    fn overlay(&self, frames: &[Frame]) -> Self {
        if let [frame] = frames
            && let Layer::Single(binding) = &frame.layer
        {
            return self.with(binding.clone());
        }
        let base = self.0.as_deref().unwrap_or_default();
        let mut entries = Vec::with_capacity(base.len() + frames.len());
        entries.extend(base);
        for frame in frames {
            let Layer::Single(binding) = &frame.layer else {
                continue;
            };
            if let Some(index) = entries.iter().position(|e| ptr::eq(e.id, binding.id)) {
                if binding.value.is_some() {
                    entries[index] = binding;
                } else {
                    entries.swap_remove(index);
                }
            } else if binding.value.is_some() {
                entries.push(binding);
            }
        }
        if entries.is_empty() {
            return Self::new();
        }
        Self(Some(entries.into_iter().cloned().collect()))
    }

    /// Borrows the value bound to `key` in this snapshot, or returns `None` if absent.
    #[inline]
    pub fn get<T: Send + Sync + 'static>(&self, key: &'static Key<T>) -> Option<&T> {
        self.find(&key.id)?.value.as_ref()?.downcast_ref()
    }

    fn find(&self, id: &AtomicU8) -> Option<&Binding> {
        self.0.as_ref()?.iter().find(|entry| ptr::eq(entry.id, id))
    }

    /// Applies a single binding, replacing or removing any previous value for its key.
    pub fn with(&self, binding: impl Into<Binding>) -> Self {
        let entry = binding.into();
        let entries = self.0.as_deref().unwrap_or_default();
        let index = entries
            .iter()
            .position(|e| ptr::eq(e.id, entry.id))
            .unwrap_or(entries.len());
        if entry.value.is_none() {
            if index == entries.len() {
                return self.clone();
            }
            if entries.len() == 1 {
                return Self::new();
            }
        }
        let next = entries[..index]
            .iter()
            .cloned()
            .chain(entry.value.is_some().then_some(entry))
            .chain(entries.get(index + 1..).unwrap_or_default().iter().cloned())
            .collect();
        Self(Some(next))
    }

    /// Makes this snapshot current on this thread until the returned guard is dropped.
    ///
    /// Keys absent from this snapshot are hidden even if bound in the enclosing scope.
    pub fn enter(&self) -> ScopeGuard {
        Layer::Snapshot(self.clone()).push()
    }
}

impl Layer {
    #[inline]
    fn push(&mut self) -> ScopeGuard {
        let id = CURRENT
            .try_with(|slot| {
                let mut stack = slot.borrow_mut();
                let id = stack.last().map_or(0, |frame| frame.id + 1);
                stack.push(Frame {
                    id,
                    layer: std::mem::replace(self, Self::Snapshot(Scope::new())),
                    cached: None,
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
        let guard = self.push();
        Restore { layer: self, guard }
    }
}

/// Binds one key or a complete snapshot to a future, stream or sendable zero-argument closure.
///
/// Futures and streams produce a [`Scoped`] wrapper. Closures produce a boxed [`FnOnce`] that
/// activates the binding or snapshot only for the call and restores the caller's scope on
/// return or unwind.
pub trait ScopedExt<K: ?Sized = ()>: Sized {
    /// The work with its binding or snapshot.
    type Scoped;

    /// Runs the work in the supplied snapshot, hiding any outer bindings.
    /// Use `work.in_scope(base.with(binding))` to replace a key in that snapshot.
    fn in_scope(self, scope: Scope) -> Self::Scoped;

    /// Shadows one key while the work runs, including each poll and cancellation.
    /// Other keys come from the caller at execution time. The innermost binding wins.
    ///
    /// ```
    /// use scopes::Key;
    /// use scopes::ScopedExt;
    /// static USER: Key<&str> = Key::new();
    /// let read = (|| USER.get())
    ///     .bind(USER.value("alice"))
    ///     .bind(USER.value("bob"));
    /// assert_eq!(read(), Some("alice"));
    /// assert_eq!(USER.get(), None);
    /// ```
    fn bind(self, binding: impl Into<Binding>) -> Self::Scoped;

    /// Captures the current thread's scope now and binds this work to it.
    fn in_current_scope(self) -> Self::Scoped {
        self.in_scope(Scope::current())
    }
}

impl<F: Future> ScopedExt for F {
    type Scoped = Scoped<F>;

    fn in_scope(self, scope: Scope) -> Self::Scoped {
        Scoped::new(Layer::Snapshot(scope), self)
    }

    fn bind(self, binding: impl Into<Binding>) -> Self::Scoped {
        Scoped::new(Layer::Single(binding.into()), self)
    }
}

#[cfg(feature = "stream")]
#[cfg_attr(docsrs, doc(cfg(feature = "stream")))]
impl<S: Stream> ScopedExt<dyn Stream<Item = S::Item>> for S {
    type Scoped = Scoped<S>;

    fn in_scope(self, scope: Scope) -> Self::Scoped {
        Scoped::new(Layer::Snapshot(scope), self)
    }

    fn bind(self, binding: impl Into<Binding>) -> Self::Scoped {
        Scoped::new(Layer::Single(binding.into()), self)
    }
}

impl<'a, F, R> ScopedExt<dyn FnOnce() -> R + Send + 'a> for F
where
    F: FnOnce() -> R + Send + 'a,
{
    type Scoped = Box<dyn FnOnce() -> R + Send + 'a>;

    fn in_scope(self, scope: Scope) -> Self::Scoped {
        Box::new(move || {
            let _guard = scope.enter();
            self()
        })
    }

    fn bind(self, binding: impl Into<Binding>) -> Self::Scoped {
        let binding = binding.into();
        Box::new(move || {
            let _guard = Scope::bind(binding);
            self()
        })
    }
}

// Keep Scoped free of inherent &self methods. Pin auto-deref would borrow the whole wrapper,
// retagging a suspended Freeze coroutine in inner as SharedReadOnly (Stacked Borrows) or
// Frozen (Tree Borrows) and invalidating mutable self-borrows held across suspension.
/// A future or stream that activates its binding or snapshot for each poll and stream size hint.
///
/// The caller's scope is restored between polls, including when a poll unwinds. A completed
/// future is dropped in its scope before its output is returned. A stream remains wrapped
/// after it yields `None`.
///
/// # Cancellation
///
/// Dropping the wrapper drops any remaining work with its binding or snapshot, even before its
/// first poll. During thread teardown, the captured scope cannot be entered if thread-local storage
/// has already been destroyed.
#[must_use = "Scoped work does nothing unless polled or run."]
pub struct Scoped<T> {
    layer: Layer,
    inner: Option<T>,
}

impl<T: fmt::Debug> fmt::Debug for Scoped<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Scoped")
            .field("layer", &self.layer)
            .field("inner", &self.inner)
            .finish()
    }
}

impl<T> Scoped<T> {
    fn new(layer: Layer, inner: T) -> Self {
        Self {
            layer,
            inner: Some(inner),
        }
    }

    fn project(self: Pin<&mut Self>) -> (&mut Layer, Pin<&mut Option<T>>) {
        // SAFETY: Scoped is not repr(packed) and relies solely on compiler-generated Unpin,
        // so Scoped<T>: Unpin iff T: Unpin. Poll and Drop replace inner only in place.
        #[expect(unsafe_code, reason = "structural pin projection of Scoped::inner")]
        unsafe {
            let this = self.get_unchecked_mut();
            (&mut this.layer, Pin::new_unchecked(&mut this.inner))
        }
    }
}

impl<T> Drop for Scoped<T> {
    fn drop(&mut self) {
        // Match the discriminant in place. is_some() would create an &Option<T> and retag
        // the suspended Freeze coroutine, invalidating its mutable self-borrows.
        let Some(_) = self.inner else { return };
        let _guard = self.layer.enter_mut();
        // Assignment drops the pinned value in place before writing None.
        self.inner = None;
    }
}

impl<F: Future> Future for Scoped<F> {
    type Output = F::Output;

    /// Polls the future with its binding or snapshot.
    ///
    /// # Panics
    ///
    /// Panics if polled again after returning [`Poll::Ready`].
    fn poll(self: Pin<&mut Self>, cx: &mut task::Context<'_>) -> Poll<F::Output> {
        let (layer, mut inner) = self.project();
        let _guard = layer.enter_mut();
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

    /// Polls the stream with its binding or snapshot.
    ///
    /// # Panics
    ///
    /// May panic if the underlying stream is polled again after yielding `None`.
    fn poll_next(self: Pin<&mut Self>, cx: &mut task::Context<'_>) -> Poll<Option<Self::Item>> {
        let (layer, inner) = self.project();
        let _guard = layer.enter_mut();
        inner.as_pin_mut().unwrap().poll_next(cx)
    }

    /// Queries the underlying stream's size hint with its binding or snapshot.
    fn size_hint(&self) -> (usize, Option<usize>) {
        let _guard = self.layer.clone().push();
        self.inner.as_ref().unwrap().size_hint()
    }
}
