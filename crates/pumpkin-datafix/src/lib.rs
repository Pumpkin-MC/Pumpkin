//! Vanilla-parity NBT data fixer pipeline for upgrading saved Minecraft world data across
//! data versions.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::borrow::Cow;

use pumpkin_nbt::compound::NbtCompound;

pub mod file_fixes;
mod fixes;

/// Lowest Minecraft world data version supported by this fixer chain (Minecraft 1.21.11).
pub const MINIMUM_FIXABLE_DATA_VERSION: i32 = 4671;

/// Current Minecraft world data version targeted by this server.
pub const CURRENT_DATA_VERSION: i32 = pumpkin_data::game_version::WORLD_VERSION;

/// Schema categories matching vanilla `net.minecraft.util.datafix.DataFixTypes`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataFixType {
    Level,
    Chunk,
    EntityChunk,
    Player,
    BlockEntity,
    ItemStack,
    DataComponents,
    SavedData,
}

/// Optional contextual metadata supplied to fixes that depend on the containing world/dimension.
#[derive(Debug, Default, Clone, Copy)]
pub struct FixContext<'a> {
    pub dimension: Option<&'a str>,
}

impl<'a> FixContext<'a> {
    #[must_use]
    pub const fn with_dimension(dimension: &'a str) -> Self {
        Self {
            dimension: Some(dimension),
        }
    }
}

/// Ensures an identifier has a namespace, prepending `"minecraft:"` when absent.
/// Mirrors vanilla `NamespacedSchema.ensureNamespaced`.
#[must_use]
pub fn ensure_namespaced(id: &str) -> Cow<'_, str> {
    if id.contains(':') {
        Cow::Borrowed(id)
    } else {
        Cow::Owned(format!("minecraft:{id}"))
    }
}

/// Runs all registered data fixers whose target version lies in `(from_version, to_version]`
/// in ascending version order.
///
/// Returns `true` if `from_version < to_version` (meaning the payload was upgraded to `to_version`).
pub fn update(
    fix_type: DataFixType,
    nbt: &mut NbtCompound,
    from_version: i32,
    to_version: i32,
    ctx: &FixContext<'_>,
) -> bool {
    if from_version >= to_version {
        return false;
    }

    for entry in fixes::FIXES {
        if entry.version > from_version && entry.version <= to_version {
            (entry.apply)(fix_type, nbt, ctx);
        }
    }

    if nbt.has("DataVersion") {
        nbt.put_int("DataVersion", to_version);
    }
    true
}

/// Convenience wrapper upgrading `nbt` from `from_version` to [`CURRENT_DATA_VERSION`].
pub fn update_to_current(
    fix_type: DataFixType,
    nbt: &mut NbtCompound,
    from_version: i32,
    ctx: &FixContext<'_>,
) -> bool {
    update(fix_type, nbt, from_version, CURRENT_DATA_VERSION, ctx)
}

#[cfg(test)]
mod tests {
    use pumpkin_nbt::tag::NbtTag;

    use super::*;

