# Example v0.2 Hybrid & Full-Custom Worldgen Plugin

A v0.2 Pumpkin plugin that embeds the compiled `worldgen-worker-example` component and registers two worlds from the same worker using different config bytes and phase modes:

- `hybrid_example` (`/hybridtp`): vanilla biomes, noise, carvers, and structures with custom surface and 3x3 cross-chunk crystal spire features (`PhaseMode::Custom` calling `chunk.run_vanilla()` before applying overlays).
- `plot_example` (`/plottp`): full-custom 32x32 plot grid with roads, slab borders, and corner lanterns (`PhaseMode::Custom` for biomes/noise and `PhaseMode::Skip` for unused stages).
- `sky_islands` (`/skytp`): full-custom floating sky islands with a stone-brick spawn sanctuary and cherry, meadow, and crystal islands.
- `terra_overworld` (`/terratp`): full-custom Terra-inspired overworld with ridged alpine mountains, slope-aware cliffs, winding river gorges, terraced red canyons, giant redwood trees, sakura valleys, and autumn forests.

## Build & Test

1. Build the `worldgen-worker` component first:
   ```bash
   cargo build --release --target wasm32-wasip2 \
     --manifest-path examples/worldgen-worker-example/Cargo.toml
   ```

2. Build this v0.2 plugin (embeds the worker `.wasm` via `include_bytes!`):
   ```bash
   cargo build --release --target wasm32-wasip2 \
     --manifest-path examples/worldgen-plugin-example/Cargo.toml
   ```

3. Copy the resulting `.wasm` into Pumpkin's `plugins/` folder and start the server with v0.2 plugins enabled:
   ```bash
   cp examples/worldgen-plugin-example/target/wasm32-wasip2/release/worldgen_plugin_example.wasm plugins/
   cargo run --release --features plugin-v0_2
   ```

4. In-game, run `/hybridtp` or `/plottp` to inspect both worlds.
