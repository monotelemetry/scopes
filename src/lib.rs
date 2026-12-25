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

use std::any::Any;
use std::cell::RefCell;
use std::future::Future;
use std::iter;
use std::marker::PhantomData;
use std::pin::Pin;
use std::ptr;
use std::rc::Rc;
use std::sync::Arc;
use std::task;
use std::task::Poll;

#[cfg(feature = "stream")]
use futures_core::Stream;

pub struct Key<T> {
    id: u8,
    marker: PhantomData<fn() -> T>,
}

impl<T> Key<T> {
    pub const fn new() -> Self {
        Self {
            id: 0,
            marker: PhantomData,
        }
    }
}

impl<T> Default for Key<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Send + Sync + 'static> Key<T> {
    pub fn bind(&'static self, value: T) -> ScopeGuard {
        let entry = Entry {
            id: &self.id,
            value: Arc::new(value),
        };
        let scope = Scope::current().insert(entry.clone());
        push(scope, Some(entry))
    }
}

#[derive(Clone)]
struct Entry {
    id: &'static u8,
    value: Arc<dyn Any + Send + Sync>,
}

#[derive(Clone, Default)]
#[must_use = "Enter the returned scope or bind it to work."]
pub struct Scope(Option<Arc<[Entry]>>);

struct Frame {
    id: usize,
    scope: Scope,
    binding: Option<Entry>,
}

thread_local! {
    static CURRENT: RefCell<Vec<Frame>> = const { RefCell::new(Vec::new()) };
}

fn push(scope: Scope, binding: Option<Entry>) -> ScopeGuard {
    let id = CURRENT
        .try_with(|slot| {
            let mut stack = slot.borrow_mut();
            let id = stack.last().map_or(0, |frame| frame.id + 1);
            stack.push(Frame { id, scope, binding });
            id
        })
        .ok();
    ScopeGuard {
        id,
        thread: PhantomData,
    }
}

#[must_use = "Keep the guard alive for the synchronous scope. Drop it before awaiting."]
pub struct ScopeGuard {
    id: Option<usize>,
    thread: PhantomData<Rc<()>>,
}

impl Drop for ScopeGuard {
    fn drop(&mut self) {
        let Some(id) = self.id else { return };
        let _ = CURRENT.try_with(|slot| {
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
        });
    }
}

impl AsRef<Scope> for Scope {
    fn as_ref(&self) -> &Scope {
        self
    }
}

impl Scope {
    pub const fn new() -> Self {
        Self(None)
    }

    #[inline]
    pub fn current() -> Self {
        CURRENT
            .try_with(|slot| slot.borrow().last().map(|frame| frame.scope.clone()))
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    #[inline]
    pub fn get<T: Send + Sync + 'static>(&self, key: &'static Key<T>) -> Option<&T> {
        self.0
            .as_ref()?
            .iter()
            .find(|e| ptr::eq(e.id, &key.id))?
            .value
            .downcast_ref()
    }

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

    pub fn enter(&self) -> ScopeGuard {
        push(self.clone(), None)
    }
}

pub trait InScope<K: ?Sized = ()>: Sized {
    type Scoped;

    fn with_scope(self, scope: impl Into<Scope>) -> Self::Scoped;

    fn in_scope(self) -> Self::Scoped {
        self.with_scope(Scope::current())
    }
}

impl<F: Future> InScope for F {
    type Scoped = Scoped<F>;

    fn with_scope(self, scope: impl Into<Scope>) -> Self::Scoped {
        Scoped::new(scope.into(), self)
    }
}

#[cfg(feature = "stream")]
impl<S: Stream> InScope<dyn Stream<Item = S::Item>> for S {
    type Scoped = Scoped<S>;

    fn with_scope(self, scope: impl Into<Scope>) -> Self::Scoped {
        Scoped::new(scope.into(), self)
    }
}

impl<'a, F, R> InScope<dyn FnOnce() -> R + Send + 'a> for F
where
    F: FnOnce() -> R + Send + 'a,
{
    type Scoped = Box<dyn FnOnce() -> R + Send + 'a>;

    fn with_scope(self, scope: impl Into<Scope>) -> Self::Scoped {
        let scope = scope.into();
        Box::new(move || {
            let _guard = scope.enter();
            self()
        })
    }
}

#[must_use]
pub struct Scoped<T> {
    scope: Scope,
    inner: Option<T>,
}

impl<T> Scoped<T> {
    fn new(scope: Scope, inner: T) -> Self {
        Self {
            scope,
            inner: Some(inner),
        }
    }

    pub fn scope(&self) -> &Scope {
        &self.scope
    }

    fn project(self: Pin<&mut Self>) -> (&Scope, Pin<&mut Option<T>>) {
        // SAFETY: Scoped<T> is Unpin only when T is. Poll and Drop only replace inner in place.
        #[expect(unsafe_code, reason = "structural pin projection of Scoped::inner")]
        unsafe {
            let this = self.get_unchecked_mut();
            (&this.scope, Pin::new_unchecked(&mut this.inner))
        }
    }
}

impl<T> Drop for Scoped<T> {
    fn drop(&mut self) {
        // Match the discriminant without borrowing a suspended future that may hold self-borrows.
        let Some(_) = self.inner else { return };
        let _guard = self.scope.enter();
        self.inner = None;
    }
}

impl<F: Future> Future for Scoped<F> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut task::Context<'_>) -> Poll<F::Output> {
        let (scope, mut inner) = self.project();
        let _guard = scope.enter();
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
impl<S: Stream> Stream for Scoped<S> {
    type Item = S::Item;

    fn poll_next(self: Pin<&mut Self>, cx: &mut task::Context<'_>) -> Poll<Option<Self::Item>> {
        let (scope, inner) = self.project();
        let _guard = scope.enter();
        inner.as_pin_mut().unwrap().poll_next(cx)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let _guard = self.scope.enter();
        self.inner.as_ref().unwrap().size_hint()
    }
}
