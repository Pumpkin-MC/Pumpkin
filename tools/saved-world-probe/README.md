# Saved world SDK smoke test

The optional `saved-world` SDK feature requires the 0017b host extension.
Unmodified plugins do not enable this feature and retain their existing imports.
The probe has no HTTP service, filesystem permissions, world writes, or chunk tickets.

Build from repository root:

```sh
rustup target add wasm32-wasip2
cargo check -p pumpkin-plugin-api --target wasm32-wasip2
cargo check -p pumpkin-plugin-api --target wasm32-wasip2 --features saved-world
cargo build --manifest-path tools/saved-world-probe/Cargo.toml --target wasm32-wasip2 --release
```

On an isolated test server with the patched host, copy
`tools/saved-world-probe/target/wasm32-wasip2/release/saved_world_probe.wasm`
into `plugins/`. Do not deploy to the production world yet.

First omit the explicit per-plugin grant (allow plugin loading if prompted).
Run `savedworldprobe` in the console: expect DENIED. Then stop the server and
add to the existing plugin configuration:

```toml
[plugins.overrides.saved-world-probe]
allowed_permissions = ["world.saved.read"]
```

Restart and run `savedworldprobe` on an idle world containing saved terrain.
Expect decoded NBT with matching coordinates and an unloaded chunk before and
 after reading. Missing slots and invalid coordinates are also checked when
applicable. A skipped sample is not a successful test. Run with an ordinary
unmodified plugin present to check backwards compatibility. Remove the probe
and its grant when finished. Do not publish world data or NBT payloads.
