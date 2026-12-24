//! The Bedrock identifiers of Java items.

/// Returns the Bedrock identifier of the Java item `name`, given without a namespace.
pub fn bedrock_identifier(name: &str, is_valid: impl Fn(&str) -> bool) -> String {
    let identifier = "minecraft:".to_owned()
        + &match name {
            "bricks" => "brick_block".into(),
            "cobblestone_stairs" => "stone_stairs".into(),
            "cobweb" => "web".into(),
            "dead_bush" => "deadbush".into(),
            "debug_stick" => "stick".into(),
            "dirt_path" => "grass_path".into(),
            "end_stone_bricks" => "end_bricks".into(),
            "end_stone_brick_stairs" => "end_brick_stairs".into(),
            "flowering_azalea_leaves" => "azalea_leaves_flowered".into(),
            "frogspawn" => "frog_spawn".into(),
            "furnace_minecart" => "hopper_minecart".into(),
            "glow_item_frame" => "glow_frame".into(),
            "item_frame" => "frame".into(),
            "jack_o_lantern" => "lit_pumpkin".into(),
            "light" => "light_block".into(),
            "light_gray_glazed_terracotta" => "silver_glazed_terracotta".into(),
            "lily_pad" => "waterlily".into(),
            "knowledge_book" => "book".into(),
            "magma_block" => "magma".into(),
            "map" => "empty_map".into(),
            "melon" => "melon_block".into(),
            "nether_brick" => "netherbrick".into(),
            "nether_bricks" => "nether_brick".into(),
            "nether_quartz_ore" => "quartz_ore".into(),
            "note_block" => "noteblock".into(),
            "oak_button" => "wooden_button".into(),
            "oak_door" => "wooden_door".into(),
            "oak_fence_gate" => "fence_gate".into(),
            "oak_pressure_plate" => "wooden_pressure_plate".into(),
            "oak_trapdoor" => "trapdoor".into(),
            "powered_rail" => "golden_rail".into(),
            "prismarine_brick_stairs" => "prismarine_bricks_stairs".into(),
            "red_nether_bricks" => "red_nether_brick".into(),
            "rooted_dirt" => "dirt_with_roots".into(),
            "scute" => "turtle_scute".into(),
            "shulker_box" => "undyed_shulker_box".into(),
            "slime_block" => "slime".into(),
            "small_dripleaf" => "small_dripleaf_block".into(),
            "snow" => "snow_layer".into(),
            "snow_block" => "snow".into(),
            "spawner" => "mob_spawner".into(),
            "stonecutter" => "stonecutter_block".into(),
            "stone_stairs" => "normal_stone_stairs".into(),
            "terracotta" => "hardened_clay".into(),
            "test_block" => "unknown".into(),
            "test_instance_block" => "unknown".into(),
            "tipped_arrow" | "spectral_arrow" => "arrow".into(),
            "waxed_copper_block" => "waxed_copper".into(),
            "zombified_piglin_spawn_egg" => "zombie_pigman_spawn_egg".into(),
            n => {
                if n.ends_with("banner") {
                    "banner".into()
                } else if n.ends_with("bed") && n != "straw_bed" {
                    "bed".into()
                } else if n.starts_with("stone_slab") {
                    n.replace("stone_slab", "normal_stone_slab")
                } else if n.starts_with("double_stone_slab") {
                    n.replace("double_stone_slab", "stone_block_slab")
                } else if n.ends_with("_map") {
                    let candidate = format!("minecraft:{n}");
                    if is_valid(&candidate) {
                        n.into()
                    } else {
                        "filled_map".into()
                    }
                } else {
                    n.into()
                }
            }
        };

    // TODO: Fail here once every item has a mapping, new ones silently become an unknown item.
    if is_valid(&identifier) {
        identifier
    } else {
        "minecraft:unknown".into()
    }
}
