# Pumpkin Plugin API Compiler

The compiler reads `#[api]` declarations in [pumpkin-plugin-host](../../crates/pumpkin-plugin-host) and event definitions in Pumpkin's core. It generates WIT interfaces, host glue, and SDK bindings.

See the [Plugin API Compiler guide](https://docs.pumpkinmc.org/developer/plugins/api-compiler) to add a function, expose an event, or check compatibility with older plugins.

Cargo runs the compiler when you build the Wasm host. To check API changes, run this from the repository root.

```sh
cargo run --locked -p pumpkin-codegen -- api check
```
