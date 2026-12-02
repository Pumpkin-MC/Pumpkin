# Example `worldgen-worker` Component

Minimal example targeting `pumpkin:plugin/worldgen-worker@0.2.0` (`crates/pumpkin-plugin-wit/v0.2/worldgen-worker.wit`).

## Build

```bash
cargo build --release --target wasm32-wasip2 \
  --manifest-path examples/worldgen-worker-example/Cargo.toml
```

## Registering from a v0.2 Plugin

```rust
let wasm_bytes = std::fs::read("plugins/worldgen_worker_example.wasm")?;
let mut config = Vec::with_capacity(4);
config.extend_from_slice(&surface_state_id.to_le_bytes());
config.extend_from_slice(&ore_state_id.to_le_bytes());

let phases = GeneratorPhases {
    biomes: PhaseMode::Vanilla,
    noise: PhaseMode::Vanilla,
    surface: PhaseMode::VanillaThenCustom,
    carvers: PhaseMode::Vanilla,
    features: PhaseMode::VanillaThenCustom,
    structures: PhaseMode::Vanilla,
};

world.set_worldgen_worker(&wasm_bytes, &config, phases)?;
```