    #[test]
    fn upgrades_26_3_overworld_chunk_to_26_4() {
        let mut section = NbtCompound::new();
        section.put_byte("Y", 0);
        let mut biomes = NbtCompound::new();
        biomes.put_list("palette", vec![NbtTag::String("minecraft:plains".into())]);
        section.put_compound("biomes", biomes);

        let mut fluid_tick = NbtCompound::new();
        fluid_tick.put_string("i", "minecraft:flowing_water".to_string());
        fluid_tick.put_int("x", 0);
        fluid_tick.put_int("y", 64);
        fluid_tick.put_int("z", 0);
        fluid_tick.put_int("t", 5);
        fluid_tick.put_int("p", 0);

        let mut equippable = NbtCompound::new();
        equippable.put_string("slot", "head".to_string());
        let mut components = NbtCompound::new();
        components.put_compound("minecraft:equippable", equippable);
        components.put_compound("minecraft:consumable", NbtCompound::new());
        let mut item = NbtCompound::new();
        item.put_string("id", "minecraft:diamond_helmet".to_string());
        item.put_compound("components", components);
        let mut chest = NbtCompound::new();
        chest.put_string("id", "minecraft:chest".to_string());
        chest.put_list("Items", vec![NbtTag::Compound(item)]);

        let mut chunk = NbtCompound::new();
        chunk.put_int("DataVersion", 5023);
        chunk.put_string("Status", "minecraft:full".to_string());
        chunk.put_list("sections", vec![NbtTag::Compound(section)]);
        chunk.put_list("fluid_ticks", vec![NbtTag::Compound(fluid_tick)]);
        chunk.put_list("block_entities", vec![NbtTag::Compound(chest)]);

        let upgraded = update_to_current(
            DataFixType::Chunk,
            &mut chunk,
            5023,
            &FixContext::with_dimension("minecraft:overworld"),
        );
        assert!(upgraded);
        assert_eq!(chunk.get_int("DataVersion"), Some(CURRENT_DATA_VERSION));
        assert!(!chunk.has("Status"));
        assert_eq!(chunk.get_string("status"), Some("minecraft:noise_biomes"));

        let retrogen = chunk.get_compound("retrogen").expect("retrogen added");
        assert_eq!(retrogen.get_string("target_status"), Some("minecraft:full"));
        assert_eq!(
            retrogen.get_list("statuses_to_rerun"),
            Some(&[NbtTag::String("minecraft:biomes".into())][..])
        );

        let blending = chunk
            .get_compound("blending_data")
            .expect("blending_data added");
        assert_eq!(blending.get_int("min_section"), Some(-4));
        assert_eq!(blending.get_int("max_section"), Some(20));

        let sections = chunk.get_list("sections").unwrap();
        let NbtTag::Compound(sec) = &sections[0] else {
            panic!("expected section compound");
        };
        assert!(!sec.has("biomes"));
        assert!(sec.has("noise_biomes"));

        let fluid_ticks = chunk.get_list("fluid_ticks").unwrap();
        let NbtTag::Compound(tick) = &fluid_ticks[0] else {
            panic!("expected fluid tick compound");
        };
        assert_eq!(tick.get_string("i"), Some("minecraft:water"));

        let block_entities = chunk.get_list("block_entities").unwrap();
        let NbtTag::Compound(be) = &block_entities[0] else {
            panic!("expected block entity compound");
        };
        let NbtTag::Compound(be_item) = &be.get_list("Items").unwrap()[0] else {
            panic!("expected item compound");
        };
        let item_comps = be_item.get_compound("components").unwrap();
        let eq = item_comps.get_compound("minecraft:equippable").unwrap();
        assert_eq!(
            eq.get_string("equip_sound"),
            Some("minecraft:item.armor.equip_generic")
        );
        assert_eq!(
            eq.get_string("shearing_sound"),
            Some("minecraft:item.shears.snip")
        );
        let cons = item_comps.get_compound("minecraft:consumable").unwrap();
        assert_eq!(
            cons.get_string("sound"),
            Some("minecraft:entity.generic.eat")
        );
    }

    #[test]
    fn clears_level_chunk_heightmaps_at_5138() {
        let mut heightmaps = NbtCompound::new();
        for name in [
            "WORLD_SURFACE",
            "OCEAN_FLOOR",
            "MOTION_BLOCKING",
            "MOTION_BLOCKING_NO_LEAVES",
            "WORLD_SURFACE_WG",
        ] {
            heightmaps.put(name, NbtTag::LongArray(vec![1]));
        }
        let mut chunk = NbtCompound::new();
        chunk.put_int("DataVersion", 5137);
        chunk.put_compound("Heightmaps", heightmaps);

        assert!(update(
            DataFixType::Chunk,
            &mut chunk,
            5137,
            5138,
            &FixContext::default(),
        ));
        let heightmaps = chunk.get_compound("Heightmaps").unwrap();
        assert!(!heightmaps.has("WORLD_SURFACE"));
        assert!(!heightmaps.has("OCEAN_FLOOR"));
        assert!(!heightmaps.has("MOTION_BLOCKING"));
        assert!(!heightmaps.has("MOTION_BLOCKING_NO_LEAVES"));
        assert!(heightmaps.has("WORLD_SURFACE_WG"));
    }

