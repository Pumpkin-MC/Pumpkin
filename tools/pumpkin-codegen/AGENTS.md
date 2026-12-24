# pumpkin-codegen

The root [AGENTS.md](../../AGENTS.md) applies here too. This tool turns the extracted vanilla data in `assets/` into the Rust code in `crates/pumpkin-data/src/generated/`.

- Each folder in `src/` covers one area: `bedrock`, `block`, `entity`, `item`, `protocol`, `registry`, `world`, `worldgen` and `wit`. Its `mod.rs` lists the generators of the area and the files they write. A generator is usually named after its input: `item/items.rs` reads `assets/items.json`, `world/loot_table.rs` reads the loot tables in `assets/datapack/`, and so on.
- Use the shared modules instead of writing the same thing again:
  - `assets.rs` reads files. A missing or invalid file stops the run and names the file.
  - `names.rs` turns ids into identifiers.
  - `registry/registry_enum.rs` builds the enum of a synced registry.
  - `worldgen/providers.rs` and `worldgen/structure_nbt.rs` read number providers and structure files.
- `output.rs` formats and writes the files. `layout.rs` handles what rustfmt can't, and breaks long lists at places that depend on their content, so that a new value doesn't move everything after it. For a table with one row per line, use `layout::rows`.
- Keep numbers that shift with every version out of tables where you can. Refer to a block by its name, and to a state by its position in the block.
- Regenerate everything with `cargo run --locked -p pumpkin-codegen`, or a single output with `-- <output name>`. `-- wit` regenerates the WIT data and the host packet mappings for the plugin API.
- A codegen run can rewrite generated files you didn't mean to change. Keep only the files your change needs and revert the rest.
- If generated data looks wrong at runtime, check the generator before blaming the JSON. Several older generators still replace a missing or unknown value with a default without any error. New code must fail instead.
- If the value you need isn't in `assets/` at all, it belongs in the [Extractor](https://github.com/Pumpkin-MC/Extractor), not in a hand-written table here.
