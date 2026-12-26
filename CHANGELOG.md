# Changelog

## v0.0.2 (2026-12-26)

- Reject coercions that change the value type of a `Key<T>` at compile time. These coercions could cause `get()` to return `None` for a bound key.

## v0.0.1 (2026-12-26)

- Bind typed values with `Key::bind` and enter immutable snapshots with `Scope::enter`.
- Bind futures and closures to the current scope with `in_current_scope()` or to a saved snapshot with `in_scope(scope)`.
- Enable the optional `stream` feature to use both methods on streams. The default build has no dependencies.