    #[test]
    fn noop_when_already_at_current_version() {
        let mut chunk = NbtCompound::new();
        chunk.put_int("DataVersion", CURRENT_DATA_VERSION);
        chunk.put_string("status", "minecraft:full".to_string());
        assert!(!update_to_current(
            DataFixType::Chunk,
            &mut chunk,
            CURRENT_DATA_VERSION,
            &FixContext::default(),
        ));
        assert_eq!(chunk.get_string("status"), Some("minecraft:full"));
    }

    #[test]
    #[expect(clippy::too_many_lines)]
    fn upgrades_26_2_chunk_and_items_through_26_3_to_26_4() {
        let mut palette_entry = NbtCompound::new();
        palette_entry.put_string("Name", "minecraft:oak_log".to_string());
        let mut props = NbtCompound::new();
        props.put_string("axis", "y".to_string());
        palette_entry.put_compound("Properties", props);
        let mut block_states = NbtCompound::new();
        block_states.put_list("palette", vec![NbtTag::Compound(palette_entry)]);
        let mut section = NbtCompound::new();
        section.put_byte("Y", 0);
        section.put_compound("block_states", block_states);

        let mut pot = NbtCompound::new();
        pot.put_string("id", "minecraft:decorated_pot".to_string());
        pot.put_list(
            "sherds",
            vec![NbtTag::String("minecraft:angler_pottery_sherd".into())],
        );

        let mut sign = NbtCompound::new();
        sign.put_string("id", "minecraft:sign".to_string());

        let mut map_plus = NbtCompound::new();
        map_plus.put_string("type", "minecraft:monument".to_string());
        let mut map_decs = NbtCompound::new();
        map_decs.put_compound("+", map_plus);
        let mut legacy_name = NbtCompound::new();
        legacy_name.put_string("translate", "filled_map.monument".to_string());
        let mut map_components = NbtCompound::new();
        map_components.put_compound("minecraft:map_decorations", map_decs);
        map_components.put_compound("minecraft:item_name", legacy_name);
        map_components.put_int("minecraft:map_color", 0x123456);
        map_components.put_compound("minecraft:swing_animation", NbtCompound::new());
        map_components.put_compound("minecraft:block_transformer", NbtCompound::new());
        let mut map_item = NbtCompound::new();
        map_item.put_string("id", "minecraft:filled_map".to_string());
        map_item.put_compound("components", map_components);

        let mut chest = NbtCompound::new();
        chest.put_string("id", "minecraft:chest".to_string());
        chest.put_list("Items", vec![NbtTag::Compound(map_item)]);

        let mut chunk = NbtCompound::new();
        chunk.put_int("DataVersion", 4903);
        chunk.put_string("Status", "minecraft:carvers".to_string());
        chunk.put_list("sections", vec![NbtTag::Compound(section)]);
        chunk.put_list(
            "block_entities",
            vec![
                NbtTag::Compound(pot),
                NbtTag::Compound(sign),
                NbtTag::Compound(chest),
            ],
        );

        assert!(update_to_current(
            DataFixType::Chunk,
            &mut chunk,
            4903,
            &FixContext::with_dimension("minecraft:overworld"),
        ));

        // v5013 (carvers -> terrain) then v5116 (terrain -> noise_biomes + retrogen.target_status = terrain)
        assert_eq!(chunk.get_string("status"), Some("minecraft:noise_biomes"));
        assert_eq!(
            chunk
                .get_compound("retrogen")
                .and_then(|r| r.get_string("target_status")),
            Some("minecraft:terrain")
        );

        // v5006: Name/Properties -> id/properties
        let NbtTag::Compound(sec) = &chunk.get_list("sections").unwrap()[0] else {
            panic!("expected section");
        };
        let NbtTag::Compound(entry) = &sec
            .get_compound("block_states")
            .unwrap()
            .get_list("palette")
            .unwrap()[0]
        else {
            panic!("expected palette entry");
        };
        assert_eq!(entry.get_string("id"), Some("minecraft:oak_log"));
        assert!(entry.has("properties"));
        assert!(!entry.has("Name"));

        let bes = chunk.get_list("block_entities").unwrap();
        // v4996.1: decorated_pot sherds list -> {back, left, right, front}
        let NbtTag::Compound(pot_be) = &bes[0] else {
            panic!("expected pot");
        };
        let sherds = pot_be.get_compound("sherds").unwrap();
        assert_eq!(
            sherds.get_compound("back").and_then(|s| s.get_string("id")),
            Some("minecraft:angler_pottery_sherd")
        );
        assert_eq!(
            sherds
                .get_compound("front")
                .and_then(|s| s.get_string("id")),
            Some("minecraft:brick")
        );

        // v5002: sign allow_op_features = true
        let NbtTag::Compound(sign_be) = &bes[1] else {
            panic!("expected sign");
        };
        assert_eq!(sign_be.get_bool("allow_op_features"), Some(true));

        // v5008 + v5012 + v5007 + v5014: filled_map -> ocean_explorer_map -> ocean_monument_map
        let NbtTag::Compound(chest_be) = &bes[2] else {
            panic!("expected chest");
        };
        let NbtTag::Compound(item) = &chest_be.get_list("Items").unwrap()[0] else {
            panic!("expected item");
        };
        assert_eq!(item.get_string("id"), Some("minecraft:ocean_monument_map"));
        let comps = item.get_compound("components").unwrap();
        assert!(!comps.has("minecraft:item_name"));
        assert!(!comps.has("minecraft:map_color"));
        assert!(!comps.has("minecraft:swing_animation"));
        assert!(!comps.has("minecraft:block_transformer"));
        assert!(comps.has("minecraft:attack_animation"));
        assert!(comps.has("minecraft:interact_animation"));
    }

