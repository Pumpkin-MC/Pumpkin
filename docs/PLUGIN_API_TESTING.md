# Plugin API component tests

Test Wasm plugin API changes with a compiled guest that uses the public SDK and WIT.
Run it through Wasmtime and check the result on the host. Choose inputs that expose
mistakes, and assert what the plugin changes. Constructing a record or checking a
getter alone does not establish that the API works correctly for a plugin.

## Organization

`crates/pumpkin-wasm-host/tests/plugin_api.rs` is the entry point for all v0.2 WIT
contract tests. The modules under `tests/plugin_api/` follow the public interfaces:
`server.rs`, `world.rs`, `command.rs`, `scheduler.rs`, and the other WIT areas with
tests. Event cases live under `event/`, grouped by family. Larger families can have
submodules, such as `event/block/piston.rs` and `event/block/redstone.rs`.

Keep each regression beside the normal cases for its interface. A case that uses
several interfaces belongs with the contract it checks. Shared setup, component
builds, and host drivers live in `support/`.

The suite uses two host drivers:

- A controlled host checks SDK helpers, callback routing, and async suspension.
- The production host loads the guest through `WasmPluginLoader` into a real
  [`Server`](../crates/pumpkin-core/src/server/mod.rs#L189). Use it to check host
  imports, event changes, resource ownership, and gameplay effects. These cases use
  real worlds and simulated players. Existing GameTests cover cases that need
  scheduled ticks or structure rotations.

The guest components share one crate, `pumpkin-plugin-api-fixture`, under
`crates/pumpkin-plugin-api/tests/fixture/`. Its source uses the same WIT-area
module names as the contract tests. `plugin.rs` wires up lifecycle callbacks, and
`support/` handles IPC routing and observations. The `sdk` and `protection` Cargo
features select the controlled-host and production-host components. Build one at a
time. New test areas are modules; they do not need another crate, Cargo feature,
or CI package entry.

The builder in `tests/plugin_api/support/component.rs` builds each component once
per test process with the workspace lockfile and WIT. A file lock covers the build
and atomic publication of each variant's Wasm artifact. The lock is released before
loading the component, so tests can run in parallel. Cargo checks source freshness and
reuses compiled dependencies. Guests use optimization level 1.

## Running locally

With [cargo-nextest](https://nexte.st/) installed, add the guest target and run the
contract suite:

```sh
rustup target add wasm32-wasip3
cargo nextest run --locked -p pumpkin-wasm-host --test plugin_api
```

Use the module path to run one area:

```sh
cargo nextest run --locked -p pumpkin-wasm-host --test plugin_api server::
cargo nextest run --locked -p pumpkin-wasm-host --test plugin_api event::block::piston::
```

Add `--success-output immediate` to show captured output from passing tests.

On macOS, the fixture binary allows one second for captured output pipes to close.
This accommodates a [reported nextest issue under load](https://github.com/nextest-rs/nextest/issues/3704).
Handles still open after that period fail the test. This setting does not limit
parallel execution.

The standard Rust test harness is also supported:

```sh
cargo test --locked -p pumpkin-wasm-host --test plugin_api -- --nocapture
```

A missing guest toolchain or failed fixture build fails the tests. Component
execution is never silently skipped. CI runs the suite in the **Plugin API Component
Fixtures** job when changes affect the SDK, shared fixture crate, or production host.
The general platform test matrix excludes this test binary.

## Generated coverage reports

The fixture CI job runs the suite with
[`cargo llvm-cov nextest`](https://github.com/taiki-e/cargo-llvm-cov) and reports line,
function, and region coverage in its job summary. Download the
`plugin-api-fixture-coverage` artifact for the HTML source report, LCOV data, and JSON
and Markdown summaries. Successful fixture runs regenerate these reports.

To generate the same report locally:

```sh
rustup component add llvm-tools
cargo install cargo-llvm-cov --version 0.9.4 --locked
cargo install cargo-nextest --locked
python3 .github/scripts/plugin_api_coverage.py
```

Open `target/plugin-api-coverage/html/index.html` to see which code ran and which code
the tests missed. The report covers native code in `pumpkin-wasm-host` and `pumpkin-plugin-runtime`.
It excludes the compiled Wasm guest, other server crates, and test code.
Each run starts with fresh execution counts.

Coverage shows which code the tests execute. It does not tell you whether their
assertions check every API contract: a call can run a function without checking all
of its behavior. Fixture assertions and manual UAT still matter. The job has no
minimum coverage threshold while the baseline is being established.

## Adding tests

1. Add guest behavior using the public SDK in the shared fixture crate. Add contract cases
   to the matching WIT-area module so the existing test entry point runs them. Keep the
   fixture protocol small. The production component uses IPC to select a handler
   mode and read back observations.
2. Use the production loader and host imports when testing host behavior. Stubbing an
   import would bypass the code the test needs to check.
3. Check values sent to the guest and changes sent back to the host. For world-scoped
   events, use two worlds with the same coordinates. Include optional values and
   non-default enum variants where they affect behavior.
4. Test both allowed and cancelled operations, and check the actual side effect.
   Checking the returned `cancelled` flag alone does not prove that gameplay honors it.
5. Check resource ownership across repeated calls that transfer ownership. Release
   players, unload the fixture, and shut down temporary worlds when the test finishes.

Dispatching an event directly isolates its payload and resource ownership. Pair it
with a gameplay test that checks event firing and side effects, and make clear which
layer each test covers.

Use manual UAT to check animation, sound, particles, screen rendering, and responsiveness.
