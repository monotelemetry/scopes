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
    let root = Scope::new()
        .with(USER.value("alice"))
        .with(JOB.value("import"));
    let child = root.with(USER.value("bob")).with(JOB.unset());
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
fn unset_hides_one_key_and_snapshots_keep_the_omission() {
    let _user = Scope::bind(USER.value("alice"));
    let hide = Scope::bind(USER.unset());
    let _job = Scope::bind(JOB.value("import"));
    let captured = Scope::current();
    assert_eq!(USER.get(), None);
    assert_eq!(captured.get(&USER), None);
    assert_eq!(captured.get(&JOB), Some(&"import"));
    {
        let _user = Scope::bind(USER.value("bob"));
        assert_eq!(Scope::current().get(&USER), Some(&"bob"));
    }
    assert_eq!(USER.get(), None);
    drop(hide);
    assert_eq!(Scope::current().get(&USER), Some(&"alice"));
    assert_eq!(JOB.get(), Some("import"));
    let _snapshot = captured.enter();
    assert_eq!(USER.get(), None);
}

#[test]
fn unset_is_active_on_poll_and_cancellation() {
    struct CheckDrop;
    impl Drop for CheckDrop {
        fn drop(&mut self) {
            assert_eq!(USER.get(), None);
            assert_eq!(JOB.get(), Some("cleanup"));
        }
    }

    let _user = Scope::bind(USER.value("alice"));
    let work = async {
        let _check = CheckDrop;
        assert_eq!(Scope::current().get(&USER), None);
        assert_eq!(JOB.get(), Some("poll"));
        pending::<()>().await;
    };
    let mut task = Box::pin(work.bind(USER.unset()));
    let _poll = Scope::bind(JOB.value("poll"));
    assert_eq!(poll_once(task.as_mut()), Poll::Pending);
    assert_eq!(USER.get(), Some("alice"));
    let _cleanup = Scope::bind(JOB.value("cleanup"));
    drop(task);
    assert_eq!(USER.get(), Some("alice"));
}

