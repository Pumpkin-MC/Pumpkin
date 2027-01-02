# pumpkin-codegen

The root [AGENTS.md](../../AGENTS.md) applies here too. This tool turns the extracted vanilla data in `assets/` into the Rust code in `crates/pumpkin-data/src/generated/`.

- Each generator in `src/` is usually named after its input: `block.rs` reads `assets/blocks.json`, `item.rs` reads `items.json`, `loot_table.rs` reads the loot tables in `assets/datapack/`, and so on. `main.rs` lists them all, together with the lists of the area folders such as `registry/mod.rs`.
- Use the shared modules instead of writing the same thing again:
  - `assets.rs` reads files. A missing or invalid file stops the run and names the file.
  - `names.rs` turns ids into identifiers.
  - `registry/registry_enum.rs` builds the enum of a synced registry.
  - `worldgen/structure_nbt.rs` reads structure template files.
- Regenerate everything with `cargo run --locked -p pumpkin-codegen`, or a single output with `-- <output name>`. `-- wit` regenerates the WIT data and the host packet mappings for the plugin API.
- A codegen run can rewrite generated files you didn't mean to change. Keep only the files your change needs and revert the rest.
- If generated data looks wrong at runtime, check the generator before blaming the JSON. A JSON variant the generator doesn't handle can fall through to a default without any error.
- Don't hardcode anything the files in `assets/` already contain, such as names, ids, keys, counts or lists of them. Read it from the data, so a Minecraft update only needs new assets and a codegen run.
- If the generated code must provide a fixed set of entries, the generator may name them. It must then stop the run when one is missing or an unknown one appears.
- Generate data, not packet bytes. Write structs and slices that can be read and compared, and leave the wire format to `pumpkin-protocol`.
- If the value you need isn't in `assets/` at all, it belongs in the [Extractor](https://github.com/Pumpkin-MC/Extractor), not in a hand-written table here.
