# Pumpkin Plugin API Compiler

Pumpkin defines its plugin API in Rust. The compiler reads functions marked with `#[api]` in [pumpkin-plugin-host](../../crates/pumpkin-plugin-host) and event definitions in Pumpkin's core. It generates the WIT interfaces, host glue, and checked-in SDK bindings.

Plugins built against older, supported API versions can run on the same server. The compiler uses frozen contracts and migration rules to generate adapters for those plugins. Changes that need custom behavior are handled in Rust.

Cargo runs the compiler when you build the host. If you're changing the API, run this check from the repository root before opening a PR.

```sh
cargo run --locked -p pumpkin-codegen -- api check
```