#[test]
fn key_get_clones_the_innermost_visible_binding() {
    static NAME: Key<String> = Key::new();

    assert_eq!(NAME.get(), None);
    let outer = Scope::bind(NAME.value("alice".into()));
    let bob = NAME.value("bob".into());
    assert_eq!(NAME.get().as_deref(), Some("alice"));
    let inner = Scope::bind(bob);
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
fn capturing_multiple_bindings_preserves_the_latest_value_of_each_key() {
    static REGION: Key<&str> = Key::new();
    let _region = Scope::bind(REGION.value("west"));
    let _user = Scope::bind(USER.value("alice"));
    let base = Scope::current();
    let _first = Scope::bind(USER.value("bob"));
    let job = Scope::bind(JOB.value("import"));
    let latest = Scope::bind(USER.value("carol"));
    let snapshot = Scope::current();
    assert_eq!(snapshot.get(&REGION), Some(&"west"));
    assert_eq!(snapshot.get(&USER), Some(&"carol"));
    assert_eq!(snapshot.get(&JOB), Some(&"import"));

    drop(job);
    assert_eq!(Scope::current().get(&JOB), None);
    assert_eq!(Scope::current().get(&USER), Some(&"carol"));
    drop(latest);
    assert_eq!(Scope::current().get(&USER), Some(&"bob"));
    assert_eq!(base.get(&USER), Some(&"alice"));
    assert_eq!(snapshot.get(&JOB), Some(&"import"));
}

#[test]
fn dropping_an_outer_guard_reveals_only_live_bindings() {
    let base = Scope::bind(USER.value("alice"));
    let middle = Scope::new().with(USER.value("bob")).enter();
    let inner = Scope::bind(JOB.value("import"));
    let captured = Scope::current();
    drop(middle);
    assert_eq!(Scope::current().get(&USER), Some(&"alice"));
    assert_eq!(Scope::current().get(&JOB), Some(&"import"));
    let newest = Scope::bind(JOB.value("export"));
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
    let user = Scope::bind(USER.value("alice"));
    let snapshot = Scope::current().with(JOB.value("export"));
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
    let _guard = Scope::bind(JOB.value(id));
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
    let _guard = Scope::bind(JOB.value("outer"));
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

    let _guard = Scope::bind(JOB.value("caller"));
    for started in [false, true] {
        let mut seen = None;
        let record = Record(&mut seen);
        {
            let task = async move {
                pending::<()>().await;
                drop(record);
            }
            .in_scope(Scope::new().with(JOB.value("task")));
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
    let mut task = pin!(task.in_scope(Scope::new().with(JOB.value("task"))));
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

    let _guard = Scope::bind(JOB.value("caller"));
    let seen = Cell::new(None);
    let mut task = Box::pin(Panics(&seen).in_scope(Scope::new().with(JOB.value("task"))));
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

    let _guard = Scope::bind(JOB.value("caller"));
    for complete in [false, true] {
        let seen = Cell::new(None);
        let probe = Probe {
            address: Cell::new(None),
            seen: &seen,
            pin: PhantomPinned,
        };
        let mut task = Box::pin(probe.in_scope(Scope::new().with(JOB.value("task"))));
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
        let _guard = Scope::bind(JOB.value("submitted"));
        (|| Scope::current().get(&JOB).copied()).in_current_scope()
    };
    std::thread::spawn(move || {
        let _guard = Scope::bind(JOB.value("worker"));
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
    let _guard = Scope::bind(JOB.value("caller"));
    let events = Events {
        seen: &seen,
        address: Cell::new(None),
        pin: PhantomPinned,
    };
    let mut stream = Box::pin(
        events
            .bind(JOB.value("stream"))
            .in_scope(Scope::new().with(JOB.value("outer"))),
    );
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

#[test]
fn overlays_read_unrelated_keys_at_each_poll_and_on_cancellation() {
    struct Cleanup;

    impl Drop for Cleanup {
        fn drop(&mut self) {
            assert_eq!(JOB.get(), Some("import"));
            assert_eq!(USER.get(), Some("cleanup"));
        }
    }

    let _caller = Scope::bind(JOB.value("caller"));
    let mut task = {
        let _user = Scope::bind(USER.value("creator"));
        let cleanup = Cleanup;
        let mut expected = ["alice", "bob"].into_iter();
        Box::pin(
            poll_fn(move |_| {
                let _ = &cleanup;
                let name = expected.next().unwrap();
                assert_eq!(JOB.get(), Some("import"));
                assert_eq!(USER.get(), Some(name));
                assert_eq!(Scope::current().get(&USER), Some(&name));
                Poll::<()>::Pending
            })
            .bind(JOB.value("import")),
        )
    };
    for name in ["alice", "bob"] {
        let _user = Scope::bind(USER.value(name));
        assert!(poll_once(task.as_mut()).is_pending());
        assert_eq!(JOB.get(), Some("caller"));
    }
    let _user = Scope::bind(USER.value("cleanup"));
    drop(task);
    assert_eq!(JOB.get(), Some("caller"));
}

#[test]
fn snapshots_replace_values_and_work_enters_the_innermost_binding_last() {
    fn read() -> impl Future<Output = Option<&'static str>> {
        async { USER.get() }.bind(USER.value("local"))
    }

    let base = Scope::new()
        .with(USER.value("alice"))
        .with(USER.value("bob"));
    assert_eq!(base.get(&USER), Some(&"bob"));
    let mut wrapped = pin!(read().bind(USER.value("outer")).in_scope(base.clone()));
    assert_eq!(poll_once(wrapped.as_mut()), Poll::Ready(Some("local")));
    let mut isolated = pin!(
        async { (USER.get(), JOB.get()) }
            .in_scope(base)
            .bind(JOB.value("hidden"))
    );
    assert_eq!(
        poll_once(isolated.as_mut()),
        Poll::Ready((Some("bob"), None))
    );
    assert_eq!(USER.get(), None);
}

#[test]
fn closures_shadow_only_the_bound_key_on_the_receiving_thread() {
    let read = (|| (USER.get(), JOB.get())).bind(JOB.value("import"));
    std::thread::spawn(move || {
        let _user = Scope::bind(USER.value("worker"));
        let _job = Scope::bind(JOB.value("worker"));
        assert_eq!(read(), (Some("worker"), Some("import")));
        assert_eq!(JOB.get(), Some("worker"));
    })
    .join()
    .unwrap();
}