    #[test]
    fn upgrades_1_21_11_level_entities_and_bed_block_entity() {
        let mut level = NbtCompound::new();
        level.put_int("DataVersion", 4671);
        level.put_long("Time", 100);
        level.put_long("DayTime", 6000);
        level.put_byte("Difficulty", 3);
        level.put_bool("DifficultyLocked", true);
        level.put_bool("hardcore", true);
        assert!(update_to_current(
            DataFixType::Level,
            &mut level,
            4671,
            &FixContext::default(),
        ));
        assert!(!level.has("DayTime"));
        assert_eq!(
            level
                .get_compound("world_clocks")
                .and_then(|c| c.get_compound("minecraft:overworld"))
                .and_then(|c| c.get_long("total_ticks")),
            Some(6000)
        );
        let diff = level.get_compound("difficulty_settings").unwrap();
        assert_eq!(diff.get_string("difficulty"), Some("hard"));
        assert_eq!(diff.get_bool("hardcore"), Some(true));
        assert_eq!(diff.get_bool("locked"), Some(true));

        let mut attr = NbtCompound::new();
        attr.put_string("id", "minecraft:nameplate_distance".to_string());
        let mut villager = NbtCompound::new();
        villager.put_string("id", "minecraft:villager".to_string());
        villager.put_list("attributes", vec![NbtTag::Compound(attr)]);
        let mut entity_chunk = NbtCompound::new();
        entity_chunk.put_int("DataVersion", 4671);
        entity_chunk.put_list("Entities", vec![NbtTag::Compound(villager)]);
        assert!(update_to_current(
            DataFixType::EntityChunk,
            &mut entity_chunk,
            4671,
            &FixContext::default(),
        ));
        let NbtTag::Compound(v) = &entity_chunk.get_list("Entities").unwrap()[0] else {
            panic!("expected villager");
        };
        assert_eq!(v.get_bool("VillagerDataFinalized"), Some(true));
        let NbtTag::Compound(a) = &v.get_list("attributes").unwrap()[0] else {
            panic!("expected attribute");
        };
        assert_eq!(a.get_string("id"), Some("minecraft:name_tag_distance"));

        let mut bed = NbtCompound::new();
        bed.put_string("id", "minecraft:bed".to_string());
        let mut chest = NbtCompound::new();
        chest.put_string("id", "minecraft:chest".to_string());
        let mut chunk = NbtCompound::new();
        chunk.put_int("DataVersion", 4671);
        chunk.put_list(
            "block_entities",
            vec![NbtTag::Compound(bed), NbtTag::Compound(chest)],
        );
        assert!(update_to_current(
            DataFixType::Chunk,
            &mut chunk,
            4671,
            &FixContext::default(),
        ));
        assert_eq!(chunk.get_list("block_entities").unwrap().len(), 1);
    }
}
