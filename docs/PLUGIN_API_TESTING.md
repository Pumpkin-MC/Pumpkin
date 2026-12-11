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
`support/` handles IPC routing and observations. Select one component variant with
the `controlled-host` or `production-host` Cargo feature. New test areas are
modules; they do not need another crate, Cargo feature, or CI package entry.

Preparation builds both guests and compiles them with Wasmtime once before nextest
starts. Each run has a separate artifact directory. Tests load the compiled code
into fresh stores and plugin instances; they do not invoke Cargo or wait for a build
lock. Progress messages show each preparation stage before the tests start.

Production cases copy a prepared void world with a small set of saved chunks. Each
case still uses the real server, host imports, and world storage. Authentication,
unused dimensions, and player-data saving are disabled. Seed persistence tests
continue to save, unload, and reload worlds through the production API.

## Running locally

With [cargo-nextest](https://nexte.st/) installed, add the guest target and run the
contract suite:

```sh
rustup target add wasm32-wasip3
python3 .github/scripts/plugin_api_tests.py
```

Use the module path to run one area:

```sh
python3 .github/scripts/plugin_api_tests.py -- server::
python3 .github/scripts/plugin_api_tests.py -- event::block::piston::
```

Pass nextest options after `--`. For example, add `--success-output immediate`
to show captured output from passing tests.

To run nextest directly, prepare the artifacts first:

```sh
python3 .github/scripts/plugin_api_tests.py --prepare-only
cargo nextest run --locked -p pumpkin-wasm-host --features fixtures --test plugin_api
```

Prepare again after changing the SDK, WIT, guest code, fixture setup, or lockfile. Tests reject
artifacts whose recorded source metadata no longer matches. The runner prepares
fresh artifacts automatically and removes them when the run finishes. Artifacts
created with `--prepare-only` stay under `target/plugin-api-fixtures/` for direct runs.

The standard Rust test harness uses the same prepared artifacts:

```sh
cargo test --locked -p pumpkin-wasm-host --features fixtures --test plugin_api -- --nocapture
```

A missing guest toolchain or failed fixture build fails the tests. Component
execution is never silently skipped. CI runs the suite in the **Plugin API Component
Fixtures** job when changes affect the SDK, shared fixture crate, or production host.
The general platform test matrix excludes this test binary.

## Generated coverage reports

The fixture CI job runs nextest with
[`cargo-llvm-cov`](https://github.com/taiki-e/cargo-llvm-cov) instrumentation and reports
line, function, and region coverage in its job summary. Preparation uses a separate
profile output directory so it does not contribute to test coverage. Download the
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
