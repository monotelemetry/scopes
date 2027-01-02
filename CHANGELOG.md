# Changelog

## v0.1.0 (2027-01-02)

- Replace `key.bind(value)` with `Scope::bind(key.value(value))`. Use `key.unset()` to hide one inherited binding. Declare keys as `static` so all users share the same identity.
- Use `.bind(binding)` on a future, closure or stream to override one key while inheriting the other bindings at execution time. Use `.in_scope(scope)` or `.in_current_scope()` to carry a complete snapshot.
- Merge nested bindings when taking a snapshot and restore the surrounding scope after each call or poll.

## v0.0.2 (2026-12-26)

- Reject coercions that change the value type of a `Key<T>` at compile time. These coercions could cause `get()` to return `None` for a bound key.

## v0.0.1 (2026-12-26)

- Bind typed values with `Key::bind` and enter immutable snapshots with `Scope::enter`.
- Bind futures and closures to the current scope with `in_current_scope()` or to a saved snapshot with `in_scope(scope)`.
- Enable the optional `stream` feature to use both methods on streams. The default build has no dependencies.
