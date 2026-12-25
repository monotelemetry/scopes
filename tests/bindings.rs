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
use scopes::InScope;
use scopes::Key;
use scopes::Scope;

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
    root.run(|| {
        child.run(|| {
            assert_eq!(Scope::current().get(&USER), Some(&"bob"));
            assert_eq!(Scope::current().get(&JOB), None);
        });
        assert_eq!(Scope::current().get(&JOB), Some(&"import"));
    });
    assert_eq!(Scope::current().get(&JOB), None);
}

#[test]
fn dropping_an_outer_guard_reveals_only_live_bindings() {
    let base = USER.enter("alice");
    let middle = Scope::new().with(&USER, "bob").enter();
    let inner = JOB.enter("import");
    let captured = Scope::current();
    drop(middle);
    assert_eq!(Scope::current().get(&USER), Some(&"alice"));
    assert_eq!(Scope::current().get(&JOB), Some(&"import"));
    let newest = JOB.enter("export");
    drop(inner);
    drop(base);
    assert_eq!(Scope::current().get(&JOB), Some(&"export"));
    assert_eq!(Scope::current().get(&USER), None);
    drop(newest);
    assert_eq!(Scope::current().get(&JOB), None);
    assert_eq!(captured.get(&USER), Some(&"bob"));
    assert_eq!(captured.get(&JOB), Some(&"import"));
}

fn poll_once<T>(future: Pin<&mut impl Future<Output = T>>) -> Poll<T> {
    future.poll(&mut Context::from_waker(Waker::noop()))
}

fn job(id: &'static str) -> impl Future<Output = ()> {
    let _guard = JOB.enter(id);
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
    .in_scope()
}

#[test]
fn interleaved_tasks_keep_their_snapshot_when_moving_between_threads() {
    let mut a = Box::pin(job("a"));
    let mut b = Box::pin(job("b"));
    let _guard = JOB.enter("outer");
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

    let _guard = JOB.enter("caller");
    for started in [false, true] {
        let mut seen = None;
        let record = Record(&mut seen);
        {
            let task = async move {
                pending::<()>().await;
                drop(record);
            }
            .with_scope(Scope::new().with(&JOB, "task"));
            if started {
                assert!(poll_once(pin!(task)).is_pending());
            }
        }
        assert_eq!(seen, Some("task"));
        assert_eq!(Scope::current().get(&JOB), Some(&"caller"));
    }
}

#[test]
fn panicking_poll_restores_the_caller() {
    let _guard = JOB.enter("caller");
    let result = catch_unwind(AssertUnwindSafe(|| {
        let task = async {
            assert_eq!(Scope::current().get(&JOB), Some(&"task"));
            panic!("poll");
        }
        .with_scope(Scope::new().with(&JOB, "task"));
        let _ = poll_once(pin!(task));
    }));
    assert!(result.is_err());
    assert_eq!(Scope::current().get(&JOB), Some(&"caller"));
}

#[test]
fn bound_future_is_polled_inline() {
    let marker = 0u8;
    let probe = poll_fn(move |_| Poll::Ready(std::ptr::from_ref(&marker).addr()));
    let mut task = pin!(probe.in_scope());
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
        _pin: PhantomPinned,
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

    let _guard = JOB.enter("caller");
    for complete in [false, true] {
        let seen = Cell::new(None);
        let probe = Probe {
            address: Cell::new(None),
            seen: &seen,
            _pin: PhantomPinned,
        };
        let mut task = Box::pin(probe.with_scope(Scope::new().with(&JOB, "task")));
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
        let _guard = JOB.enter("submitted");
        (|| Scope::current().get(&JOB).copied()).in_scope()
    };
    std::thread::spawn(move || {
        let _guard = JOB.enter("worker");
        assert_eq!(callback(), Some("submitted"));
        assert_eq!(Scope::current().get(&JOB), Some(&"worker"));
    })
    .join()
    .unwrap();
}

#[cfg(feature = "stream")]
#[test]
fn streams_use_the_bound_snapshot_for_each_poll_and_drop() {
    struct Events<'a>(&'a Cell<Option<&'static str>>);

    impl Stream for Events<'_> {
        type Item = &'static str;

        fn poll_next(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            Poll::Ready(Scope::current().get(&JOB).copied())
        }

        fn size_hint(&self) -> (usize, Option<usize>) {
            assert_eq!(Scope::current().get(&JOB), Some(&"stream"));
            (1, None)
        }
    }

    impl Drop for Events<'_> {
        fn drop(&mut self) {
            self.0.set(Scope::current().get(&JOB).copied());
        }
    }

    let seen = Cell::new(None);
    let _guard = JOB.enter("caller");
    let mut stream = Box::pin(Events(&seen).with_scope(Scope::new().with(&JOB, "stream")));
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
