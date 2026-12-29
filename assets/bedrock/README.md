# Bedrock Assets

This directory contains a number of different data files used to help support connecting via Bedrock Edition clients (including Java => Bedrock remapping).

- `block_states.nbt`
    - converted from [CloudburstMC/Data's 26.70 dump](https://github.com/CloudburstMC/Data) `block_palette.nbt` into concatenated Bedrock network NBT; the same dump supplies `runtime_item_states.json`, `item_components.nbt`, `creative_items.json`, `recipes.json`, `jigsaw_structure_data.nbt`, and `voxel_shapes.json`.
    - Provides a listing of all blocks and block states that exist in Bedrock. Used to build a mapping from Java block states to Bedrock ones by matching (string) identifiers and data components.
- `recipes.json.gz`
    - minified and gzip-compressed from [CloudburstMC/Data's 26.70 dump](https://github.com/CloudburstMC/Data) `recipes.json` (mined from BDS).
    - Validated and converted by `pumpkin-codegen` into the static `CCraftingData` wire sections and stonecutter lookup table.
- `jigsaw_structure_data.nbt`
    - downloaded from [CloudburstMC/Data's 26.70 dump](https://github.com/CloudburstMC/Data) `jigsaw_structure_data.nbt` (gzip-compressed BDS jigsaw rules, processors, structure sets, and template pools).
    - Validated and converted by `pumpkin-codegen` into the static `CJigsawStructureData` Bedrock network NBT payload.
- `voxel_shapes.json.gz`
    - minified and gzip-compressed from [CloudburstMC/Data's 26.70 dump](https://github.com/CloudburstMC/Data) `voxel_shapes.json` (mined from BDS).
    - Validated and converted by `pumpkin-codegen` into the static `CVoxelShapes` wire payload.
- `blocks.nbt`
    - downloaded from [GeyserMC/mappings for Java 26.4 and Bedrock 26.70](https://github.com/GeyserMC/mappings/blob/0afe151e8c522329af5b15b737a4dc11481f6b0d/blocks.nbt)
    - Defines the exact Bedrock block identifier and property mappings for every Java Edition block state ID. Used in code generation to translate Java block states to Bedrock counterparts.
- `data_driven_blocks.nbt`
    - downloaded from [CloudburstMC/Data's 26.70 dump](https://github.com/CloudburstMC/Data/blob/dd2130a5f71c598cd6ce59e15bf4af29fdfe5be0/data_driven_blocks.nbt) (mined from BDS).
    - Vanilla data-driven block definitions sent in `StartGame` block properties.
- `item_components.nbt`
    - mined from BDS (file hosted at [CloudburstMC/Data](https://github.com/CloudburstMC/Data))
- `runtime_item_states.json`
    - mined from BDS (file hosted at [CloudburstMC/Data](https://github.com/CloudburstMC/Data))
- `item_data_overrides.json`
    - adapted from [GeyserMC/mappings](https://github.com/GeyserMC/mappings/blob/0afe151e8c522329af5b15b737a4dc11481f6b0d/items.json) `items.json`.
    - Strips everything except the `bedrock_data` field (making it the value of each corresponding top-level key), omitting any `0` values.
    - Most of `items.json` is automatically generated, but that value appears to be manually maintained by the Geyser team. We separate that out for our own use, while keeping the rest generated.
- `potion_data.json`
    - Java potion names mapped to Bedrock auxiliary values from [Geyser's Potion enum](https://github.com/GeyserMC/Geyser/blob/1e292fe20d4a38bf5230cb49df1ebfa85af50a12/core/src/main/java/org/geysermc/geyser/inventory/item/Potion.java) (MIT, see `LICENSE-GEYSER`).
    - Use the Java registry names `wind_charged` and `infested` for Geyser's `WIND_CHARGING` and `INFESTATION`. Luck uses Geyser's fallback value. Check these mappings against the Bedrock creative inventory when updating versions.
- `biomes.json`
    - downloaded from [GeyserMC/mappings](https://github.com/GeyserMC/mappings/blob/0afe151e8c522329af5b15b737a4dc11481f6b0d/biomes.json)
    - Maps Java Edition biome identifiers to their corresponding Bedrock Edition biome ID. Used in code generation to translate Java biomes to Bedrock counterparts.
- `biome_definitions.nbt`
    - downloaded from [altayofficial/BedrockData](https://github.com/altayofficial/BedrockData/blob/a61264ee7c7e1efc871bfb3c452b3edf4f08bc70/biome_definitions.nbt)
    - Contains the gzip-compressed vanilla biome registry extracted from Bedrock Dedicated Server 1.26.70
    - Validated and converted by `pumpkin-codegen` into the static `BiomeDefinitionList` wire payload used during Bedrock world initialization.
- `player_geometry.json`
    - adapted from [GeyserMC/Geyser](https://github.com/GeyserMC/Geyser/blob/master/core/src/main/resources/bedrock/geometries/geo.json) (MIT License)
    - Provides valid standard wide and slim Bedrock player geometry for Java Edition player skins.
    - See `LICENSE-GEYSER` for the source license and copyright notice.

The Java-to-Bedrock skin conversion also uses Geyser's required-opacity masks under the same license.
