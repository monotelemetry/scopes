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

use std::cell::Cell;
use std::future::pending;
use std::future::poll_fn;
use std::marker::PhantomPinned;
use std::panic::AssertUnwindSafe;
use std::panic::catch_unwind;
use std::pin::Pin;
use std::pin::pin;
use std::task::Context;
use std::task::Poll;
use std::task::Waker;

#[cfg(feature = "stream")]
use futures_core::Stream;
use scopes::Key;
use scopes::Scope;
use scopes::ScopedExt;

static USER: Key<&str> = Key::new();
static JOB: Key<&str> = Key::new();

#[test]
fn keys_distinguish_same_typed_values_and_updates_are_local() {
    let root = Scope::new().with(&USER, "alice").with(&JOB, "import");
    let child = root.with(&USER, "bob").without(&JOB);
    assert_eq!(child.get(&USER), Some(&"bob"));
    assert_eq!(child.get(&JOB), None);
    assert_eq!(root.get(&USER), Some(&"alice"));
    assert_eq!(root.get(&JOB), Some(&"import"));
    {
        let _root = root.enter();
        {
            let _child = child.enter();
            assert_eq!(Scope::current().get(&USER), Some(&"bob"));
            assert_eq!(Scope::current().get(&JOB), None);
        }
        assert_eq!(Scope::current().get(&JOB), Some(&"import"));
    }
    assert_eq!(Scope::current().get(&JOB), None);
}

#[test]
fn key_get_clones_the_innermost_visible_binding() {
    static NAME: Key<String> = Key::new();

    assert_eq!(NAME.get(), None);
    let outer = NAME.bind("alice".into());
    let inner = NAME.bind("bob".into());
    let captured = NAME.get();
    {
        let _isolated = Scope::new().enter();
        assert_eq!(NAME.get(), None);
    }
    assert_eq!(NAME.get().as_deref(), Some("bob"));
    drop(inner);
    assert_eq!(NAME.get().as_deref(), Some("alice"));
    drop(outer);
    assert_eq!(NAME.get(), None);
    assert_eq!(captured.as_deref(), Some("bob"));
}

#[test]
fn dropping_an_outer_guard_reveals_only_live_bindings() {
    let base = USER.bind("alice");
    let middle = Scope::new().with(&USER, "bob").enter();
    let inner = JOB.bind("import");
    let captured = Scope::current();
    drop(middle);
    assert_eq!(Scope::current().get(&USER), Some(&"alice"));
    assert_eq!(Scope::current().get(&JOB), Some(&"import"));
    let newest = JOB.bind("export");
    drop(inner);
    drop(base);
    assert_eq!(Scope::current().get(&JOB), Some(&"export"));
    assert_eq!(Scope::current().get(&USER), None);
    drop(newest);
    assert_eq!(Scope::current().get(&JOB), None);
    assert_eq!(captured.get(&USER), Some(&"bob"));
    assert_eq!(captured.get(&JOB), Some(&"import"));
}

#[test]
fn a_snapshot_keeps_captured_values_after_an_outer_binding_expires() {
    let user = USER.bind("alice");
    let snapshot = Scope::current().with(&JOB, "export");
    let active = snapshot.enter();
    drop(user);
    assert_eq!(Scope::current().get(&USER), Some(&"alice"));
    assert_eq!(Scope::current().get(&JOB), Some(&"export"));
    drop(active);
    assert_eq!(Scope::current().get(&USER), None);
    assert_eq!(Scope::current().get(&JOB), None);
}

fn poll_once<T>(future: Pin<&mut impl Future<Output = T>>) -> Poll<T> {
    future.poll(&mut Context::from_waker(Waker::noop()))
}

