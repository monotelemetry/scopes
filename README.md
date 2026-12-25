# ScopeLocal

[![crates.io](https://img.shields.io/crates/v/scopelocal.svg)](https://crates.io/crates/scopelocal)
[![Documentation](https://docs.rs/scopelocal/badge.svg)](https://docs.rs/scopelocal)
[![CI](https://github.com/monotelemetry/scopes/actions/workflows/ci.yml/badge.svg)](https://github.com/monotelemetry/scopes/actions/workflows/ci.yml)

Typed scope-local values for synchronous and asynchronous Rust.

Bind process-local values to static [`Key`]s without tying code to a specific async runtime or serializing values to strings. The crate uses only the standard library by default, with an optional `stream` feature for [`futures_core::Stream`].

## Getting started

```shell
cargo add scopelocal
```

```rust
use scopelocal::Key;
use scopelocal::Scope;
use scopelocal::ScopedExt;

static USER: Key<String> = Key::new();
static ATTEMPT: Key<u32> = Key::new();

fn main() {
    let _user = USER.bind("alice".to_owned());
    {
        let _attempt = ATTEMPT.bind(1);
        assert_eq!(USER.get().as_deref(), Some("alice"));
        assert_eq!(ATTEMPT.get(), Some(1));
    }
    assert_eq!(ATTEMPT.get(), None);

    let isolated = Scope::new().with(&ATTEMPT, 2);
    let callback = (|| (USER.get(), ATTEMPT.get())).with_scope(isolated);
    assert_eq!(callback(), (None, Some(2)));
}
```

## Binding and propagation

- **Static keys**: Declare each key as a `static` item (`static USER: Key<User> = Key::new();`). Distinct `static` keys of the same value type have distinct identities.
- **Synchronous overlays vs. full snapshots**: `KEY.bind(value)` overlays one binding onto [`Scope::current()`] until the returned `ScopeGuard` is dropped, including out-of-order guard drops. `scope.enter()` activates that complete [`Scope`] snapshot on the current thread, hiding outer bindings absent from `scope`. Drop guards before any `.await`.
- **Reading values**: Call `KEY.get()` when `T: Clone`, or inspect a captured snapshot directly with `scope.get(&KEY)` without cloning `T`.
- **Futures, streams, and closures**: Import [`ScopedExt`] and call `work.in_current_scope()` before spawning to capture `Scope::current()`, or `work.with_scope(scope)` to bind an explicit snapshot. `Scoped<T>` enters its bound snapshot on each poll (and `Stream::size_hint`) and while dropping the inner future or stream on completion or cancellation, restoring the worker thread's previous scope afterward.

## Development

The minimum supported Rust version is 1.91.0. Run `cargo x check` and `cargo x test` for the workspace. Run `cargo x lint` with nightly Rust, `rustfmt`, `clippy`, `taplo`, `typos`, and `hawkeye` installed, and `cargo x miri` for Miri verification.

## License

Copyright 2026 MonoTelemetry Developers

Licensed under the [Apache License, Version 2.0](LICENSE).
