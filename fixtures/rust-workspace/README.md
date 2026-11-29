# rust-workspace

A small Cargo workspace for Rust intellisense (issue #453): two crates, a trait (`shapes::Shape`) implemented in both of them, and some std (`HashMap`, `String`).

- `crates/shapes`: the `Shape` trait, `Circle` (implements it) and `total_area`.
- `crates/app`: `Square` (implements `Shape` from the other crate) and a `main` that uses both and `std::collections::HashMap`.

To run it: `cargo run -p app` in this folder.

rust-analyzer's real-server tests (`crates/lsp-client/tests/rust_analyzer.rs`) copy it to a scratch folder and check definition, references, implementations, hover, completion and diagnostics against it. They skip when rust-analyzer isn't installed.
