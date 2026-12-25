# pumpkin-codegen

The root [AGENTS.md](../../AGENTS.md) applies here too. This tool turns the extracted vanilla data in `assets/` into Rust code in two crates:

- `crates/pumpkin-data-tables/src/<area>/` gets everything that needs no hand-written type. That crate must never depend on `pumpkin-data`, which re-exports it. Prefer it for new data: a change to the logic in `pumpkin-data` then does not compile the data again.
- `crates/pumpkin-data/src/generated/` gets the rest, such as the constants of `Block` and `Item`.

- Each folder in `src/` covers one area: `bedrock`, `block`, `entity`, `item`, `protocol`, `registry`, `world`, `worldgen` and `wit`. Its `mod.rs` lists the generators of the area and the files they write, `TABLES` for the first crate and `DATA` for the second. A generator is usually named after its input: `item/items.rs` reads `assets/items.json`, `world/loot_table.rs` reads the loot tables in `assets/datapack/`, and so on.
- Use the shared modules instead of writing the same thing again:
  - `assets.rs` reads files. A missing or invalid file stops the run and names the file.
  - `names.rs` turns ids into identifiers.
  - `registry/registry_enum.rs` builds the enum of a synced registry.
  - `worldgen/providers.rs` and `worldgen/structure_nbt.rs` read number providers and structure files.
- `output.rs` formats and writes the files. `layout.rs` handles what rustfmt can't, and breaks long lists at places that depend on their content, so that a new value doesn't move everything after it. For a table with one row per line, use `layout::rows`.
- Keep numbers that shift with every version out of tables where you can. Refer to a block by its name, and to a state by its position in the block.
- Regenerate everything with `cargo run --locked -p pumpkin-codegen`, or a single output with `-- <output name>`. `-- wit` regenerates the WIT data and the host packet mappings for the plugin API.
- Never write plugin WIT by hand. The [API compiler](../pumpkin-api-compiler/README.md) generates it, the host glue and the SDK from the `#[api]` declarations in `crates/pumpkin-plugin-host`. `src/wit/` only adds the enums of registries and the packets of `pumpkin-protocol`. Their published names and fields are frozen, so renaming or retyping a packet field breaks `packet_contract_matches_published_bindings`. `-- api check` verifies the rest.
- A codegen run can rewrite generated files you didn't mean to change. Keep only the files your change needs and revert the rest.
- If generated data looks wrong at runtime, check the generator before blaming the JSON. Several older generators still replace a missing or unknown value with a default without any error. New code must fail instead.
- If the value you need isn't in `assets/` at all, it belongs in the [Extractor](https://github.com/Pumpkin-MC/Extractor), not in a hand-written table here.