fn job(id: &'static str) -> impl Future<Output = ()> {
    let _guard = JOB.bind(id);
    let mut first = true;
    poll_fn(move |cx| {
        assert_eq!(Scope::current().get(&JOB), Some(&id));
        if first {
            first = false;
            cx.waker().wake_by_ref();
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    })
    .in_current_scope()
}

#[test]
fn interleaved_tasks_keep_their_snapshot_when_moving_between_threads() {
    let mut a = Box::pin(job("a"));
    let mut b = pin!(job("b"));
    let _guard = JOB.bind("outer");
    assert!(poll_once(a.as_mut()).is_pending());
    assert!(poll_once(b.as_mut()).is_pending());
    std::thread::spawn(move || {
        assert_eq!(Scope::current().get(&JOB), None);
        assert!(poll_once(a.as_mut()).is_ready());
        assert_eq!(Scope::current().get(&JOB), None);
    })
    .join()
    .unwrap();
    assert!(poll_once(b.as_mut()).is_ready());
    assert_eq!(Scope::current().get(&JOB), Some(&"outer"));
}

#[test]
fn cancellation_drops_the_future_in_its_snapshot_before_or_after_polling() {
    struct Record<'a>(&'a mut Option<&'static str>);

    impl Drop for Record<'_> {
        fn drop(&mut self) {
            *self.0 = Scope::current().get(&JOB).copied();
        }
    }

    let _guard = JOB.bind("caller");
    for started in [false, true] {
        let mut seen = None;
        let record = Record(&mut seen);
        {
            let task = async move {
                pending::<()>().await;
                drop(record);
            }
            .in_scope(Scope::new().with(&JOB, "task"));
            if started {
                assert!(poll_once(pin!(task)).is_pending());
            }
        }
        assert_eq!(seen, Some("task"));
        assert_eq!(Scope::current().get(&JOB), Some(&"caller"));
    }
}

#[test]
fn cancelling_a_repolled_future_preserves_its_mutable_self_borrow() {
    struct Borrow<'a>(&'a mut usize);

    impl Drop for Borrow<'_> {
        fn drop(&mut self) {
            *self.0 += 1;
            assert_eq!(*self.0, 2);
            assert_eq!(Scope::current().get(&JOB), Some(&"task"));
        }
    }

    let task = async {
        let mut value = 0;
        let borrow = Borrow(&mut value);
        // Transition from Reserved to Active under Tree Borrows before suspension.
        *borrow.0 += 1;
        pending::<()>().await;
        drop(borrow);
    };
    let mut task = pin!(task.in_scope(Scope::new().with(&JOB, "task")));
    assert!(poll_once(task.as_mut()).is_pending());
    assert!(poll_once(task.as_mut()).is_pending());
}

#[test]
fn panicking_poll_restores_both_the_caller_and_the_task() {
    struct Panics<'a>(&'a Cell<Option<&'static str>>);

    impl Future for Panics<'_> {
        type Output = ();

        fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<()> {
            self.0.set(JOB.get());
            panic!("poll");
        }
    }

    impl Drop for Panics<'_> {
        fn drop(&mut self) {
            self.0.set(JOB.get());
        }
    }

    let _guard = JOB.bind("caller");
    let seen = Cell::new(None);
    let mut task = Box::pin(Panics(&seen).in_scope(Scope::new().with(&JOB, "task")));
    let result = catch_unwind(AssertUnwindSafe(|| poll_once(task.as_mut())));
    assert!(result.is_err());
    assert_eq!(seen.take(), Some("task"));
    assert_eq!(JOB.get(), Some("caller"));
    drop(task);
    assert_eq!(seen.get(), Some("task"));
    assert_eq!(JOB.get(), Some("caller"));
}

#[test]
fn bound_future_is_polled_inline() {
    let marker = 0u8;
    let probe = poll_fn(move |_| Poll::Ready(std::ptr::from_ref(&marker).addr()));
    let mut task = pin!(probe.in_current_scope());
    let bound = task.as_ref().get_ref();
    let start = std::ptr::from_ref(bound).addr();
    let range = start..start + size_of_val(bound);
    assert!(matches!(poll_once(task.as_mut()), Poll::Ready(addr) if range.contains(&addr)));
}

