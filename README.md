# Scopes

[![crates.io](https://img.shields.io/crates/v/scopes.svg)](https://crates.io/crates/scopes)
[![Documentation](https://docs.rs/scopes/badge.svg)](https://docs.rs/scopes)
[![CI](https://github.com/monotelemetry/scopes/actions/workflows/ci.yml/badge.svg)](https://github.com/monotelemetry/scopes/actions/workflows/ci.yml)

Typed scoped values for synchronous and asynchronous Rust.

Bind process-local values to static [`Key`]s without tying code to a specific async runtime or serializing values to strings. The crate uses only the standard library by default, with an optional `stream` feature for [`futures_core::Stream`].

## Getting started

```shell
cargo add scopes
```

```rust
use scopes::Key;
use scopes::Scope;
use scopes::ScopedExt;

static USER: Key<String> = Key::new();
static ATTEMPT: Key<u32> = Key::new();

fn main() {
    let _user = Scope::bind(USER.value("alice".to_owned()));
    {
        let _attempt = Scope::bind(ATTEMPT.value(1));
        assert_eq!(USER.get().as_deref(), Some("alice"));
        assert_eq!(ATTEMPT.get(), Some(1));
    }
    assert_eq!(ATTEMPT.get(), None);

    let retry = (|| (USER.get(), ATTEMPT.get())).bind(ATTEMPT.value(2));
    assert_eq!(retry(), (Some("alice".to_owned()), Some(2)));

    let isolated = Scope::new().with(ATTEMPT.value(2));
    let callback = (|| (USER.get(), ATTEMPT.get())).in_scope(isolated);
    assert_eq!(callback(), (None, Some(2)));
}
```

## Binding and propagation

Declare each key as a `static`. Read its active value with `KEY.get()` when the value implements `Clone`, or borrow it from a snapshot with `scope.get(&KEY)`.

| Bindings            | Synchronous block               | Future, stream or closure     |
| :------------------ | :------------------------------ | :---------------------------- |
| Replace one key     | `Scope::bind(KEY.value(value))` | `work.bind(KEY.value(value))` |
| Hide one key        | `Scope::bind(KEY.unset())`      | `work.bind(KEY.unset())`      |
| Activate a snapshot | `scope.enter()`                 | `work.in_scope(scope)`        |

`Scope::bind`, `work.bind` and `scope.with` accept any value that implements `Into<Binding>`. Drop synchronous guards before awaiting. Import `ScopedExt` to wrap work. A single binding inherits the caller's other values at each poll, stream size hint, cancellation or closure call. A snapshot hides all keys absent from it. Use `work.in_current_scope()` before spawning to capture the caller's bindings.

When `a` and `b` bind the same key, `scope.with(a).with(b)` stores `b`. Wrapping work nests the bindings, so `work.bind(a).bind(b)` sees `a`. To replace a value in a snapshot, use `work.in_scope(scope.with(a))`.

## Development

The minimum supported Rust version is 1.91.0. Run `cargo x check` and `cargo x test` for the workspace. Run `cargo x lint` with nightly Rust, `rustfmt`, `clippy`, `taplo`, `typos`, and `hawkeye` installed, and `cargo x miri` for Miri verification.

## License

Copyright 2026 MonoTelemetry Developers

Licensed under the [Apache License, Version 2.0](LICENSE).
