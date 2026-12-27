# Repository Guidelines

Read [AGENTS.md](https://github.com/monotelemetry/.github/blob/main/AGENTS.md) and [DESIGN.md](https://github.com/monotelemetry/.github/blob/main/DESIGN.md) from `monotelemetry/.github`. Prefer a local checkout of that repository when available.

Keep scope binding independent of the values it carries. This standalone crate has no knowledge of event fields, emitters or wire protocols.

Keep documented workflows synchronized with structural changes, and run `cargo x check`, `cargo x test`, and `cargo x lint` before submitting work.

## Workspace Layout

| Directory           | Package             | Purpose                                                                                             |
| :------------------ | :------------------ | :-------------------------------------------------------------------------------------------------- |
| `scopes`            | `scopes`            | Core library crate providing `Key`, `Scope`, `ScopeGuard`, `Scoped`, and `ScopedExt`.               |
| `tests-integration` | `tests-integration` | End-to-end synchronous guard, `Future`, `Stream`, and cross-thread closure tests (`publish = false`). |
| `xtask`             | `x`                 | Workspace automation entrypoint exposed via the `cargo x` alias in `.cargo/config.toml`.            |

## Workflows

Use `cargo x` as the single entrypoint for repository checks and automation:

```shell
cargo x check        # Check scopes without default features and workspace targets with all features
cargo x test         # Run no-default-features and all-features tests across the workspace
cargo x lint         # Run nightly rustfmt, clippy, taplo, typos, hawkeye, and docsrs rustdoc checks
cargo x lint --fix   # Automatically apply rustfmt, clippy, taplo, and hawkeye fixes
cargo x miri         # Run Miri memory-safety checks under Stacked Borrows and Tree Borrows
```

`cargo x lint` and `cargo x miri` require a `nightly` toolchain (`rustfmt`, `clippy`, `miri`, `rust-src`). CI also verifies the workspace MSRV (`rust-version` in `Cargo.toml`) and `stable` across Linux, macOS, and Windows.

## Rust Style

- **Modules and imports**: Order module headers as inner `#![...]` attributes (`#![cfg_attr(docsrs, feature(doc_cfg))]`, `#![deny(missing_docs)]`), `//!` docs, `use` imports (`group_imports = "StdExternalCrate"`, `imports_granularity = "Item"`), out-of-line `mod` declarations, and items. Use `<module>/mod.rs` for multi-file modules, and do not split cohesive files prematurely. Group `mod` declarations with blank lines between `pub mod`, private `mod` with immediate `pub use self::...;` re-exports, and implementation-only private `mod` (`#[cfg(test)]` last), sorted alphabetically within each group; re-export subsystem interfaces from `mod.rs` and attach `#[cfg]` gates at module boundaries when possible. Place shared `use` imports at the top of the enclosing module, while keeping a `use` local to a function, block, or `match` arm when scoping avoids trait method ambiguity, isolates heavy helper-only namespaces, or keeps imports inside a `#[cfg(...)]` or `#[test]` item without `#[cfg]`-gating header imports or adding artificial test modules. Never spell `crate::...`, `super::...`, or `self::...` inline in expressions or type signatures: import intra-crate items via `use crate::...`, avoid `use super::...` and private `use self::...`, and reserve `use super::*;` for `#[cfg(test)]` and colocated benchmark modules. Inline `std::...`, `core::...`, or `<external_crate>::...` paths are welcome whenever simpler (one-off calls, avoiding `#[cfg]`-gated imports, or disambiguating collisions such as `core::error::Error`). Preserve original names with meaningful module or crate qualification (`io::Error`, `fs::read`, `process::Command`, `atomic::Ordering`), and avoid `use ... as ...` aliases except `use ...::Trait as _;`.
- **Visibility**: Use three visibility tiers: private by default, plain `pub` inside private ancestor module trees, and `pub(crate)` for internal fields, constructors, or helpers reachable through `pub mod` or `pub use` re-exported types. Avoid `pub(super)` and `pub(in ...)`, and never widen visibility solely for cross-module tests.
- **Types, traits, and lints**: Name items by concrete role, keep a type and its primary `impl` together (public API before private helpers), and reserve `len` and `is_empty` for collection or slice-like views. Use `new` (with `Default` when parameterless and `const fn` when trivial), `with_*` for alternative required inputs or immutable derivations, and `*Builder` for multi-option construction. Do not prefix struct, union, or enum-variant fields with `_` to silence warnings (which obscures construction sites and bypasses stale-lint checks); keep descriptive names and add `#[expect(dead_code, reason = "...")]` on unread ownership or guard fields, while keeping `_param` for unused parameters and `let _guard = ...;` for local RAII guards. Omit `PartialEq` and `Eq` when field equality would expose internal layout or history, avoid unnecessary generic bounds on custom `Debug` impls, reserve `#[must_use = "..."]` for lazy iterators or futures, guards, non-`Result` outcome or report types whose dismissal silently loses failures or resources, and `&self` methods easily mistaken for mutators (omitting routine `#[must_use]` on getters and consuming builders), and use `#[expect(..., reason = "...")]` instead of `#[allow(...)]` except when reachability genuinely varies across feature or toolchain matrices (with an explanatory comment). Every `unsafe` block must carry an explicit `// SAFETY:` comment explaining why its invariants hold, with `#[expect(unsafe_code, reason = "...")]` scoped narrowly to that item or expression.
- **Control flow and errors**: Keep abstractions at signatures, cohesive types, and module boundaries; inside functions, prefer linear control flow with guard returns, explicit `match` or `if let`, and explicit `for` loops for multi-step or fallible logic over premature helpers or uncontracted defensive glue. Use `Result` (keeping failing mutations atomic when practical) for recoverable errors, empty values or `Option` for absent queries, and fail-fast panics for broken invariants.

## Documentation

- Keep each Markdown prose paragraph and list item on a single source line, use repository-relative links for intra-repository references, and format Markdown tables with aligned columns and left-aligned delimiters (`| :--- |`).
- Document caller-observable contracts in `//!` and `///` comments without leaking implementation details, ensuring clean builds under `RUSTDOCFLAGS="-Dwarnings --cfg docsrs"`. Use noun phrases for types, third-person present-tense verbs for operations, and public API labels on intra-doc links.
- Include `# Errors`, `# Cancellation`, `# Panics`, `# Safety`, and trailing `# Examples` (with visible imports) only when applicable, explaining simple return values in the summary or body.
- Reserve `//` comments for non-obvious invariants, `// SAFETY:` preconditions, or subtle pin/borrow rules rather than restating code.
- Ensure all `.rs`, `.toml`, `.yaml`, and `.yml` files carry the Apache-2.0 license header checked by `hawkeye` (`licenserc.toml`).

## Testing

- Exercise observable contracts through public APIs in `tests-integration`, and keep `#[cfg(test)]` unit tests next to the implementation strictly for private invariants that black-box tests cannot reach.
- Every test must guard a realistic regression without mirroring literals, trivial control flow, static type guarantees, or non-contract `Debug` wording.
- Avoid test-only production hooks, and coordinate concurrent tests deterministically instead of sleeping.

## Pull Requests

- Sign off and GPG-sign every Git commit (`git commit -s -S`).
- Format commit subjects and pull request titles using Conventional Commits (`<type>[optional scope]: <description>`) matching `.github/semantic.yml`.
- Keep pull request descriptions concise and self-contained, using a `Summary` section for routine changes and adding `Design Notes` only when the design needs explanation.