#[test]
fn completing_or_cancelling_drops_the_pinned_future_in_place() {
    struct Probe<'a> {
        address: Cell<Option<usize>>,
        seen: &'a Cell<Option<&'static str>>,
        #[expect(dead_code, reason = "opts out of Unpin to test pinned drop in place")]
        pin: PhantomPinned,
    }

    impl Future for Probe<'_> {
        type Output = ();

        fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
            let address = std::ptr::from_ref(&*self).addr();
            if let Some(first) = self.address.get() {
                assert_eq!(first, address);
                return Poll::Ready(());
            }
            self.address.set(Some(address));
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    }

    impl Drop for Probe<'_> {
        fn drop(&mut self) {
            assert_eq!(self.address.get(), Some(std::ptr::from_ref(self).addr()));
            self.seen.set(Scope::current().get(&JOB).copied());
        }
    }

    let _guard = JOB.bind("caller");
    for complete in [false, true] {
        let seen = Cell::new(None);
        let probe = Probe {
            address: Cell::new(None),
            seen: &seen,
            pin: PhantomPinned,
        };
        let mut task = Box::pin(probe.in_scope(Scope::new().with(&JOB, "task")));
        assert!(poll_once(task.as_mut()).is_pending());
        assert_eq!(seen.get(), None);
        if complete {
            assert!(poll_once(task.as_mut()).is_ready());
            assert_eq!(seen.take(), Some("task"));
        }
        drop(task);
        assert_eq!(seen.take(), if complete { None } else { Some("task") });
        assert_eq!(Scope::current().get(&JOB), Some(&"caller"));
    }
}

#[test]
fn a_closure_captures_at_binding_time_and_restores_the_worker() {
    let callback = {
        let _guard = JOB.bind("submitted");
        (|| Scope::current().get(&JOB).copied()).in_current_scope()
    };
    std::thread::spawn(move || {
        let _guard = JOB.bind("worker");
        assert_eq!(callback(), Some("submitted"));
        assert_eq!(Scope::current().get(&JOB), Some(&"worker"));
    })
    .join()
    .unwrap();
}

#[cfg(feature = "stream")]
#[test]
fn streams_use_the_bound_snapshot_for_each_poll_and_drop() {
    struct Events<'a> {
        seen: &'a Cell<Option<&'static str>>,
        address: Cell<Option<usize>>,
        #[expect(dead_code, reason = "opts out of Unpin to test pinned drop in place")]
        pin: PhantomPinned,
    }

    impl Stream for Events<'_> {
        type Item = &'static str;

        fn poll_next(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            let address = std::ptr::from_ref(&*self).addr();
            if let Some(previous) = self.address.replace(Some(address)) {
                assert_eq!(address, previous);
            }
            Poll::Ready(Scope::current().get(&JOB).copied())
        }

        fn size_hint(&self) -> (usize, Option<usize>) {
            assert_eq!(Scope::current().get(&JOB), Some(&"stream"));
            (1, None)
        }
    }

    impl Drop for Events<'_> {
        fn drop(&mut self) {
            assert_eq!(self.address.get(), Some(std::ptr::from_ref(self).addr()));
            self.seen.set(Scope::current().get(&JOB).copied());
        }
    }

    let seen = Cell::new(None);
    let _guard = JOB.bind("caller");
    let events = Events {
        seen: &seen,
        address: Cell::new(None),
        pin: PhantomPinned,
    };
    let mut stream = Box::pin(events.in_scope(Scope::new().with(&JOB, "stream")));
    assert_eq!(stream.size_hint(), (1, None));
    for _ in 0..2 {
        let item = stream
            .as_mut()
            .poll_next(&mut Context::from_waker(Waker::noop()));
        assert_eq!(item, Poll::Ready(Some("stream")));
        assert_eq!(Scope::current().get(&JOB), Some(&"caller"));
    }
    drop(stream);
    assert_eq!(seen.get(), Some("stream"));
    assert_eq!(Scope::current().get(&JOB), Some(&"caller"));
}
