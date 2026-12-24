/* This file is generated. Do not edit manually. */
use pumpkin_util::resource_location::ResourceLocation;
use pumpkin_util::version::JavaMinecraftVersion;
pub struct StaticRegistryEntry {
    pub name: &'static str,
    pub data: &'static [u8],
}
pub struct StaticRegistry {
    pub registry_id: &'static str,
    pub entries: &'static [StaticRegistryEntry],
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegistryEntryData {
    pub entry_id: ResourceLocation,
    pub data: Option<Box<[u8]>>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Registry {
    pub registry_id: ResourceLocation,
    pub registry_entries: Vec<RegistryEntryData>,
}
pub static REGISTRY_V_26_4: &[StaticRegistry] = &[
    StaticRegistry {
        registry_id: "worldgen/biome",
        entries: &[
            StaticRegistryEntry {
                name: "badlands",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x07default\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0\"minecraft:music.overworld.badlands\0\0\x06\07minecraf\
                    t:gameplay/creature_world_gen_spawn_probability?\x9e\xb8Q\xeb\x85\x1e\
                    \xb8\x0a\0%minecraft:gameplay/natural_mob_spawns\x0a\0\x08argumen\
                    t\x0a\0\x0bspawn_costs\0\x0a\0\x12spawns_by_category\x09\0\x07amb\
                    ient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\x08\0\x04type\0\x0dminec\
                    raft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08creature\x0a\0\0\0\
                    \x05\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fminecraft:sheep\
                    \x03\0\x06weight\0\0\0\x0c\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:pig\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:chicken\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:cow\x03\0\x06weight\0\0\0\x08\0\x0a\0\x05count\x03\0\x0dmax\
                    _inclusive\0\0\0\x02\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04type\0\x11minec\
                    raft:uniform\0\x08\0\x04type\0\x13minecraft:armadillo\x03\0\x06weig\
                    ht\0\0\0\x06\0\x09\0\x07monster\x0a\0\0\0\x08\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x01\0#minecraft:gameplay/snow_\
                    golem_melts\x01\x08\0\x1aminecraft:visual/sky_color\0\x07#6eb1ff\0\
                    \x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 minecraft:cave_\
                    extra_underground\0\x10minecraft:canyon\x06\0\x08downfall\0\0\0\0\0\0\0\0\x0a\0\x07effe\
                    cts\x08\0\x0dfoliage_color\0\x07#9e814d\x08\0\x0bgrass_color\0\x07#90814d\x08\0\
                    \x0bwater_color\0\x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\
                    \0\0\0\x08\0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminec\
                    raft:lake_lava_surface\x08\0\0\0\x01\0\x18minecraft:amethyst_geod\
                    e\x08\0\0\0\x02\0\x16minecraft:monster_room\0\x1bminecraft:monster\
                    _room_deep\0\0\0\0\0\0\0\0\0\0\x08\0\0\0\x1e\0\x12minecraft:ore_di\
                    rt\0\x14minecraft:ore_gravel\0\x1bminecraft:ore_granite_upper\0\x1b\
                    minecraft:ore_granite_lower\0\x1bminecraft:ore_diorite_upper\0\x1b\
                    minecraft:ore_diorite_lower\0\x1cminecraft:ore_andesite_upper\0\x1c\
                    minecraft:ore_andesite_lower\0\x12minecraft:ore_tuff\0\x18minecraf\
                    t:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18minecraft:ore_iron_u\
                    pper\0\x19minecraft:ore_iron_middle\0\x18minecraft:ore_iron_small\0\
                    \x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16minecraf\
                    t:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minecraft:ore_di\
                    amond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraft:ore_diamond_large\0\
                    \x1cminecraft:ore_diamond_buried\0\x13minecraft:ore_lapis\0\x1am\
                    inecraft:ore_lapis_buried\0\x14minecraft:ore_copper\0\x1aminecraf\
                    t:underwater_magma\0\x18minecraft:ore_gold_extra\0\x13minecraft:disk\
                    _sand\0\x13minecraft:disk_clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\
                    \0\0\0\x02\0\x16minecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\
                    \0\x0a\0\x15minecraft:glow_lichen\0\x1eminecraft:patch_grass_badla\
                    nds\0\"minecraft:patch_dry_grass_badlands\0\"minecraft:patch_dead_bush_\
                    badlands\0\x1fminecraft:brown_mushroom_normal\0\x1dminecraft:red_\
                    mushroom_normal\0#minecraft:patch_sugar_cane_badlands\0\x17minec\
                    raft:patch_pumpkin\0 minecraft:patch_cactus_decorated\0'minecraf\
                    t:patch_firefly_bush_near_water\x08\0\0\0\x01\0\x1aminecraft:fre\
                    eze_top_layer\x01\0\x11has_precipitation\0\x06\0\x0btemperature@\0\0\
                    \0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "bamboo_jungle",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x07default\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0'minecraft:music.overworld.bamboo_jungle\0\0\x01\0)mi\
                    necraft:gameplay/increased_fire_burnout\x01\x0a\0%minecraft:gameplay/natur\
                    al_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12sp\
                    awns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\
                    \x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08c\
                    reature\x0a\0\0\0\x07\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:sheep\x03\0\x06weight\0\0\0\x0c\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:pig\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:chicken\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:cow\x03\0\x06weight\0\0\0\x08\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:chicken\x03\0\x06weight\0\0\0\x0a\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x02\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x10minecraft:parrot\x03\0\
                    \x06weight\0\0\0(\0\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x02\x03\0\x0dm\
                    in_inclusive\0\0\0\x01\x08\0\x04type\0\x11minecraft:uniform\0\x08\0\x04\
                    type\0\x0fminecraft:panda\x03\0\x06weight\0\0\0P\0\x09\0\x07monster\
                    \x0a\0\0\0\x09\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10minec\
                    raft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x10minecraft:ocelot\x03\0\x06weight\0\0\0\x02\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#77a8ff\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 m\
                    inecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xec\xcc\xcc\xcc\xcc\xcc\xcd\x0a\0\x07effects\x08\0\x0bw\
                    ater_color\0\x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\
                    \0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminecraft:lake_lava_su\
                    rface\x08\0\0\0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x02\0\x16m\
                    inecraft:monster_room\0\x1bminecraft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x1d\0\x12minecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1b\
                    minecraft:ore_granite_upper\0\x1bminecraft:ore_granite_lower\0\x1b\
                    minecraft:ore_diorite_upper\0\x1bminecraft:ore_diorite_lower\0\x1c\
                    minecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_lower\0\x12\
                    minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18\
                    minecraft:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18min\
                    ecraft:ore_iron_small\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x0c\0\
                    \x15minecraft:glow_lichen\0\x10minecraft:bamboo\0\x1bminecraft:bam\
                    boo_vegetation\0\x15minecraft:flower_warm\0\x1cminecraft:patch_g\
                    rass_jungle\0\x1fminecraft:brown_mushroom_normal\0\x1dminecraft:red_\
                    mushroom_normal\0\x17minecraft:patch_pumpkin\0\x1aminecraft:patch_s\
                    ugar_cane\0'minecraft:patch_firefly_bush_near_water\0\x0fminecraf\
                    t:vines\0\x15minecraft:patch_melon\x08\0\0\0\x01\0\x1aminecraft:fr\
                    eeze_top_layer\x01\0\x11has_precipitation\x01\x06\0\x0btemperatur\
                    e?\xeeffffff\0",
            },
            StaticRegistryEntry {
                name: "basalt_deltas",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0\x1eminecraft:audio/ambient_sounds\x0a\0\x09\
                    additions\x08\0\x05sound\0)minecraft:ambient.basalt_deltas.addition\
                    s\x06\0\x0btick_chance?\x86\xbb\x98\xc7\xe2\x82A\0\x08\0\x04loop\0$mi\
                    necraft:ambient.basalt_deltas.loop\x0a\0\x04mood\x03\0\x13block_se\
                    arch_extent\0\0\0\x08\x06\0\x06offset@\0\0\0\0\0\0\0\x08\0\x05sound\0\
                    $minecraft:ambient.basalt_deltas.mood\x03\0\x0atick_delay\0\0\x17p\
                    \0\0\x0a\0 minecraft:audio/background_music\x0a\0\x07default\x03\
                    \0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\x05sound\0\
                    $minecraft:music.nether.basalt_deltas\0\0\x0a\0%minecraft:gameplay/natur\
                    al_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12sp\
                    awns_by_category\x09\0\x08creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\
                    \x0dmax_inclusive\0\0\0\x02\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x11minecraft:strid\
                    er\x03\0\x06weight\0\0\0<\0\x09\0\x07monster\x0a\0\0\0\x02\x03\0\x05coun\
                    t\0\0\0\x01\x08\0\x04type\0\x0fminecraft:ghast\x03\0\x06weight\0\0\0(\0\x0a\0\x05coun\
                    t\x03\0\x0dmax_inclusive\0\0\0\x05\x03\0\x0dmin_inclusive\0\0\0\x02\x08\0\
                    \x04type\0\x11minecraft:uniform\0\x08\0\x04type\0\x14minecraft:mag\
                    ma_cube\x03\0\x06weight\0\0\0d\0\0\0\x08\0\x08modifier\0\x07over\
                    lay\0\x0a\0\"minecraft:visual/ambient_particles\x09\0\x08argumen\
                    t\x0a\0\0\0\x01\x0a\0\x08particle\x08\0\x04type\0\x13minecraft:white_\
                    ash\0\x06\0\x0bprobability?\xbe;]_g\xd5\xb8\0\x08\0\x08modifier\0\x06\
                    append\0\x08\0\x1aminecraft:visual/fog_color\0\x07#685f70\0\x08\0\x07\
                    carvers\0\x15minecraft:nether_cave\x06\0\x08downfall\0\0\0\0\0\0\0\0\x0a\0\x07effe\
                    cts\x08\0\x0bwater_color\0\x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x08\
                    \0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x08\0\0\0\x03\0\x0fminec\
                    raft:delta\0\x1eminecraft:small_basalt_columns\0\x1eminecraft:large_b\
                    asalt_columns\0\0\0\0\0\0\0\0\0\0\x08\0\0\0\x0f\0\x16minecraft:basalt\
                    _blobs\0\x1aminecraft:blackstone_blobs\0\x16minecraft:spring_delta\
                    \0\x14minecraft:patch_fire\0\x19minecraft:patch_soul_fire\0\x19min\
                    ecraft:glowstone_extra\0\x13minecraft:glowstone\0\x1fminecraft:brown_m\
                    ushroom_nether\0\x1dminecraft:red_mushroom_nether\0\x13minecraft:ore_magma\0\x1e\
                    minecraft:spring_closed_double\0\x19minecraft:ore_gold_deltas\0\x1bminec\
                    raft:ore_quartz_deltas\0\"minecraft:ore_ancient_debris_large\0\x1a\
                    minecraft:ore_debris_small\x01\0\x11has_precipitation\0\x06\0\x0btempera\
                    ture@\0\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "beach",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0%minecraft:gameplay/natural_mob_spawns\x0a\
                    \0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12spawns_by_categor\
                    y\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\x08\0\x04type\0\x0dminec\
                    raft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08creature\x0a\0\0\0\
                    \x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x05\x03\0\x0dmin_i\
                    nclusive\0\0\0\x02\x08\0\x04type\0\x11minecraft:uniform\0\x08\0\x04\
                    type\0\x10minecraft:turtle\x03\0\x06weight\0\0\0\x05\0\x09\0\x07mo\
                    nster\x0a\0\0\0\x08\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#78a7ff\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 m\
                    inecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xd9\x99\x99\x99\x99\x99\x9a\x0a\0\x07effects\x08\0\x0bw\
                    ater_color\0\x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\
                    \0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminecraft:lake_lava_su\
                    rface\x08\0\0\0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x02\0\x16m\
                    inecraft:monster_room\0\x1bminecraft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x1d\0\x12minecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1b\
                    minecraft:ore_granite_upper\0\x1bminecraft:ore_granite_lower\0\x1b\
                    minecraft:ore_diorite_upper\0\x1bminecraft:ore_diorite_lower\0\x1c\
                    minecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_lower\0\x12\
                    minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18\
                    minecraft:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18min\
                    ecraft:ore_iron_small\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x08\0\
                    \x15minecraft:glow_lichen\0\x18minecraft:flower_default\0\x1eminec\
                    raft:patch_grass_badlands\0\x1fminecraft:brown_mushroom_normal\0\x1d\
                    minecraft:red_mushroom_normal\0\x17minecraft:patch_pumpkin\0\x1am\
                    inecraft:patch_sugar_cane\0'minecraft:patch_firefly_bush_near_water\x08\
                    \0\0\0\x01\0\x1aminecraft:freeze_top_layer\x01\0\x11has_precipita\
                    tion\x01\x06\0\x0btemperature?\xe9\x99\x99\x99\x99\x99\x9a\0",
            },
            StaticRegistryEntry {
                name: "birch_forest",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x07default\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0 minecraft:music.overworld.forest\0\0\x0a\0%minecraft:gameplay/natur\
                    al_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12sp\
                    awns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\
                    \x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08c\
                    reature\x0a\0\0\0\x04\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:sheep\x03\0\x06weight\0\0\0\x0c\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:pig\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:chicken\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:cow\x03\0\x06weight\0\0\0\x08\0\x09\0\x07monster\x0a\0\0\0\x08\
                    \x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10minecraft:spider\x03\0\x06weig\
                    ht\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10minecraf\
                    t:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#7aa5ff\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 m\
                    inecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xe3333333\x0a\0\x07effects\x08\0\x0bwater_color\0\x07#3f\
                    76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\0\0\0\x02\0\x1fm\
                    inecraft:lake_lava_underground\0\x1bminecraft:lake_lava_surface\x08\0\0\
                    \0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x02\0\x16minecraf\
                    t:monster_room\0\x1bminecraft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x1d\0\x12minecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1b\
                    minecraft:ore_granite_upper\0\x1bminecraft:ore_granite_lower\0\x1b\
                    minecraft:ore_diorite_upper\0\x1bminecraft:ore_diorite_lower\0\x1c\
                    minecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_lower\0\x12\
                    minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18\
                    minecraft:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18min\
                    ecraft:ore_iron_small\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x0c\0\
                    \x15minecraft:glow_lichen\0\x18minecraft:forest_flowers\0\"minec\
                    raft:wildflowers_birch_forest\0\x15minecraft:trees_birch\0\x14minec\
                    raft:patch_bush\0\x18minecraft:flower_default\0\x1cminecraft:patch_g\
                    rass_forest\0\x1fminecraft:brown_mushroom_normal\0\x1dminecraft:red_\
                    mushroom_normal\0\x17minecraft:patch_pumpkin\0\x1aminecraft:patch_s\
                    ugar_cane\0'minecraft:patch_firefly_bush_near_water\x08\0\0\0\x01\0\x1ami\
                    necraft:freeze_top_layer\x01\0\x11has_precipitation\x01\x06\0\x0b\
                    temperature?\xe3333333\0",
            },
            StaticRegistryEntry {
                name: "cherry_grove",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x07default\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0&minecraft:music.overworld.cherry_grove\0\0\x0a\0%min\
                    ecraft:gameplay/natural_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_c\
                    osts\0\x0a\0\x12spawns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05coun\
                    t\0\0\0\x08\x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08c\
                    reature\x0a\0\0\0\x03\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x02\x03\0\x0dm\
                    in_inclusive\0\0\0\x01\x08\0\x04type\0\x11minecraft:uniform\0\x08\0\x04\
                    type\0\x0dminecraft:pig\x03\0\x06weight\0\0\0\x01\0\x0a\0\x05coun\
                    t\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\x0dmin_inclusive\0\0\0\x02\x08\0\
                    \x04type\0\x11minecraft:uniform\0\x08\0\x04type\0\x10minecraft:rabbit\x03\
                    \0\x06weight\0\0\0\x02\0\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x04\x03\
                    \0\x0dmin_inclusive\0\0\0\x02\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x0fminecraft:sheep\x03\0\x06weight\0\0\0\x02\0\x09\0\
                    \x07monster\x0a\0\0\0\x08\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#7ba4ff\x08\0 minecraft:visual/water_fog_color\0\x07#5db7ef\0\x09\0\x07carvers\x08\0\0\0\
                    \x03\0\x0eminecraft:cave\0 minecraft:cave_extra_underground\0\x10mi\
                    necraft:canyon\x06\0\x08downfall?\xe9\x99\x99\x99\x99\x99\x9a\x0a\
                    \0\x07effects\x08\0\x0dfoliage_color\0\x07#b6db61\x08\0\x0bgrass_co\
                    lor\0\x07#b6db61\x08\0\x0bwater_color\0\x07#5db7ef\0\x09\0\x08fea\
                    tures\x09\0\0\0\x0b\0\0\0\0\0\x08\0\0\0\x02\0\x1fminecraft:lake_lava_und\
                    erground\0\x1bminecraft:lake_lava_surface\x08\0\0\0\x01\0\x18min\
                    ecraft:amethyst_geode\x08\0\0\0\x02\0\x16minecraft:monster_room\0\x1bminec\
                    raft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\0\0\0\x1e\0\x12mi\
                    necraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1bminecraft:ore_granit\
                    e_upper\0\x1bminecraft:ore_granite_lower\0\x1bminecraft:ore_diori\
                    te_upper\0\x1bminecraft:ore_diorite_lower\0\x1cminecraft:ore_andesite_\
                    upper\0\x1cminecraft:ore_andesite_lower\0\x12minecraft:ore_tuff\0\x18min\
                    ecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18minecraf\
                    t:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18minecraft:ore_iron_s\
                    mall\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\x15minecraft:ore_em\
                    erald\x08\0\0\0\x01\0\x16minecraft:ore_infested\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x05\0\x15m\
                    inecraft:glow_lichen\0\x1cminecraft:patch_tall_grass_2\0\x1bminec\
                    raft:patch_grass_plain\0\x17minecraft:flower_cherry\0\x16minecraf\
                    t:trees_cherry\x08\0\0\0\x01\0\x1aminecraft:freeze_top_layer\x01\0\x11has_preci\
                    pitation\x01\x06\0\x0btemperature?\xe0\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "cold_ocean",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x08creative\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0\x18minecraft:music.creative\0\x0a\0\x07default\x03\0\x09max_d\
                    elay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\x05sound\0\x14minec\
                    raft:music.game\0\x0a\0\x0aunderwater\x03\0\x09max_delay\0\0]\xc0\
                    \x03\0\x09min_delay\0\0.\xe0\x08\0\x05sound\0\x1bminecraft:music.under_water\0\
                    \0\x0a\0%minecraft:gameplay/natural_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_c\
                    osts\0\x0a\0\x12spawns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05coun\
                    t\0\0\0\x08\x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x07mo\
                    nster\x0a\0\0\0\x09\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:drowned\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\x09\0\x0dwat\
                    er_ambient\x0a\0\0\0\x02\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x03\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x0dminecraft:cod\x03\0\x06weight\0\0\0\x0f\0\x0a\0\
                    \x05count\x03\0\x0dmax_inclusive\0\0\0\x05\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x10minecraft:salmon\x03\0\
                    \x06weight\0\0\0\x0f\0\x09\0\x0ewater_creature\x0a\0\0\0\x02\x0a\0\x05coun\
                    t\x03\0\x0dmax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x0fminecraft:squid\x03\
                    \0\x06weight\0\0\0\x03\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x12mi\
                    necraft:nautilus\x03\0\x06weight\0\0\0\x02\0\0\0\x08\0\x08modifie\
                    r\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\x07#7ba4ff\0\x09\0\x07carvers\x08\0\0\
                    \0\x03\0\x0eminecraft:cave\0 minecraft:cave_extra_underground\0\x10mi\
                    necraft:canyon\x06\0\x08downfall?\xe0\0\0\0\0\0\0\x0a\0\x07effects\x08\
                    \0\x0bwater_color\0\x07#3d57d6\0\x09\0\x08features\x09\0\0\0\x0b\0\0\
                    \0\0\0\x08\0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminec\
                    raft:lake_lava_surface\x08\0\0\0\x01\0\x18minecraft:amethyst_geod\
                    e\x08\0\0\0\x02\0\x16minecraft:monster_room\0\x1bminecraft:monster\
                    _room_deep\0\0\0\0\0\0\0\0\0\0\x08\0\0\0\x1d\0\x12minecraft:ore_di\
                    rt\0\x14minecraft:ore_gravel\0\x1bminecraft:ore_granite_upper\0\x1b\
                    minecraft:ore_granite_lower\0\x1bminecraft:ore_diorite_upper\0\x1b\
                    minecraft:ore_diorite_lower\0\x1cminecraft:ore_andesite_upper\0\x1c\
                    minecraft:ore_andesite_lower\0\x12minecraft:ore_tuff\0\x18minecraf\
                    t:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18minecraft:ore_iron_u\
                    pper\0\x19minecraft:ore_iron_middle\0\x18minecraft:ore_iron_small\0\
                    \x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16minecraf\
                    t:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minecraft:ore_di\
                    amond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraft:ore_diamond_large\0\
                    \x1cminecraft:ore_diamond_buried\0\x13minecraft:ore_lapis\0\x1am\
                    inecraft:ore_lapis_buried\0\x14minecraft:ore_copper\0\x1aminecraf\
                    t:underwater_magma\0\x13minecraft:disk_sand\0\x13minecraft:disk_\
                    clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16min\
                    ecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x0b\0\x15\
                    minecraft:glow_lichen\0\x15minecraft:trees_water\0\x18minecraft:fl\
                    ower_default\0\x1eminecraft:patch_grass_badlands\0\x1fminecraft:brown_m\
                    ushroom_normal\0\x1dminecraft:red_mushroom_normal\0\x17minecraft:patch_p\
                    umpkin\0\x1aminecraft:patch_sugar_cane\0'minecraft:patch_firefly_\
                    bush_near_water\0\x17minecraft:seagrass_cold\0\x13minecraft:kelp\
                    _cold\x08\0\0\0\x01\0\x1aminecraft:freeze_top_layer\x01\0\x11has_preci\
                    pitation\x01\x06\0\x0btemperature?\xe0\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "crimson_forest",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0\x1eminecraft:audio/ambient_sounds\x0a\0\x09\
                    additions\x08\0\x05sound\0*minecraft:ambient.crimson_forest.addition\
                    s\x06\0\x0btick_chance?\x86\xbb\x98\xc7\xe2\x82A\0\x08\0\x04loop\0%m\
                    inecraft:ambient.crimson_forest.loop\x0a\0\x04mood\x03\0\x13block_se\
                    arch_extent\0\0\0\x08\x06\0\x06offset@\0\0\0\0\0\0\0\x08\0\x05sound\0\
                    %minecraft:ambient.crimson_forest.mood\x03\0\x0atick_delay\0\0\x17p\
                    \0\0\x0a\0 minecraft:audio/background_music\x0a\0\x07default\x03\
                    \0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\x05sound\0\
                    %minecraft:music.nether.crimson_forest\0\0\x0a\0%minecraft:gameplay/natur\
                    al_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12sp\
                    awns_by_category\x09\0\x08creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\
                    \x0dmax_inclusive\0\0\0\x02\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x11minecraft:strid\
                    er\x03\0\x06weight\0\0\0<\0\x09\0\x07monster\x0a\0\0\0\x03\x0a\0\x05\
                    count\x03\0\x0dmax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x02\x08\0\
                    \x04type\0\x11minecraft:uniform\0\x08\0\x04type\0\x1aminecraft:zombif\
                    ied_piglin\x03\0\x06weight\0\0\0\x01\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x03\x08\0\x04type\0\x11minec\
                    raft:uniform\0\x08\0\x04type\0\x10minecraft:hoglin\x03\0\x06weig\
                    ht\0\0\0\x09\0\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x04\x03\
                    \0\x0dmin_inclusive\0\0\0\x03\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x10minecraft:piglin\x03\0\x06weight\0\0\0\x05\0\0\
                    \0\x08\0\x08modifier\0\x07overlay\0\x0a\0\"minecraft:visual/ambie\
                    nt_particles\x09\0\x08argument\x0a\0\0\0\x01\x0a\0\x08particle\x08\0\x04\
                    type\0\x17minecraft:crimson_spore\0\x06\0\x0bprobability?\x99\x99\x99\x99\x99\x99\x9a\0\x08\
                    \0\x08modifier\0\x06append\0\x08\0\x1aminecraft:visual/fog_color\0\
                    \x07#330303\0\x08\0\x07carvers\0\x15minecraft:nether_cave\x06\0\x08d\
                    ownfall\0\0\0\0\0\0\0\0\x0a\0\x07effects\x08\0\x0bwater_color\0\x07#3f\
                    76e4\0\x09\0\x08features\x09\0\0\0\x0a\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\
                    \0\0\0\0\0\0\0\0\x08\0\0\0\x0c\0\x15minecraft:spring_open\0\x14minec\
                    raft:patch_fire\0\x19minecraft:glowstone_extra\0\x13minecraft:glow\
                    stone\0\x13minecraft:ore_magma\0\x17minecraft:spring_closed\0\x1bminec\
                    raft:ore_gravel_nether\0\x18minecraft:ore_blackstone\0\x19minecraf\
                    t:ore_gold_nether\0\x1bminecraft:ore_quartz_nether\0\"minecraft:ore_ancie\
                    nt_debris_large\0\x1aminecraft:ore_debris_small\0\0\0\0\0\x08\0\0\
                    \0\x06\0\x15minecraft:spring_lava\0\x1fminecraft:brown_mushroom_norma\
                    l\0\x1dminecraft:red_mushroom_normal\0\x17minecraft:weeping_vine\
                    s\0\x17minecraft:crimson_fungi\0#minecraft:crimson_forest_vegetat\
                    ion\x01\0\x11has_precipitation\0\x06\0\x0btemperature@\0\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "dappled_forest",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x07default\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0 minecraft:music.overworld.forest\0\0\x0a\0%minecraft:gameplay/natur\
                    al_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12sp\
                    awns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\
                    \x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08c\
                    reature\x0a\0\0\0\x06\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:sheep\x03\0\x06weight\0\0\0\x0c\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:pig\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:chicken\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:cow\x03\0\x06weight\0\0\0\x08\0\x0a\0\x05count\x03\0\x0dmax\
                    _inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x02\x08\0\x04type\0\x11minec\
                    raft:uniform\0\x08\0\x04type\0\x10minecraft:rabbit\x03\0\x06weig\
                    ht\0\0\0\x04\0\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x04\x03\
                    \0\x0dmin_inclusive\0\0\0\x02\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x0dminecraft:fox\x03\0\x06weight\0\0\0\x04\0\x09\0\x07mo\
                    nster\x0a\0\0\0\x08\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/fog_color\0\
                    \x07#ccd8e2\x08\0\x1aminecraft:visual/sky_color\0\x07#7ca3ff\x08\0 minec\
                    raft:visual/water_fog_color\0\x07#375154\0\x09\0\x07carvers\x08\0\0\0\x03\0\
                    \x0eminecraft:cave\0 minecraft:cave_extra_underground\0\x10minec\
                    raft:canyon\x06\0\x08downfall?\xe3333333\x0a\0\x07effects\x08\0\x11dr\
                    y_foliage_color\0\x07#8c3a04\x08\0\x0dfoliage_color\0\x07#e68e30\
                    \x08\0\x0bgrass_color\0\x07#df6827\x08\0\x0bwater_color\0\x07#375\
                    154\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\0\0\0\x02\0\x1fm\
                    inecraft:lake_lava_underground\0\x1bminecraft:lake_lava_surface\x08\0\0\
                    \0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x02\0\x16minecraf\
                    t:monster_room\0\x1bminecraft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x1d\0\x12minecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1b\
                    minecraft:ore_granite_upper\0\x1bminecraft:ore_granite_lower\0\x1b\
                    minecraft:ore_diorite_upper\0\x1bminecraft:ore_diorite_lower\0\x1c\
                    minecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_lower\0\x12\
                    minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18\
                    minecraft:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18min\
                    ecraft:ore_iron_small\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x05\0\x15m\
                    inecraft:glow_lichen\0\x1eminecraft:trees_dappled_forest\0'minec\
                    raft:brown_mushroom_dappled_forest\0\x19minecraft:patch_red_shrub\0\x1cminec\
                    raft:patch_grass_forest\x08\0\0\0\x01\0\x1aminecraft:freeze_top_layer\x01\0\x11has_preci\
                    pitation\x01\x06\0\x0btemperature?\xe3333333\0",
            },
            StaticRegistryEntry {
                name: "dark_forest",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x07default\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0 minecraft:music.overworld.forest\0\0\x0a\0%minecraft:gameplay/natur\
                    al_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12sp\
                    awns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\
                    \x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08c\
                    reature\x0a\0\0\0\x04\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:sheep\x03\0\x06weight\0\0\0\x0c\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:pig\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:chicken\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:cow\x03\0\x06weight\0\0\0\x08\0\x09\0\x07monster\x0a\0\0\0\x08\
                    \x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10minecraft:spider\x03\0\x06weig\
                    ht\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10minecraf\
                    t:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#79a6ff\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 m\
                    inecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xe9\x99\x99\x99\x99\x99\x9a\x0a\0\x07effects\x08\0\x11dr\
                    y_foliage_color\0\x07#7b5334\x08\0\x14grass_color_modifier\0\x0b\
                    dark_forest\x08\0\x0bwater_color\0\x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\
                    \0\0\0\x08\0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminec\
                    raft:lake_lava_surface\x08\0\0\0\x01\0\x18minecraft:amethyst_geod\
                    e\x08\0\0\0\x02\0\x16minecraft:monster_room\0\x1bminecraft:monster\
                    _room_deep\0\0\0\0\0\0\0\0\0\0\x08\0\0\0\x1d\0\x12minecraft:ore_di\
                    rt\0\x14minecraft:ore_gravel\0\x1bminecraft:ore_granite_upper\0\x1b\
                    minecraft:ore_granite_lower\0\x1bminecraft:ore_diorite_upper\0\x1b\
                    minecraft:ore_diorite_lower\0\x1cminecraft:ore_andesite_upper\0\x1c\
                    minecraft:ore_andesite_lower\0\x12minecraft:ore_tuff\0\x18minecraf\
                    t:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18minecraft:ore_iron_u\
                    pper\0\x19minecraft:ore_iron_middle\0\x18minecraft:ore_iron_small\0\
                    \x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16minecraf\
                    t:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minecraft:ore_di\
                    amond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraft:ore_diamond_large\0\
                    \x1cminecraft:ore_diamond_buried\0\x13minecraft:ore_lapis\0\x1am\
                    inecraft:ore_lapis_buried\0\x14minecraft:ore_copper\0\x1aminecraf\
                    t:underwater_magma\0\x13minecraft:disk_sand\0\x13minecraft:disk_\
                    clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16min\
                    ecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x0b\0\x15\
                    minecraft:glow_lichen\0 minecraft:dark_forest_vegetation\0\x18min\
                    ecraft:forest_flowers\0\x18minecraft:flower_default\0\x1cminecraf\
                    t:patch_grass_forest\0\x1fminecraft:brown_mushroom_normal\0\x1dminec\
                    raft:red_mushroom_normal\0\x1bminecraft:patch_leaf_litter\0\x17mi\
                    necraft:patch_pumpkin\0\x1aminecraft:patch_sugar_cane\0'minecraf\
                    t:patch_firefly_bush_near_water\x08\0\0\0\x01\0\x1aminecraft:fre\
                    eze_top_layer\x01\0\x11has_precipitation\x01\x06\0\x0btemperatur\
                    e?\xe6ffffff\0",
            },
            StaticRegistryEntry {
                name: "deep_cold_ocean",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x08creative\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0\x18minecraft:music.creative\0\x0a\0\x07default\x03\0\x09max_d\
                    elay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\x05sound\0\x14minec\
                    raft:music.game\0\x0a\0\x0aunderwater\x03\0\x09max_delay\0\0]\xc0\
                    \x03\0\x09min_delay\0\0.\xe0\x08\0\x05sound\0\x1bminecraft:music.under_water\0\
                    \0\x0a\0%minecraft:gameplay/natural_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_c\
                    osts\0\x0a\0\x12spawns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05coun\
                    t\0\0\0\x08\x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x07mo\
                    nster\x0a\0\0\0\x09\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:drowned\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\x09\0\x0dwat\
                    er_ambient\x0a\0\0\0\x02\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x03\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x0dminecraft:cod\x03\0\x06weight\0\0\0\x0f\0\x0a\0\
                    \x05count\x03\0\x0dmax_inclusive\0\0\0\x05\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x10minecraft:salmon\x03\0\
                    \x06weight\0\0\0\x0f\0\x09\0\x0ewater_creature\x0a\0\0\0\x02\x0a\0\x05coun\
                    t\x03\0\x0dmax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x0fminecraft:squid\x03\
                    \0\x06weight\0\0\0\x03\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x12mi\
                    necraft:nautilus\x03\0\x06weight\0\0\0\x02\0\0\0\x08\0\x08modifie\
                    r\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\x07#7ba4ff\0\x09\0\x07carvers\x08\0\0\
                    \0\x03\0\x0eminecraft:cave\0 minecraft:cave_extra_underground\0\x10mi\
                    necraft:canyon\x06\0\x08downfall?\xe0\0\0\0\0\0\0\x0a\0\x07effects\x08\
                    \0\x0bwater_color\0\x07#3d57d6\0\x09\0\x08features\x09\0\0\0\x0b\0\0\
                    \0\0\0\x08\0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminec\
                    raft:lake_lava_surface\x08\0\0\0\x01\0\x18minecraft:amethyst_geod\
                    e\x08\0\0\0\x02\0\x16minecraft:monster_room\0\x1bminecraft:monster\
                    _room_deep\0\0\0\0\0\0\0\0\0\0\x08\0\0\0\x1d\0\x12minecraft:ore_di\
                    rt\0\x14minecraft:ore_gravel\0\x1bminecraft:ore_granite_upper\0\x1b\
                    minecraft:ore_granite_lower\0\x1bminecraft:ore_diorite_upper\0\x1b\
                    minecraft:ore_diorite_lower\0\x1cminecraft:ore_andesite_upper\0\x1c\
                    minecraft:ore_andesite_lower\0\x12minecraft:ore_tuff\0\x18minecraf\
                    t:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18minecraft:ore_iron_u\
                    pper\0\x19minecraft:ore_iron_middle\0\x18minecraft:ore_iron_small\0\
                    \x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16minecraf\
                    t:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minecraft:ore_di\
                    amond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraft:ore_diamond_large\0\
                    \x1cminecraft:ore_diamond_buried\0\x13minecraft:ore_lapis\0\x1am\
                    inecraft:ore_lapis_buried\0\x14minecraft:ore_copper\0\x1aminecraf\
                    t:underwater_magma\0\x13minecraft:disk_sand\0\x13minecraft:disk_\
                    clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16min\
                    ecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x0b\0\x15\
                    minecraft:glow_lichen\0\x15minecraft:trees_water\0\x18minecraft:fl\
                    ower_default\0\x1eminecraft:patch_grass_badlands\0\x1fminecraft:brown_m\
                    ushroom_normal\0\x1dminecraft:red_mushroom_normal\0\x17minecraft:patch_p\
                    umpkin\0\x1aminecraft:patch_sugar_cane\0'minecraft:patch_firefly_\
                    bush_near_water\0\x1cminecraft:seagrass_deep_cold\0\x13minecraft:ke\
                    lp_cold\x08\0\0\0\x01\0\x1aminecraft:freeze_top_layer\x01\0\x11has_preci\
                    pitation\x01\x06\0\x0btemperature?\xe0\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "deep_dark",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x07default\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0#minecraft:music.overworld.deep_dark\0\0\x0a\0%minecraf\
                    t:gameplay/natural_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_c\
                    osts\0\x0a\0\x12spawns_by_category\x09\0\x07ambient\0\0\0\0\0\x09\
                    \0\x08axolotls\0\0\0\0\0\x09\0\x08creature\0\0\0\0\0\x09\0\x04misc\
                    \0\0\0\0\0\x09\0\x07monster\0\0\0\0\0\x09\0\x1aunderground_water_\
                    creature\0\0\0\0\0\x09\0\x0dwater_ambient\0\0\0\0\0\x09\0\x0ewat\
                    er_creature\0\0\0\0\0\0\0\x08\0\x08modifier\0\x07overlay\0\x08\0\x1a\
                    minecraft:visual/sky_color\0\x07#78a7ff\0\x09\0\x07carvers\x08\0\0\0\x03\0\
                    \x0eminecraft:cave\0 minecraft:cave_extra_underground\0\x10minec\
                    raft:canyon\x06\0\x08downfall?\xd9\x99\x99\x99\x99\x99\x9a\x0a\0\x07effe\
                    cts\x08\0\x0bwater_color\0\x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\
                    \0\0\0\0\0\0\0\0\x08\0\0\0\x01\0\x18minecraft:amethyst_geode\x08\
                    \0\0\0\x02\0\x16minecraft:monster_room\0\x1bminecraft:monster_room_deep\0\
                    \0\0\0\0\0\0\0\0\0\x08\0\0\0\x1d\0\x12minecraft:ore_dirt\0\x14minec\
                    raft:ore_gravel\0\x1bminecraft:ore_granite_upper\0\x1bminecraft:ore_granit\
                    e_lower\0\x1bminecraft:ore_diorite_upper\0\x1bminecraft:ore_diori\
                    te_lower\0\x1cminecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_\
                    lower\0\x12minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18\
                    minecraft:ore_coal_lower\0\x18minecraft:ore_iron_upper\0\x19minec\
                    raft:ore_iron_middle\0\x18minecraft:ore_iron_small\0\x12minecraf\
                    t:ore_gold\0\x18minecraft:ore_gold_lower\0\x16minecraft:ore_redst\
                    one\0\x1cminecraft:ore_redstone_lower\0\x15minecraft:ore_diamond\0\x1cminec\
                    raft:ore_diamond_medium\0\x1bminecraft:ore_diamond_large\0\x1cminec\
                    raft:ore_diamond_buried\0\x13minecraft:ore_lapis\0\x1aminecraft:ore_lapi\
                    s_buried\0\x14minecraft:ore_copper\0\x1aminecraft:underwater_magma\0\x13\
                    minecraft:disk_sand\0\x13minecraft:disk_clay\0\x15minecraft:disk\
                    _gravel\x08\0\0\0\x02\0\x14minecraft:sculk_vein\0\x1fminecraft:scu\
                    lk_patch_deep_dark\0\0\0\0\0\x08\0\0\0\x08\0\x15minecraft:glow_lich\
                    en\0\x1cminecraft:patch_tall_grass_2\0\x16minecraft:trees_plains\
                    \0\x17minecraft:flower_plains\0\x1bminecraft:patch_grass_plain\0\x1fminec\
                    raft:brown_mushroom_normal\0\x1dminecraft:red_mushroom_normal\0\x17m\
                    inecraft:patch_pumpkin\x08\0\0\0\x01\0\x1aminecraft:freeze_top_layer\x01\0\x11has_preci\
                    pitation\x01\x06\0\x0btemperature?\xe9\x99\x99\x99\x99\x99\x9a\0",
            },
            StaticRegistryEntry {
                name: "deep_frozen_ocean",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0%minecraft:gameplay/natural_mob_spawns\x0a\
                    \0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12spawns_by_categor\
                    y\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\x08\0\x04type\0\x0dminec\
                    raft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08creature\x0a\0\0\0\
                    \x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x02\x03\0\x0dmin_i\
                    nclusive\0\0\0\x01\x08\0\x04type\0\x11minecraft:uniform\0\x08\0\x04\
                    type\0\x14minecraft:polar_bear\x03\0\x06weight\0\0\0\x01\0\x09\0\
                    \x07monster\x0a\0\0\0\x0b\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:drowned\x03\0\x06weight\0\0\0\x05\0\x03\0\x05coun\
                    t\0\0\0\x04\x08\0\x04type\0\x13minecraft:frostbite\x03\0\x06weig\
                    ht\0\0\0\x19\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fminec\
                    raft:stray\x03\0\x06weight\0\0\0_\0\x09\0\x1aunderground_water_creatur\
                    e\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\x09\0\x0dwat\
                    er_ambient\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x05\x03\0\x0dm\
                    in_inclusive\0\0\0\x01\x08\0\x04type\0\x11minecraft:uniform\0\x08\0\x04\
                    type\0\x10minecraft:salmon\x03\0\x06weight\0\0\0\x0f\0\x09\0\x0ewat\
                    er_creature\x0a\0\0\0\x02\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x04\x03\
                    \0\x0dmin_inclusive\0\0\0\x01\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x0fminecraft:squid\x03\0\x06weight\0\0\0\x01\0\x03\0\x05coun\
                    t\0\0\0\x01\x08\0\x04type\0\x12minecraft:nautilus\x03\0\x06weight\
                    \0\0\0\x02\0\0\0\x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminec\
                    raft:visual/sky_color\0\x07#7ba4ff\0\x09\0\x07carvers\x08\0\0\0\x03\0\
                    \x0eminecraft:cave\0 minecraft:cave_extra_underground\0\x10minec\
                    raft:canyon\x06\0\x08downfall?\xe0\0\0\0\0\0\0\x0a\0\x07effects\x08\
                    \0\x0bwater_color\0\x07#3938c9\0\x09\0\x08features\x09\0\0\0\x0b\0\0\
                    \0\0\0\x08\0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminec\
                    raft:lake_lava_surface\x08\0\0\0\x03\0\x18minecraft:iceberg_packe\
                    d\0\x16minecraft:iceberg_blue\0\x18minecraft:amethyst_geode\x08\0\0\
                    \0\x02\0\x16minecraft:monster_room\0\x1bminecraft:monster_room_deep\x08\
                    \0\0\0\x01\0\x12minecraft:blue_ice\0\0\0\0\0\x08\0\0\0\x1d\0\x12m\
                    inecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1bminecraft:ore_granit\
                    e_upper\0\x1bminecraft:ore_granite_lower\0\x1bminecraft:ore_diori\
                    te_upper\0\x1bminecraft:ore_diorite_lower\0\x1cminecraft:ore_andesite_\
                    upper\0\x1cminecraft:ore_andesite_lower\0\x12minecraft:ore_tuff\0\x18min\
                    ecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18minecraf\
                    t:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18minecraft:ore_iron_s\
                    mall\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x09\0\x15m\
                    inecraft:glow_lichen\0\x15minecraft:trees_water\0\x18minecraft:fl\
                    ower_default\0\x1eminecraft:patch_grass_badlands\0\x1fminecraft:brown_m\
                    ushroom_normal\0\x1dminecraft:red_mushroom_normal\0\x17minecraft:patch_p\
                    umpkin\0\x1aminecraft:patch_sugar_cane\0'minecraft:patch_firefly_\
                    bush_near_water\x08\0\0\0\x01\0\x1aminecraft:freeze_top_layer\x01\0\x11has_preci\
                    pitation\x01\x06\0\x0btemperature?\xe0\0\0\0\0\0\0\x08\0\x14tempera\
                    ture_modifier\0\x06frozen\0",
            },
            StaticRegistryEntry {
                name: "deep_lukewarm_ocean",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x08creative\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0\x18minecraft:music.creative\0\x0a\0\x07default\x03\0\x09max_d\
                    elay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\x05sound\0\x14minec\
                    raft:music.game\0\x0a\0\x0aunderwater\x03\0\x09max_delay\0\0]\xc0\
                    \x03\0\x09min_delay\0\0.\xe0\x08\0\x05sound\0\x1bminecraft:music.under_water\0\
                    \0\x0a\0%minecraft:gameplay/natural_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_c\
                    osts\0\x0a\0\x12spawns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05coun\
                    t\0\0\0\x08\x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x07mo\
                    nster\x0a\0\0\0\x09\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:drowned\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\x09\0\x0dwat\
                    er_ambient\x0a\0\0\0\x03\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x03\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x0dminecraft:cod\x03\0\x06weight\0\0\0\x08\0\x0a\
                    \0\x05count\x03\0\x0dmax_inclusive\0\0\0\x03\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x14minecraft:puffe\
                    rfish\x03\0\x06weight\0\0\0\x05\0\x03\0\x05count\0\0\0\x08\x08\0\
                    \x04type\0\x17minecraft:tropical_fish\x03\0\x06weight\0\0\0\x19\0\x09\0\
                    \x0ewater_creature\x0a\0\0\0\x03\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x04\x03\
                    \0\x0dmin_inclusive\0\0\0\x01\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x0fminecraft:squid\x03\0\x06weight\0\0\0\x08\0\x0a\
                    \0\x05count\x03\0\x0dmax_inclusive\0\0\0\x02\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x11minecraft:dolph\
                    in\x03\0\x06weight\0\0\0\x02\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x12minecraft:nautilus\x03\0\x06weight\0\0\0\x05\0\0\0\x08\
                    \0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#7ba4ff\x08\0 minecraft:visual/water_fog_color\0\x07#041633\0\
                    \x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 minecraft:cave_\
                    extra_underground\0\x10minecraft:canyon\x06\0\x08downfall?\xe0\0\0\0\0\0\0\x0a\0\x07effe\
                    cts\x08\0\x0bwater_color\0\x07#45adf2\0\x09\0\x08features\x09\0\0\0\x0b\0\0\
                    \0\0\0\x08\0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminec\
                    raft:lake_lava_surface\x08\0\0\0\x01\0\x18minecraft:amethyst_geod\
                    e\x08\0\0\0\x02\0\x16minecraft:monster_room\0\x1bminecraft:monster\
                    _room_deep\0\0\0\0\0\0\0\0\0\0\x08\0\0\0\x1d\0\x12minecraft:ore_di\
                    rt\0\x14minecraft:ore_gravel\0\x1bminecraft:ore_granite_upper\0\x1b\
                    minecraft:ore_granite_lower\0\x1bminecraft:ore_diorite_upper\0\x1b\
                    minecraft:ore_diorite_lower\0\x1cminecraft:ore_andesite_upper\0\x1c\
                    minecraft:ore_andesite_lower\0\x12minecraft:ore_tuff\0\x18minecraf\
                    t:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18minecraft:ore_iron_u\
                    pper\0\x19minecraft:ore_iron_middle\0\x18minecraft:ore_iron_small\0\
                    \x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16minecraf\
                    t:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minecraft:ore_di\
                    amond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraft:ore_diamond_large\0\
                    \x1cminecraft:ore_diamond_buried\0\x13minecraft:ore_lapis\0\x1am\
                    inecraft:ore_lapis_buried\0\x14minecraft:ore_copper\0\x1aminecraf\
                    t:underwater_magma\0\x13minecraft:disk_sand\0\x13minecraft:disk_\
                    clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16min\
                    ecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x0b\0\x15\
                    minecraft:glow_lichen\0\x15minecraft:trees_water\0\x18minecraft:fl\
                    ower_default\0\x1eminecraft:patch_grass_badlands\0\x1fminecraft:brown_m\
                    ushroom_normal\0\x1dminecraft:red_mushroom_normal\0\x17minecraft:patch_p\
                    umpkin\0\x1aminecraft:patch_sugar_cane\0'minecraft:patch_firefly_\
                    bush_near_water\0\x1cminecraft:seagrass_deep_warm\0\x13minecraft:ke\
                    lp_warm\x08\0\0\0\x01\0\x1aminecraft:freeze_top_layer\x01\0\x11has_preci\
                    pitation\x01\x06\0\x0btemperature?\xe0\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "deep_ocean",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x08creative\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0\x18minecraft:music.creative\0\x0a\0\x07default\x03\0\x09max_d\
                    elay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\x05sound\0\x14minec\
                    raft:music.game\0\x0a\0\x0aunderwater\x03\0\x09max_delay\0\0]\xc0\
                    \x03\0\x09min_delay\0\0.\xe0\x08\0\x05sound\0\x1bminecraft:music.under_water\0\
                    \0\x0a\0%minecraft:gameplay/natural_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_c\
                    osts\0\x0a\0\x12spawns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05coun\
                    t\0\0\0\x08\x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x07mo\
                    nster\x0a\0\0\0\x09\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:drowned\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\x09\0\x0dwat\
                    er_ambient\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x03\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x0dminecraft:cod\x03\0\x06weight\0\0\0\x0a\0\x09\0\x0ewat\
                    er_creature\x0a\0\0\0\x03\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x04\x03\
                    \0\x0dmin_inclusive\0\0\0\x01\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x0fminecraft:squid\x03\0\x06weight\0\0\0\x01\0\x0a\0\
                    \x05count\x03\0\x0dmax_inclusive\0\0\0\x02\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x11minecraft:dolph\
                    in\x03\0\x06weight\0\0\0\x01\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x12minecraft:nautilus\x03\0\x06weight\0\0\0\x05\0\0\0\x08\
                    \0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#7ba4ff\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 m\
                    inecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xe0\0\0\0\0\0\0\x0a\0\x07effects\x08\0\x0bwater_color\0\
                    \x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\0\0\0\x02\0\x1fm\
                    inecraft:lake_lava_underground\0\x1bminecraft:lake_lava_surface\x08\0\0\
                    \0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x02\0\x16minecraf\
                    t:monster_room\0\x1bminecraft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x1d\0\x12minecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1b\
                    minecraft:ore_granite_upper\0\x1bminecraft:ore_granite_lower\0\x1b\
                    minecraft:ore_diorite_upper\0\x1bminecraft:ore_diorite_lower\0\x1c\
                    minecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_lower\0\x12\
                    minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18\
                    minecraft:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18min\
                    ecraft:ore_iron_small\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x0b\0\x15\
                    minecraft:glow_lichen\0\x15minecraft:trees_water\0\x18minecraft:fl\
                    ower_default\0\x1eminecraft:patch_grass_badlands\0\x1fminecraft:brown_m\
                    ushroom_normal\0\x1dminecraft:red_mushroom_normal\0\x17minecraft:patch_p\
                    umpkin\0\x1aminecraft:patch_sugar_cane\0'minecraft:patch_firefly_\
                    bush_near_water\0\x17minecraft:seagrass_deep\0\x13minecraft:kelp\
                    _cold\x08\0\0\0\x01\0\x1aminecraft:freeze_top_layer\x01\0\x11has_preci\
                    pitation\x01\x06\0\x0btemperature?\xe0\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "desert",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x07default\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0 minecraft:music.overworld.desert\0\0\x0a\0%minecraft:gameplay/natur\
                    al_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12sp\
                    awns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\
                    \x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08c\
                    reature\x0a\0\0\0\x02\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x03\x03\
                    \0\x0dmin_inclusive\0\0\0\x02\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x10minecraft:rabbit\x03\0\x06weight\0\0\0\x0c\0\
                    \x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fminecraft:camel\x03\
                    \0\x06weight\0\0\0\x01\0\x09\0\x07monster\x0a\0\0\0\x0a\x03\0\x05coun\
                    t\0\0\0\x04\x08\0\x04type\0\x10minecraft:spider\x03\0\x06weight\0\0\0d\
                    \0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10minecraft:zombie\x03\0\x06weig\
                    ht\0\0\0\x13\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x19minec\
                    raft:zombie_villager\x03\0\x06weight\0\0\0\x01\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x12\
                    minecraft:skeleton\x03\0\x06weight\0\0\02\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11mine\
                    craft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0eminec\
                    raft:husk\x03\0\x06weight\0\0\0P\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:parched\x03\0\x06weight\0\0\02\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x01\0#minecraft:gameplay/snow_\
                    golem_melts\x01\x08\0\x1aminecraft:visual/sky_color\0\x07#6eb1ff\0\
                    \x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 minecraft:cave_\
                    extra_underground\0\x10minecraft:canyon\x06\0\x08downfall\0\0\0\0\0\0\0\0\x0a\0\x07effe\
                    cts\x08\0\x0bwater_color\0\x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\
                    \0\0\0\x08\0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminec\
                    raft:lake_lava_surface\x08\0\0\0\x01\0\x18minecraft:amethyst_geod\
                    e\x08\0\0\0\x04\0\x16minecraft:fossil_upper\0\x16minecraft:fossil_\
                    lower\0\x16minecraft:monster_room\0\x1bminecraft:monster_room_deep\x08\
                    \0\0\0\x01\0\x15minecraft:desert_well\0\0\0\0\0\x08\0\0\0\x1d\0\x12m\
                    inecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1bminecraft:ore_granit\
                    e_upper\0\x1bminecraft:ore_granite_lower\0\x1bminecraft:ore_diori\
                    te_upper\0\x1bminecraft:ore_diorite_lower\0\x1cminecraft:ore_andesite_\
                    upper\0\x1cminecraft:ore_andesite_lower\0\x12minecraft:ore_tuff\0\x18min\
                    ecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18minecraf\
                    t:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18minecraft:ore_iron_s\
                    mall\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x0a\0\x15minec\
                    raft:glow_lichen\0\x18minecraft:flower_default\0\x1eminecraft:patch_g\
                    rass_badlands\0 minecraft:patch_dry_grass_desert\0\x1bminecraft:patch_d\
                    ead_bush_2\0\x1fminecraft:brown_mushroom_normal\0\x1dminecraft:red_\
                    mushroom_normal\0!minecraft:patch_sugar_cane_desert\0\x17minecraf\
                    t:patch_pumpkin\0\x1dminecraft:patch_cactus_desert\x08\0\0\0\x01\0\x1ami\
                    necraft:freeze_top_layer\x01\0\x11has_precipitation\0\x06\0\x0btempera\
                    ture@\0\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "dripstone_caves",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x07default\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0)minecraft:music.overworld.dripstone_caves\0\0\x0a\0%m\
                    inecraft:gameplay/natural_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_c\
                    osts\0\x0a\0\x12spawns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05coun\
                    t\0\0\0\x08\x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x07mo\
                    nster\x0a\0\0\0\x09\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:drowned\x03\0\x06weight\0\0\0_\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#78a7ff\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 m\
                    inecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xd9\x99\x99\x99\x99\x99\x9a\x0a\0\x07effects\x08\0\x0bw\
                    ater_color\0\x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\
                    \0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminecraft:lake_lava_su\
                    rface\x08\0\0\0\x02\0\x18minecraft:amethyst_geode\0\x19minecraft:large_d\
                    ripstone\x08\0\0\0\x02\0\x16minecraft:monster_room\0\x1bminecraf\
                    t:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\0\0\0\x1d\0\x12minec\
                    raft:ore_dirt\0\x14minecraft:ore_gravel\0\x1bminecraft:ore_granit\
                    e_upper\0\x1bminecraft:ore_granite_lower\0\x1bminecraft:ore_diori\
                    te_upper\0\x1bminecraft:ore_diorite_lower\0\x1cminecraft:ore_andesite_\
                    upper\0\x1cminecraft:ore_andesite_lower\0\x12minecraft:ore_tuff\0\x18min\
                    ecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18minecraf\
                    t:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18minecraft:ore_iron_s\
                    mall\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x1aminecraft:ore_coppe\
                    r_large\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\x08\0\0\0\x02\0\x1bminec\
                    raft:dripstone_cluster\0\x1bminecraft:pointed_dripstone\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x08\0\
                    \x15minecraft:glow_lichen\0\x1cminecraft:patch_tall_grass_2\0\x16min\
                    ecraft:trees_plains\0\x17minecraft:flower_plains\0\x1bminecraft:patch_g\
                    rass_plain\0\x1fminecraft:brown_mushroom_normal\0\x1dminecraft:red_\
                    mushroom_normal\0\x17minecraft:patch_pumpkin\x08\0\0\0\x01\0\x1ami\
                    necraft:freeze_top_layer\x01\0\x11has_precipitation\x01\x06\0\x0b\
                    temperature?\xe9\x99\x99\x99\x99\x99\x9a\0",
            },
            StaticRegistryEntry {
                name: "end_barrens",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0%minecraft:gameplay/natural_mob_spawns\x0a\
                    \0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12spawns_by_categor\
                    y\x09\0\x07monster\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x12mi\
                    necraft:enderman\x03\0\x06weight\0\0\0\x0a\0\0\0\x08\0\x08modifie\
                    r\0\x07overlay\0\x08\0\x1aminecraft:visual/fog_color\0\x07#181318\x08\0\x1ami\
                    necraft:visual/sky_color\0\x07#000000\0\x09\0\x07carvers\0\0\0\0\0\x06\0\x08d\
                    ownfall?\xe0\0\0\0\0\0\0\x0a\0\x07effects\x08\0\x0bwater_color\0\
                    \x07#3f76e4\0\x09\0\x08features\0\0\0\0\0\x01\0\x11has_precipita\
                    tion\0\x06\0\x0btemperature?\xe0\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "end_highlands",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0%minecraft:gameplay/natural_mob_spawns\x0a\
                    \0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12spawns_by_categor\
                    y\x09\0\x07monster\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x12mi\
                    necraft:enderman\x03\0\x06weight\0\0\0\x0a\0\0\0\x08\0\x08modifie\
                    r\0\x07overlay\0\x08\0\x1aminecraft:visual/fog_color\0\x07#181318\x08\0\x1ami\
                    necraft:visual/sky_color\0\x07#000000\0\x09\0\x07carvers\0\0\0\0\0\x06\0\x08d\
                    ownfall?\xe0\0\0\0\0\0\0\x0a\0\x07effects\x08\0\x0bwater_color\0\
                    \x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0a\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x01\0\x1cminecraft:end_gateway_return\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x01\0\x16minecraft:chorus_plant\x01\0\x11has_precipitation\
                    \0\x06\0\x0btemperature?\xe0\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "end_midlands",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0%minecraft:gameplay/natural_mob_spawns\x0a\
                    \0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12spawns_by_categor\
                    y\x09\0\x07monster\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x12mi\
                    necraft:enderman\x03\0\x06weight\0\0\0\x0a\0\0\0\x08\0\x08modifie\
                    r\0\x07overlay\0\x08\0\x1aminecraft:visual/fog_color\0\x07#181318\x08\0\x1ami\
                    necraft:visual/sky_color\0\x07#000000\0\x09\0\x07carvers\0\0\0\0\0\x06\0\x08d\
                    ownfall?\xe0\0\0\0\0\0\0\x0a\0\x07effects\x08\0\x0bwater_color\0\
                    \x07#3f76e4\0\x09\0\x08features\0\0\0\0\0\x01\0\x11has_precipita\
                    tion\0\x06\0\x0btemperature?\xe0\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "eroded_badlands",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x07default\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0\"minecraft:music.overworld.badlands\0\0\x06\07minecraf\
                    t:gameplay/creature_world_gen_spawn_probability?\x9e\xb8Q\xeb\x85\x1e\
                    \xb8\x0a\0%minecraft:gameplay/natural_mob_spawns\x0a\0\x08argumen\
                    t\x0a\0\x0bspawn_costs\0\x0a\0\x12spawns_by_category\x09\0\x07amb\
                    ient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\x08\0\x04type\0\x0dminec\
                    raft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08creature\x0a\0\0\0\
                    \x05\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fminecraft:sheep\
                    \x03\0\x06weight\0\0\0\x0c\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:pig\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:chicken\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:cow\x03\0\x06weight\0\0\0\x08\0\x0a\0\x05count\x03\0\x0dmax\
                    _inclusive\0\0\0\x02\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04type\0\x11minec\
                    raft:uniform\0\x08\0\x04type\0\x13minecraft:armadillo\x03\0\x06weig\
                    ht\0\0\0\x06\0\x09\0\x07monster\x0a\0\0\0\x08\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x01\0#minecraft:gameplay/snow_\
                    golem_melts\x01\x08\0\x1aminecraft:visual/sky_color\0\x07#6eb1ff\0\
                    \x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 minecraft:cave_\
                    extra_underground\0\x10minecraft:canyon\x06\0\x08downfall\0\0\0\0\0\0\0\0\x0a\0\x07effe\
                    cts\x08\0\x0dfoliage_color\0\x07#9e814d\x08\0\x0bgrass_color\0\x07#90814d\x08\0\
                    \x0bwater_color\0\x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\
                    \0\0\0\x08\0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminec\
                    raft:lake_lava_surface\x08\0\0\0\x01\0\x18minecraft:amethyst_geod\
                    e\x08\0\0\0\x02\0\x16minecraft:monster_room\0\x1bminecraft:monster\
                    _room_deep\0\0\0\0\0\0\0\0\0\0\x08\0\0\0\x1e\0\x12minecraft:ore_di\
                    rt\0\x14minecraft:ore_gravel\0\x1bminecraft:ore_granite_upper\0\x1b\
                    minecraft:ore_granite_lower\0\x1bminecraft:ore_diorite_upper\0\x1b\
                    minecraft:ore_diorite_lower\0\x1cminecraft:ore_andesite_upper\0\x1c\
                    minecraft:ore_andesite_lower\0\x12minecraft:ore_tuff\0\x18minecraf\
                    t:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18minecraft:ore_iron_u\
                    pper\0\x19minecraft:ore_iron_middle\0\x18minecraft:ore_iron_small\0\
                    \x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16minecraf\
                    t:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minecraft:ore_di\
                    amond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraft:ore_diamond_large\0\
                    \x1cminecraft:ore_diamond_buried\0\x13minecraft:ore_lapis\0\x1am\
                    inecraft:ore_lapis_buried\0\x14minecraft:ore_copper\0\x1aminecraf\
                    t:underwater_magma\0\x18minecraft:ore_gold_extra\0\x13minecraft:disk\
                    _sand\0\x13minecraft:disk_clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\
                    \0\0\0\x02\0\x16minecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\
                    \0\x0a\0\x15minecraft:glow_lichen\0\x1eminecraft:patch_grass_badla\
                    nds\0\"minecraft:patch_dry_grass_badlands\0\"minecraft:patch_dead_bush_\
                    badlands\0\x1fminecraft:brown_mushroom_normal\0\x1dminecraft:red_\
                    mushroom_normal\0#minecraft:patch_sugar_cane_badlands\0\x17minec\
                    raft:patch_pumpkin\0 minecraft:patch_cactus_decorated\0'minecraf\
                    t:patch_firefly_bush_near_water\x08\0\0\0\x01\0\x1aminecraft:fre\
                    eze_top_layer\x01\0\x11has_precipitation\0\x06\0\x0btemperature@\0\0\
                    \0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "flower_forest",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x07default\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0'minecraft:music.overworld.flower_forest\0\0\x0a\0%min\
                    ecraft:gameplay/natural_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_c\
                    osts\0\x0a\0\x12spawns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05coun\
                    t\0\0\0\x08\x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08c\
                    reature\x0a\0\0\0\x05\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:sheep\x03\0\x06weight\0\0\0\x0c\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:pig\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:chicken\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:cow\x03\0\x06weight\0\0\0\x08\0\x0a\0\x05count\x03\0\x0dmax\
                    _inclusive\0\0\0\x03\x03\0\x0dmin_inclusive\0\0\0\x02\x08\0\x04type\0\x11minec\
                    raft:uniform\0\x08\0\x04type\0\x10minecraft:rabbit\x03\0\x06weig\
                    ht\0\0\0\x04\0\x09\0\x07monster\x0a\0\0\0\x08\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#79a6ff\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 m\
                    inecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xe9\x99\x99\x99\x99\x99\x9a\x0a\0\x07effects\x08\0\x0bw\
                    ater_color\0\x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\
                    \0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminecraft:lake_lava_su\
                    rface\x08\0\0\0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x02\0\x16m\
                    inecraft:monster_room\0\x1bminecraft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x1d\0\x12minecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1b\
                    minecraft:ore_granite_upper\0\x1bminecraft:ore_granite_lower\0\x1b\
                    minecraft:ore_diorite_upper\0\x1bminecraft:ore_diorite_lower\0\x1c\
                    minecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_lower\0\x12\
                    minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18\
                    minecraft:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18min\
                    ecraft:ore_iron_small\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x0a\0\x15minec\
                    raft:glow_lichen\0\x1fminecraft:flower_forest_flowers\0\x1dminec\
                    raft:trees_flower_forest\0\x1eminecraft:flower_flower_forest\0\x1eminec\
                    raft:patch_grass_badlands\0\x1fminecraft:brown_mushroom_normal\0\x1d\
                    minecraft:red_mushroom_normal\0\x17minecraft:patch_pumpkin\0\x1am\
                    inecraft:patch_sugar_cane\0'minecraft:patch_firefly_bush_near_water\x08\
                    \0\0\0\x01\0\x1aminecraft:freeze_top_layer\x01\0\x11has_precipita\
                    tion\x01\x06\0\x0btemperature?\xe6ffffff\0",
            },
            StaticRegistryEntry {
                name: "forest",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x07default\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0 minecraft:music.overworld.forest\0\0\x0a\0%minecraft:gameplay/natur\
                    al_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12sp\
                    awns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\
                    \x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08c\
                    reature\x0a\0\0\0\x05\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:sheep\x03\0\x06weight\0\0\0\x0c\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:pig\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:chicken\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:cow\x03\0\x06weight\0\0\0\x08\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0eminec\
                    raft:wolf\x03\0\x06weight\0\0\0\x05\0\x09\0\x07monster\x0a\0\0\0\
                    \x08\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10minecraft:spider\x03\0\x06weig\
                    ht\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10minecraf\
                    t:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#79a6ff\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 m\
                    inecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xe9\x99\x99\x99\x99\x99\x9a\x0a\0\x07effects\x08\0\x0bw\
                    ater_color\0\x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\
                    \0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminecraft:lake_lava_su\
                    rface\x08\0\0\0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x02\0\x16m\
                    inecraft:monster_room\0\x1bminecraft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x1d\0\x12minecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1b\
                    minecraft:ore_granite_upper\0\x1bminecraft:ore_granite_lower\0\x1b\
                    minecraft:ore_diorite_upper\0\x1bminecraft:ore_diorite_lower\0\x1c\
                    minecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_lower\0\x12\
                    minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18\
                    minecraft:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18min\
                    ecraft:ore_iron_small\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x0b\0\x15\
                    minecraft:glow_lichen\0\x18minecraft:forest_flowers\0)minecraft:tr\
                    ees_birch_and_oak_leaf_litter\0\x14minecraft:patch_bush\0\x18min\
                    ecraft:flower_default\0\x1cminecraft:patch_grass_forest\0\x1fminec\
                    raft:brown_mushroom_normal\0\x1dminecraft:red_mushroom_normal\0\x17m\
                    inecraft:patch_pumpkin\0\x1aminecraft:patch_sugar_cane\0'minecraf\
                    t:patch_firefly_bush_near_water\x08\0\0\0\x01\0\x1aminecraft:fre\
                    eze_top_layer\x01\0\x11has_precipitation\x01\x06\0\x0btemperatur\
                    e?\xe6ffffff\0",
            },
            StaticRegistryEntry {
                name: "frozen_ocean",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0%minecraft:gameplay/natural_mob_spawns\x0a\
                    \0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12spawns_by_categor\
                    y\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\x08\0\x04type\0\x0dminec\
                    raft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08creature\x0a\0\0\0\
                    \x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x02\x03\0\x0dmin_i\
                    nclusive\0\0\0\x01\x08\0\x04type\0\x11minecraft:uniform\0\x08\0\x04\
                    type\0\x14minecraft:polar_bear\x03\0\x06weight\0\0\0\x01\0\x09\0\
                    \x07monster\x0a\0\0\0\x0b\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:drowned\x03\0\x06weight\0\0\0\x05\0\x03\0\x05coun\
                    t\0\0\0\x04\x08\0\x04type\0\x13minecraft:frostbite\x03\0\x06weig\
                    ht\0\0\0\x19\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fminec\
                    raft:stray\x03\0\x06weight\0\0\0_\0\x09\0\x1aunderground_water_creatur\
                    e\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\x09\0\x0dwat\
                    er_ambient\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x05\x03\0\x0dm\
                    in_inclusive\0\0\0\x01\x08\0\x04type\0\x11minecraft:uniform\0\x08\0\x04\
                    type\0\x10minecraft:salmon\x03\0\x06weight\0\0\0\x0f\0\x09\0\x0ewat\
                    er_creature\x0a\0\0\0\x02\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x04\x03\
                    \0\x0dmin_inclusive\0\0\0\x01\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x0fminecraft:squid\x03\0\x06weight\0\0\0\x01\0\x03\0\x05coun\
                    t\0\0\0\x01\x08\0\x04type\0\x12minecraft:nautilus\x03\0\x06weight\
                    \0\0\0\x02\0\0\0\x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminec\
                    raft:visual/sky_color\0\x07#7fa1ff\0\x09\0\x07carvers\x08\0\0\0\x03\0\
                    \x0eminecraft:cave\0 minecraft:cave_extra_underground\0\x10minec\
                    raft:canyon\x06\0\x08downfall?\xe0\0\0\0\0\0\0\x0a\0\x07effects\x08\
                    \0\x0bwater_color\0\x07#3938c9\0\x09\0\x08features\x09\0\0\0\x0b\0\0\
                    \0\0\0\x08\0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminec\
                    raft:lake_lava_surface\x08\0\0\0\x03\0\x18minecraft:iceberg_packe\
                    d\0\x16minecraft:iceberg_blue\0\x18minecraft:amethyst_geode\x08\0\0\
                    \0\x02\0\x16minecraft:monster_room\0\x1bminecraft:monster_room_deep\x08\
                    \0\0\0\x01\0\x12minecraft:blue_ice\0\0\0\0\0\x08\0\0\0\x1d\0\x12m\
                    inecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1bminecraft:ore_granit\
                    e_upper\0\x1bminecraft:ore_granite_lower\0\x1bminecraft:ore_diori\
                    te_upper\0\x1bminecraft:ore_diorite_lower\0\x1cminecraft:ore_andesite_\
                    upper\0\x1cminecraft:ore_andesite_lower\0\x12minecraft:ore_tuff\0\x18min\
                    ecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18minecraf\
                    t:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18minecraft:ore_iron_s\
                    mall\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x09\0\x15m\
                    inecraft:glow_lichen\0\x15minecraft:trees_water\0\x18minecraft:fl\
                    ower_default\0\x1eminecraft:patch_grass_badlands\0\x1fminecraft:brown_m\
                    ushroom_normal\0\x1dminecraft:red_mushroom_normal\0\x17minecraft:patch_p\
                    umpkin\0\x1aminecraft:patch_sugar_cane\0'minecraft:patch_firefly_\
                    bush_near_water\x08\0\0\0\x01\0\x1aminecraft:freeze_top_layer\x01\0\x11has_preci\
                    pitation\x01\x06\0\x0btemperature\0\0\0\0\0\0\0\0\x08\0\x14tempera\
                    ture_modifier\0\x06frozen\0",
            },
            StaticRegistryEntry {
                name: "frozen_peaks",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x07default\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0&minecraft:music.overworld.frozen_peaks\0\0\x01\0)minec\
                    raft:gameplay/increased_fire_burnout\x01\x0a\0%minecraft:gameplay/natur\
                    al_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12sp\
                    awns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\
                    \x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08c\
                    reature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x03\x03\
                    \0\x0dmin_inclusive\0\0\0\x01\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x0eminecraft:goat\x03\0\x06weight\0\0\0\x05\0\x09\
                    \0\x07monster\x0a\0\0\0\x0a\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x13min\
                    ecraft:frostbite\x03\0\x06weight\0\0\0\x19\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:stray\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#859dff\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 m\
                    inecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xec\xcc\xcc\xcc\xcc\xcc\xcd\x0a\0\x07effects\x08\0\x0bw\
                    ater_color\0\x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\
                    \0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminecraft:lake_lava_su\
                    rface\x08\0\0\0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x02\0\x16m\
                    inecraft:monster_room\0\x1bminecraft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x1e\0\x12minecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1b\
                    minecraft:ore_granite_upper\0\x1bminecraft:ore_granite_lower\0\x1b\
                    minecraft:ore_diorite_upper\0\x1bminecraft:ore_diorite_lower\0\x1c\
                    minecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_lower\0\x12\
                    minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18\
                    minecraft:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18min\
                    ecraft:ore_iron_small\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\x15minecraft:ore_em\
                    erald\x08\0\0\0\x01\0\x16minecraft:ore_infested\x08\0\0\0\x03\0\x16min\
                    ecraft:spring_water\0\x15minecraft:spring_lava\0\x1cminecraft:spring_l\
                    ava_frozen\x08\0\0\0\x01\0\x15minecraft:glow_lichen\x08\0\0\0\x01\0\x1ami\
                    necraft:freeze_top_layer\x01\0\x11has_precipitation\x01\x06\0\x0b\
                    temperature\xbf\xe6ffffff\0",
            },
            StaticRegistryEntry {
                name: "frozen_river",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x08creative\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0\x18minecraft:music.creative\0\x0a\0\x07default\x03\0\x09max_d\
                    elay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\x05sound\0\x14minec\
                    raft:music.game\0\x0a\0\x0aunderwater\x03\0\x09max_delay\0\0]\xc0\
                    \x03\0\x09min_delay\0\0.\xe0\x08\0\x05sound\0\x1bminecraft:music.under_water\0\
                    \0\x0a\0%minecraft:gameplay/natural_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_c\
                    osts\0\x0a\0\x12spawns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05coun\
                    t\0\0\0\x08\x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x07mo\
                    nster\x0a\0\0\0\x0b\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:drowned\x03\0\x06weight\0\0\0\x01\0\x03\0\x05coun\
                    t\0\0\0\x04\x08\0\x04type\0\x13minecraft:frostbite\x03\0\x06weig\
                    ht\0\0\0\x19\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fminec\
                    raft:stray\x03\0\x06weight\0\0\0_\0\x09\0\x1aunderground_water_creatur\
                    e\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\x09\0\x0dwat\
                    er_ambient\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x05\x03\0\x0dm\
                    in_inclusive\0\0\0\x01\x08\0\x04type\0\x11minecraft:uniform\0\x08\0\x04\
                    type\0\x10minecraft:salmon\x03\0\x06weight\0\0\0\x05\0\x09\0\x0ewat\
                    er_creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x04\x03\
                    \0\x0dmin_inclusive\0\0\0\x01\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x0fminecraft:squid\x03\0\x06weight\0\0\0\x02\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#7fa1ff\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 m\
                    inecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xe0\0\0\0\0\0\0\x0a\0\x07effects\x08\0\x0bwater_color\0\
                    \x07#3938c9\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\0\0\0\x02\0\x1fm\
                    inecraft:lake_lava_underground\0\x1bminecraft:lake_lava_surface\x08\0\0\
                    \0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x02\0\x16minecraf\
                    t:monster_room\0\x1bminecraft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x1d\0\x12minecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1b\
                    minecraft:ore_granite_upper\0\x1bminecraft:ore_granite_lower\0\x1b\
                    minecraft:ore_diorite_upper\0\x1bminecraft:ore_diorite_lower\0\x1c\
                    minecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_lower\0\x12\
                    minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18\
                    minecraft:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18min\
                    ecraft:ore_iron_small\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x0a\0\x15minec\
                    raft:glow_lichen\0\x15minecraft:trees_water\0\x14minecraft:patch_b\
                    ush\0\x18minecraft:flower_default\0\x1eminecraft:patch_grass_badla\
                    nds\0\x1fminecraft:brown_mushroom_normal\0\x1dminecraft:red_mushr\
                    oom_normal\0\x17minecraft:patch_pumpkin\0\x1aminecraft:patch_sugar_c\
                    ane\0'minecraft:patch_firefly_bush_near_water\x08\0\0\0\x01\0\x1ami\
                    necraft:freeze_top_layer\x01\0\x11has_precipitation\x01\x06\0\x0b\
                    temperature\0\0\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "grove",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x07default\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0\x1fminecraft:music.overworld.grove\0\0\x0a\0%minecraf\
                    t:gameplay/natural_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_c\
                    osts\0\x0a\0\x12spawns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05coun\
                    t\0\0\0\x08\x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08c\
                    reature\x0a\0\0\0\x03\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0eminec\
                    raft:wolf\x03\0\x06weight\0\0\0\x01\0\x0a\0\x05count\x03\0\x0dmax\
                    _inclusive\0\0\0\x03\x03\0\x0dmin_inclusive\0\0\0\x02\x08\0\x04type\0\x11minec\
                    raft:uniform\0\x08\0\x04type\0\x10minecraft:rabbit\x03\0\x06weig\
                    ht\0\0\0\x08\0\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x04\x03\
                    \0\x0dmin_inclusive\0\0\0\x02\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x0dminecraft:fox\x03\0\x06weight\0\0\0\x04\0\x09\0\x07mo\
                    nster\x0a\0\0\0\x08\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#81a0ff\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 m\
                    inecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xe9\x99\x99\x99\x99\x99\x9a\x0a\0\x07effects\x08\0\x0bw\
                    ater_color\0\x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\
                    \0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminecraft:lake_lava_su\
                    rface\x08\0\0\0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x02\0\x16m\
                    inecraft:monster_room\0\x1bminecraft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x1e\0\x12minecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1b\
                    minecraft:ore_granite_upper\0\x1bminecraft:ore_granite_lower\0\x1b\
                    minecraft:ore_diorite_upper\0\x1bminecraft:ore_diorite_lower\0\x1c\
                    minecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_lower\0\x12\
                    minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18\
                    minecraft:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18min\
                    ecraft:ore_iron_small\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\x15minecraft:ore_em\
                    erald\x08\0\0\0\x01\0\x16minecraft:ore_infested\x08\0\0\0\x03\0\x16min\
                    ecraft:spring_water\0\x15minecraft:spring_lava\0\x1cminecraft:spring_l\
                    ava_frozen\x08\0\0\0\x03\0\x15minecraft:glow_lichen\0\x15minecraf\
                    t:trees_grove\0\x17minecraft:patch_pumpkin\x08\0\0\0\x01\0\x1ami\
                    necraft:freeze_top_layer\x01\0\x11has_precipitation\x01\x06\0\x0b\
                    temperature\xbf\xc9\x99\x99\x99\x99\x99\x9a\0",
            },
            StaticRegistryEntry {
                name: "ice_caves",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x07default\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0&minecraft:music.overworld.sulfur_caves\0\0\x0a\0%min\
                    ecraft:gameplay/natural_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_c\
                    osts\0\x0a\0\x12spawns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05coun\
                    t\0\0\0\x08\x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x07mo\
                    nster\x0a\0\0\0\x0a\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x12mi\
                    necraft:skeleton\x03\0\x06weight\0\0\0Z\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:stray\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x13min\
                    ecraft:frostbite\x03\0\x06weight\0\0\02\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\02\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x09\
                    \0\x1aunderground_water_creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\
                    \x0dmax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x02\x08\0\
                    \x04type\0\x11minecraft:uniform\0\x08\0\x04type\0\x14minecraft:glow\
                    _squid\x03\0\x06weight\0\0\0\x0a\0\0\0\x08\0\x08modifier\0\x07over\
                    lay\0\x08\0\x1aminecraft:visual/fog_color\0\x07#14559b\x08\0\x1a\
                    minecraft:visual/sky_color\0\x07#7fa1ff\x08\0 minecraft:visual/w\
                    ater_fog_color\0\x07#14559b\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminec\
                    raft:cave\0 minecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall\0\0\0\0\0\0\0\0\x0a\0\x07effects\x08\0\x0bwater_color\0\x07#14559\
                    b\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\0\0\0\x02\0\x1fm\
                    inecraft:lake_lava_underground\0\x1bminecraft:lake_lava_surface\x08\0\0\
                    \0\x02\0\x18minecraft:amethyst_geode\0\x16minecraft:large_icicle\x08\0\0\
                    \0\x02\0\x16minecraft:monster_room\0\x1bminecraft:monster_room_deep\0\
                    \0\0\0\0\0\0\0\0\0\x08\0\0\0\x19\0\x12minecraft:ore_tuff\0!minec\
                    raft:ice_cave_ore_coal_upper\0!minecraft:ice_cave_ore_coal_lower\0!\
                    minecraft:ice_cave_ore_iron_upper\0\"minecraft:ice_cave_ore_iron_m\
                    iddle\0!minecraft:ice_cave_ore_iron_small\0\x1bminecraft:ice_cave_\
                    ore_gold\0!minecraft:ice_cave_ore_gold_lower\0\x1fminecraft:ice_c\
                    ave_ore_redstone\0%minecraft:ice_cave_ore_redstone_lower\0\x1eminec\
                    raft:ice_cave_ore_diamond\0%minecraft:ice_cave_ore_diamond_medium\0$mi\
                    necraft:ice_cave_ore_diamond_large\0%minecraft:ice_cave_ore_diamond_buried\0\x1cminec\
                    raft:ice_cave_ore_lapis\0#minecraft:ice_cave_ore_lapis_buried\0\x1dminec\
                    raft:ice_cave_ore_copper\0\x1dminecraft:ice_cave_ore_gravel\0$mi\
                    necraft:ice_cave_ore_diorite_upper\0$minecraft:ice_cave_ore_diori\
                    te_lower\0%minecraft:ice_cave_ore_andesite_upper\0%minecraft:ice\
                    _cave_ore_andesite_lower\0\x13minecraft:disk_sand\0\x13minecraft:disk\
                    _clay\0\x15minecraft:disk_gravel\x08\0\0\0\x04\0\x15minecraft:snow_\
                    layers\0\x16minecraft:ice_crystals\0\x18minecraft:icicle_cluster\
                    \0\x16minecraft:ice_crevasse\x08\0\0\0\x02\0\x16minecraft:spring_w\
                    ater\0\x15minecraft:spring_lava\0\0\0\0\0\x08\0\0\0\x01\0\x1aminec\
                    raft:freeze_top_layer\x01\0\x11has_precipitation\x01\x06\0\x0btempera\
                    ture\0\0\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "ice_spikes",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x06\07minecraft:gameplay/creature_world_\
                    gen_spawn_probability?\xb1\xeb\x85\x1e\xb8Q\xec\x0a\0%minecraft:gameplay/natur\
                    al_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12sp\
                    awns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\
                    \x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08c\
                    reature\x0a\0\0\0\x02\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x03\x03\
                    \0\x0dmin_inclusive\0\0\0\x02\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x10minecraft:rabbit\x03\0\x06weight\0\0\0\x0a\0\x0a\0\x05coun\
                    t\x03\0\x0dmax_inclusive\0\0\0\x02\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x14minecraft:polar_b\
                    ear\x03\0\x06weight\0\0\0\x01\0\x09\0\x07monster\x0a\0\0\0\x0a\x03\0\x05coun\
                    t\0\0\0\x04\x08\0\x04type\0\x10minecraft:spider\x03\0\x06weight\0\0\0d\
                    \0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10minecraft:zombie\x03\0\x06weig\
                    ht\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x19minecraf\
                    t:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x12mi\
                    necraft:skeleton\x03\0\x06weight\0\0\0\x14\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11min\
                    ecraft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:stray\x03\0\x06weight\0\0\0P\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x13min\
                    ecraft:frostbite\x03\0\x06weight\0\0\0\x19\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#7fa1ff\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 m\
                    inecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xe0\0\0\0\0\0\0\x0a\0\x07effects\x08\0\x0bwater_color\0\
                    \x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\0\0\0\x02\0\x1fm\
                    inecraft:lake_lava_underground\0\x1bminecraft:lake_lava_surface\x08\0\0\
                    \0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x02\0\x16minecraf\
                    t:monster_room\0\x1bminecraft:monster_room_deep\x08\0\0\0\x02\0\x13min\
                    ecraft:ice_spike\0\x13minecraft:ice_patch\0\0\0\0\0\x08\0\0\0\x1d\0\x12m\
                    inecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1bminecraft:ore_granit\
                    e_upper\0\x1bminecraft:ore_granite_lower\0\x1bminecraft:ore_diori\
                    te_upper\0\x1bminecraft:ore_diorite_lower\0\x1cminecraft:ore_andesite_\
                    upper\0\x1cminecraft:ore_andesite_lower\0\x12minecraft:ore_tuff\0\x18min\
                    ecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18minecraf\
                    t:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18minecraft:ore_iron_s\
                    mall\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x09\0\x15m\
                    inecraft:glow_lichen\0\x15minecraft:trees_snowy\0\x18minecraft:fl\
                    ower_default\0\x1eminecraft:patch_grass_badlands\0\x1fminecraft:brown_m\
                    ushroom_normal\0\x1dminecraft:red_mushroom_normal\0\x17minecraft:patch_p\
                    umpkin\0\x1aminecraft:patch_sugar_cane\0'minecraft:patch_firefly_\
                    bush_near_water\x08\0\0\0\x01\0\x1aminecraft:freeze_top_layer\x01\0\x11has_preci\
                    pitation\x01\x06\0\x0btemperature\0\0\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "jagged_peaks",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x07default\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0&minecraft:music.overworld.jagged_peaks\0\0\x01\0)minec\
                    raft:gameplay/increased_fire_burnout\x01\x0a\0%minecraft:gameplay/natur\
                    al_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12sp\
                    awns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\
                    \x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08c\
                    reature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x03\x03\
                    \0\x0dmin_inclusive\0\0\0\x01\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x0eminecraft:goat\x03\0\x06weight\0\0\0\x05\0\x09\
                    \0\x07monster\x0a\0\0\0\x0a\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x13min\
                    ecraft:frostbite\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:stray\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#859dff\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 m\
                    inecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xec\xcc\xcc\xcc\xcc\xcc\xcd\x0a\0\x07effects\x08\0\x0bw\
                    ater_color\0\x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\
                    \0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminecraft:lake_lava_su\
                    rface\x08\0\0\0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x02\0\x16m\
                    inecraft:monster_room\0\x1bminecraft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x1e\0\x12minecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1b\
                    minecraft:ore_granite_upper\0\x1bminecraft:ore_granite_lower\0\x1b\
                    minecraft:ore_diorite_upper\0\x1bminecraft:ore_diorite_lower\0\x1c\
                    minecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_lower\0\x12\
                    minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18\
                    minecraft:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18min\
                    ecraft:ore_iron_small\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\x15minecraft:ore_em\
                    erald\x08\0\0\0\x01\0\x16minecraft:ore_infested\x08\0\0\0\x03\0\x16min\
                    ecraft:spring_water\0\x15minecraft:spring_lava\0\x1cminecraft:spring_l\
                    ava_frozen\x08\0\0\0\x01\0\x15minecraft:glow_lichen\x08\0\0\0\x01\0\x1ami\
                    necraft:freeze_top_layer\x01\0\x11has_precipitation\x01\x06\0\x0b\
                    temperature\xbf\xe6ffffff\0",
            },
            StaticRegistryEntry {
                name: "jungle",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x07default\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0 minecraft:music.overworld.jungle\0\0\x01\0)minecraft:gameplay/increased_fire_bur\
                    nout\x01\x0a\0%minecraft:gameplay/natural_mob_spawns\x0a\0\x08argumen\
                    t\x0a\0\x0bspawn_costs\0\x0a\0\x12spawns_by_category\x09\0\x07amb\
                    ient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\x08\0\x04type\0\x0dminec\
                    raft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08creature\x0a\0\0\0\
                    \x07\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fminecraft:sheep\
                    \x03\0\x06weight\0\0\0\x0c\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:pig\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:chicken\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:cow\x03\0\x06weight\0\0\0\x08\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:chicken\x03\0\x06weight\0\0\0\x0a\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x02\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x10minecraft:parrot\x03\0\
                    \x06weight\0\0\0(\0\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x02\x03\0\x0dm\
                    in_inclusive\0\0\0\x01\x08\0\x04type\0\x11minecraft:uniform\0\x08\0\x04\
                    type\0\x0fminecraft:panda\x03\0\x06weight\0\0\0\x01\0\x09\0\x07mo\
                    nster\x0a\0\0\0\x09\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x03\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x10minecraft:ocelot\x03\0\
                    \x06weight\0\0\0\x02\0\x09\0\x1aunderground_water_creature\x0a\0\0\0\
                    \x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\x0dmin_i\
                    nclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\x08\0\x04\
                    type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\x08\
                    \0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#77a8ff\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 m\
                    inecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xec\xcc\xcc\xcc\xcc\xcc\xcd\x0a\0\x07effects\x08\0\x0bw\
                    ater_color\0\x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\
                    \0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminecraft:lake_lava_su\
                    rface\x08\0\0\0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x02\0\x16m\
                    inecraft:monster_room\0\x1bminecraft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x1d\0\x12minecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1b\
                    minecraft:ore_granite_upper\0\x1bminecraft:ore_granite_lower\0\x1b\
                    minecraft:ore_diorite_upper\0\x1bminecraft:ore_diorite_lower\0\x1c\
                    minecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_lower\0\x12\
                    minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18\
                    minecraft:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18min\
                    ecraft:ore_iron_small\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x0c\0\
                    \x15minecraft:glow_lichen\0\x16minecraft:bamboo_light\0\x16minec\
                    raft:trees_jungle\0\x15minecraft:flower_warm\0\x1cminecraft:patch_g\
                    rass_jungle\0\x1fminecraft:brown_mushroom_normal\0\x1dminecraft:red_\
                    mushroom_normal\0\x17minecraft:patch_pumpkin\0\x1aminecraft:patch_s\
                    ugar_cane\0'minecraft:patch_firefly_bush_near_water\0\x0fminecraf\
                    t:vines\0\x15minecraft:patch_melon\x08\0\0\0\x01\0\x1aminecraft:fr\
                    eeze_top_layer\x01\0\x11has_precipitation\x01\x06\0\x0btemperatur\
                    e?\xeeffffff\0",
            },
            StaticRegistryEntry {
                name: "lukewarm_ocean",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x08creative\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0\x18minecraft:music.creative\0\x0a\0\x07default\x03\0\x09max_d\
                    elay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\x05sound\0\x14minec\
                    raft:music.game\0\x0a\0\x0aunderwater\x03\0\x09max_delay\0\0]\xc0\
                    \x03\0\x09min_delay\0\0.\xe0\x08\0\x05sound\0\x1bminecraft:music.under_water\0\
                    \0\x0a\0%minecraft:gameplay/natural_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_c\
                    osts\0\x0a\0\x12spawns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05coun\
                    t\0\0\0\x08\x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x07mo\
                    nster\x0a\0\0\0\x09\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:drowned\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\x09\0\x0dwat\
                    er_ambient\x0a\0\0\0\x03\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x03\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x0dminecraft:cod\x03\0\x06weight\0\0\0\x0f\0\x0a\0\
                    \x05count\x03\0\x0dmax_inclusive\0\0\0\x03\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x14minecraft:puffe\
                    rfish\x03\0\x06weight\0\0\0\x05\0\x03\0\x05count\0\0\0\x08\x08\0\
                    \x04type\0\x17minecraft:tropical_fish\x03\0\x06weight\0\0\0\x19\0\x09\0\
                    \x0ewater_creature\x0a\0\0\0\x03\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x02\x03\0\x0dm\
                    in_inclusive\0\0\0\x01\x08\0\x04type\0\x11minecraft:uniform\0\x08\0\x04\
                    type\0\x0fminecraft:squid\x03\0\x06weight\0\0\0\x0a\0\x0a\0\x05coun\
                    t\x03\0\x0dmax_inclusive\0\0\0\x02\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x11minecraft:dolph\
                    in\x03\0\x06weight\0\0\0\x02\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x12minecraft:nautilus\x03\0\x06weight\0\0\0\x05\0\0\0\x08\
                    \0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#7ba4ff\x08\0 minecraft:visual/water_fog_color\0\x07#041633\0\
                    \x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 minecraft:cave_\
                    extra_underground\0\x10minecraft:canyon\x06\0\x08downfall?\xe0\0\0\0\0\0\0\x0a\0\x07effe\
                    cts\x08\0\x0bwater_color\0\x07#45adf2\0\x09\0\x08features\x09\0\0\0\x0b\0\0\
                    \0\0\0\x08\0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminec\
                    raft:lake_lava_surface\x08\0\0\0\x01\0\x18minecraft:amethyst_geod\
                    e\x08\0\0\0\x02\0\x16minecraft:monster_room\0\x1bminecraft:monster\
                    _room_deep\0\0\0\0\0\0\0\0\0\0\x08\0\0\0\x1d\0\x12minecraft:ore_di\
                    rt\0\x14minecraft:ore_gravel\0\x1bminecraft:ore_granite_upper\0\x1b\
                    minecraft:ore_granite_lower\0\x1bminecraft:ore_diorite_upper\0\x1b\
                    minecraft:ore_diorite_lower\0\x1cminecraft:ore_andesite_upper\0\x1c\
                    minecraft:ore_andesite_lower\0\x12minecraft:ore_tuff\0\x18minecraf\
                    t:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18minecraft:ore_iron_u\
                    pper\0\x19minecraft:ore_iron_middle\0\x18minecraft:ore_iron_small\0\
                    \x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16minecraf\
                    t:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minecraft:ore_di\
                    amond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraft:ore_diamond_large\0\
                    \x1cminecraft:ore_diamond_buried\0\x13minecraft:ore_lapis\0\x1am\
                    inecraft:ore_lapis_buried\0\x14minecraft:ore_copper\0\x1aminecraf\
                    t:underwater_magma\0\x13minecraft:disk_sand\0\x13minecraft:disk_\
                    clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16min\
                    ecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x0b\0\x15\
                    minecraft:glow_lichen\0\x15minecraft:trees_water\0\x18minecraft:fl\
                    ower_default\0\x1eminecraft:patch_grass_badlands\0\x1fminecraft:brown_m\
                    ushroom_normal\0\x1dminecraft:red_mushroom_normal\0\x17minecraft:patch_p\
                    umpkin\0\x1aminecraft:patch_sugar_cane\0'minecraft:patch_firefly_\
                    bush_near_water\0\x17minecraft:seagrass_warm\0\x13minecraft:kelp\
                    _warm\x08\0\0\0\x01\0\x1aminecraft:freeze_top_layer\x01\0\x11has_preci\
                    pitation\x01\x06\0\x0btemperature?\xe0\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "lush_caves",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x07default\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0$minecraft:music.overworld.lush_caves\0\0\x0a\0%minec\
                    raft:gameplay/natural_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_c\
                    osts\0\x0a\0\x12spawns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05coun\
                    t\0\0\0\x08\x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08a\
                    xolotls\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x11minecraft:axolotl\x03\0\x06weight\0\0\0\x0a\0\x09\0\x07mo\
                    nster\x0a\0\0\0\x08\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\x09\0\x0dwat\
                    er_ambient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\x08\0\x04type\0\x17m\
                    inecraft:tropical_fish\x03\0\x06weight\0\0\0\x19\0\0\0\x08\0\x08\
                    modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\x07#7ba4ff\0\x09\0\x07carvers\x08\
                    \0\0\0\x03\0\x0eminecraft:cave\0 minecraft:cave_extra_underground\0\
                    \x10minecraft:canyon\x06\0\x08downfall?\xe0\0\0\0\0\0\0\x0a\0\x07effe\
                    cts\x08\0\x0bwater_color\0\x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\
                    \0\0\0\x08\0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminec\
                    raft:lake_lava_surface\x08\0\0\0\x01\0\x18minecraft:amethyst_geod\
                    e\x08\0\0\0\x02\0\x16minecraft:monster_room\0\x1bminecraft:monster\
                    _room_deep\0\0\0\0\0\0\0\0\0\0\x08\0\0\0\x1e\0\x12minecraft:ore_di\
                    rt\0\x14minecraft:ore_gravel\0\x1bminecraft:ore_granite_upper\0\x1b\
                    minecraft:ore_granite_lower\0\x1bminecraft:ore_diorite_upper\0\x1b\
                    minecraft:ore_diorite_lower\0\x1cminecraft:ore_andesite_upper\0\x1c\
                    minecraft:ore_andesite_lower\0\x12minecraft:ore_tuff\0\x18minecraf\
                    t:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18minecraft:ore_iron_u\
                    pper\0\x19minecraft:ore_iron_middle\0\x18minecraft:ore_iron_small\0\
                    \x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16minecraf\
                    t:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minecraft:ore_di\
                    amond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraft:ore_diamond_large\0\
                    \x1cminecraft:ore_diamond_buried\0\x13minecraft:ore_lapis\0\x1am\
                    inecraft:ore_lapis_buried\0\x14minecraft:ore_copper\0\x1aminecraf\
                    t:underwater_magma\0\x12minecraft:ore_clay\0\x13minecraft:disk_sa\
                    nd\0\x13minecraft:disk_clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\
                    \0\0\0\x02\0\x16minecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\
                    \0\x09\0\x15minecraft:glow_lichen\0\x1cminecraft:patch_tall_grass_2\0'm\
                    inecraft:lush_caves_ceiling_vegetation\0\x14minecraft:cave_vines\
                    \0\x19minecraft:lush_caves_clay\0\x1fminecraft:lush_caves_vegetat\
                    ion\0\x1cminecraft:rooted_azalea_tree\0\x17minecraft:spore_bloss\
                    om\0$minecraft:classic_vines_cave_feature\x08\0\0\0\x01\0\x1aminec\
                    raft:freeze_top_layer\x01\0\x11has_precipitation\x01\x06\0\x0btempera\
                    ture?\xe0\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "mangrove_swamp",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x07default\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0\x1fminecraft:music.overworld.swamp\0\0\x01\0)minecraf\
                    t:gameplay/increased_fire_burnout\x01\x0a\0%minecraft:gameplay/natur\
                    al_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12sp\
                    awns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\
                    \x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08c\
                    reature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x05\x03\0\x0dm\
                    in_inclusive\0\0\0\x02\x08\0\x04type\0\x11minecraft:uniform\0\x08\0\x04\
                    type\0\x0eminecraft:frog\x03\0\x06weight\0\0\0\x0a\0\x09\0\x07mo\
                    nster\x0a\0\0\0\x0a\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0F\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x0fminecraft:slime\x03\0\x06weight\0\0\0\x01\0\x03\0\x05coun\
                    t\0\0\0\x04\x08\0\x04type\0\x10minecraft:bogged\x03\0\x06weight\0\0\0\x1e\0\x09\0\x1aundergr\
                    ound_water_creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\x09\0\x0dwat\
                    er_ambient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\x08\0\x04type\0\x17m\
                    inecraft:tropical_fish\x03\0\x06weight\0\0\0\x19\0\0\0\x08\0\x08\
                    modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/fog_color\0\x07#c0\
                    d8ff\x08\0\x1aminecraft:visual/sky_color\0\x07#78a7ff\x08\0 minec\
                    raft:visual/water_fog_color\0\x07#4d7a60\x0a\0'minecraft:visual/w\
                    ater_fog_end_distance\x06\0\x08argument?\xeb333333\x08\0\x08modif\
                    ier\0\x08multiply\0\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraf\
                    t:cave\0 minecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xec\xcc\xcc\xcc\xcc\xcc\xcd\x0a\0\x07effects\x08\0\x11dr\
                    y_foliage_color\0\x07#7b5334\x08\0\x0dfoliage_color\0\x07#8db127\x08\0\x14grass_co\
                    lor_modifier\0\x05swamp\x08\0\x0bwater_color\0\x07#3a7a6a\0\x09\0\
                    \x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\0\0\0\x02\0\x1fminecraf\
                    t:lake_lava_underground\0\x1bminecraft:lake_lava_surface\x08\0\0\
                    \0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x04\0\x16minecraf\
                    t:fossil_upper\0\x16minecraft:fossil_lower\0\x16minecraft:monster\
                    _room\0\x1bminecraft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\0\
                    \0\0\x1c\0\x12minecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1b\
                    minecraft:ore_granite_upper\0\x1bminecraft:ore_granite_lower\0\x1b\
                    minecraft:ore_diorite_upper\0\x1bminecraft:ore_diorite_lower\0\x1c\
                    minecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_lower\0\x12\
                    minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18\
                    minecraft:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18min\
                    ecraft:ore_iron_small\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x14minecraft:disk_grass\0\x13min\
                    ecraft:disk_clay\0\0\0\0\0\x08\0\0\0\x02\0\x16minecraft:spring_w\
                    ater\0\x15minecraft:spring_lava\x08\0\0\0\x07\0\x15minecraft:glow\
                    _lichen\0\x18minecraft:trees_mangrove\0\x1cminecraft:patch_grass_norma\
                    l\0\x19minecraft:patch_dead_bush\0\x19minecraft:patch_waterlily\0\x18min\
                    ecraft:seagrass_swamp\0'minecraft:patch_firefly_bush_near_water\x08\
                    \0\0\0\x01\0\x1aminecraft:freeze_top_layer\x01\0\x11has_precipita\
                    tion\x01\x06\0\x0btemperature?\xe9\x99\x99\x99\x99\x99\x9a\0",
            },
            StaticRegistryEntry {
                name: "meadow",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x07default\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0 minecraft:music.overworld.meadow\0\0\x0a\0%minecraft:gameplay/natur\
                    al_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12sp\
                    awns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\
                    \x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08c\
                    reature\x0a\0\0\0\x03\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x02\x03\0\x0dm\
                    in_inclusive\0\0\0\x01\x08\0\x04type\0\x11minecraft:uniform\0\x08\0\x04\
                    type\0\x10minecraft:donkey\x03\0\x06weight\0\0\0\x01\0\x0a\0\x05coun\
                    t\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\x0dmin_inclusive\0\0\0\x02\x08\0\
                    \x04type\0\x11minecraft:uniform\0\x08\0\x04type\0\x10minecraft:rabbit\x03\
                    \0\x06weight\0\0\0\x02\0\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x04\x03\
                    \0\x0dmin_inclusive\0\0\0\x02\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x0fminecraft:sheep\x03\0\x06weight\0\0\0\x02\0\x09\0\
                    \x07monster\x0a\0\0\0\x08\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#7ba4ff\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 m\
                    inecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xe9\x99\x99\x99\x99\x99\x9a\x0a\0\x07effects\x08\0\x0bw\
                    ater_color\0\x07#0e4ecf\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\
                    \0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminecraft:lake_lava_su\
                    rface\x08\0\0\0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x02\0\x16m\
                    inecraft:monster_room\0\x1bminecraft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x1e\0\x12minecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1b\
                    minecraft:ore_granite_upper\0\x1bminecraft:ore_granite_lower\0\x1b\
                    minecraft:ore_diorite_upper\0\x1bminecraft:ore_diorite_lower\0\x1c\
                    minecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_lower\0\x12\
                    minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18\
                    minecraft:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18min\
                    ecraft:ore_iron_small\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\x15minecraft:ore_em\
                    erald\x08\0\0\0\x01\0\x16minecraft:ore_infested\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x06\0\x15minec\
                    raft:glow_lichen\0\x1cminecraft:patch_tall_grass_2\0\x1cminecraf\
                    t:patch_grass_meadow\0\x17minecraft:flower_meadow\0\x16minecraft:tr\
                    ees_meadow\0\x1cminecraft:wildflowers_meadow\x08\0\0\0\x01\0\x1ami\
                    necraft:freeze_top_layer\x01\0\x11has_precipitation\x01\x06\0\x0b\
                    temperature?\xe0\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "mushroom_fields",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x01\0,minecraft:gameplay/can_pillager_patrol\
                    _spawn\0\x01\0)minecraft:gameplay/increased_fire_burnout\x01\x0a\
                    \0%minecraft:gameplay/natural_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_c\
                    osts\0\x0a\0\x12spawns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05coun\
                    t\0\0\0\x08\x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08c\
                    reature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x08\
                    \x03\0\x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uni\
                    form\0\x08\0\x04type\0\x13minecraft:mooshroom\x03\0\x06weight\0\0\0\x08\
                    \0\x09\0\x1aunderground_water_creature\x0a\0\0\0\x01\x0a\0\x05coun\
                    t\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:uniform\0\x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weig\
                    ht\0\0\0\x0a\0\0\0\x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminec\
                    raft:visual/sky_color\0\x07#77a8ff\0\x09\0\x07carvers\x08\0\0\0\x03\0\
                    \x0eminecraft:cave\0 minecraft:cave_extra_underground\0\x10minec\
                    raft:canyon\x06\0\x08downfall?\xf0\0\0\0\0\0\0\x0a\0\x07effects\x08\
                    \0\x0bwater_color\0\x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\
                    \0\0\0\x08\0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminec\
                    raft:lake_lava_surface\x08\0\0\0\x01\0\x18minecraft:amethyst_geod\
                    e\x08\0\0\0\x02\0\x16minecraft:monster_room\0\x1bminecraft:monster\
                    _room_deep\0\0\0\0\0\0\0\0\0\0\x08\0\0\0\x1d\0\x12minecraft:ore_di\
                    rt\0\x14minecraft:ore_gravel\0\x1bminecraft:ore_granite_upper\0\x1b\
                    minecraft:ore_granite_lower\0\x1bminecraft:ore_diorite_upper\0\x1b\
                    minecraft:ore_diorite_lower\0\x1cminecraft:ore_andesite_upper\0\x1c\
                    minecraft:ore_andesite_lower\0\x12minecraft:ore_tuff\0\x18minecraf\
                    t:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18minecraft:ore_iron_u\
                    pper\0\x19minecraft:ore_iron_middle\0\x18minecraft:ore_iron_small\0\
                    \x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16minecraf\
                    t:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minecraft:ore_di\
                    amond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraft:ore_diamond_large\0\
                    \x1cminecraft:ore_diamond_buried\0\x13minecraft:ore_lapis\0\x1am\
                    inecraft:ore_lapis_buried\0\x14minecraft:ore_copper\0\x1aminecraf\
                    t:underwater_magma\0\x13minecraft:disk_sand\0\x13minecraft:disk_\
                    clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16min\
                    ecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x06\0\x15minec\
                    raft:glow_lichen\0$minecraft:mushroom_island_vegetation\0\x1eminec\
                    raft:brown_mushroom_taiga\0\x1cminecraft:red_mushroom_taiga\0\x1ami\
                    necraft:patch_sugar_cane\0'minecraft:patch_firefly_bush_near_water\x08\
                    \0\0\0\x01\0\x1aminecraft:freeze_top_layer\x01\0\x11has_precipita\
                    tion\x01\x06\0\x0btemperature?\xec\xcc\xcc\xcc\xcc\xcc\xcd\0",
            },
            StaticRegistryEntry {
                name: "nether_wastes",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0\x1eminecraft:audio/ambient_sounds\x0a\0\x09\
                    additions\x08\0\x05sound\0)minecraft:ambient.nether_wastes.addition\
                    s\x06\0\x0btick_chance?\x86\xbb\x98\xc7\xe2\x82A\0\x08\0\x04loop\0$mi\
                    necraft:ambient.nether_wastes.loop\x0a\0\x04mood\x03\0\x13block_se\
                    arch_extent\0\0\0\x08\x06\0\x06offset@\0\0\0\0\0\0\0\x08\0\x05sound\0\
                    $minecraft:ambient.nether_wastes.mood\x03\0\x0atick_delay\0\0\x17p\
                    \0\0\x0a\0 minecraft:audio/background_music\x0a\0\x07default\x03\
                    \0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\x05sound\0\
                    $minecraft:music.nether.nether_wastes\0\0\x0a\0%minecraft:gameplay/natur\
                    al_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12sp\
                    awns_by_category\x09\0\x08creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\
                    \x0dmax_inclusive\0\0\0\x02\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x11minecraft:strid\
                    er\x03\0\x06weight\0\0\0<\0\x09\0\x07monster\x0a\0\0\0\x05\x03\0\x05coun\
                    t\0\0\0\x04\x08\0\x04type\0\x0fminecraft:ghast\x03\0\x06weight\0\0\02\0\x03\0\x05coun\
                    t\0\0\0\x04\x08\0\x04type\0\x1aminecraft:zombified_piglin\x03\0\x06\
                    weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x14minec\
                    raft:magma_cube\x03\0\x06weight\0\0\0\x02\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x12mi\
                    necraft:enderman\x03\0\x06weight\0\0\0\x01\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:piglin\x03\0\x06weight\0\0\0\x0f\0\0\0\x08\0\x08modifier\0\x07\
                    overlay\0\x08\0\x1aminecraft:visual/fog_color\0\x07#330808\0\x08\0\x07\
                    carvers\0\x15minecraft:nether_cave\x06\0\x08downfall\0\0\0\0\0\0\0\0\x0a\0\x07effe\
                    cts\x08\0\x0bwater_color\0\x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0a\0\0\0\
                    \0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x0f\0\x15minecraft:spring_open\0\x14minecraft:patch_fire\0\
                    \x19minecraft:patch_soul_fire\0\x19minecraft:glowstone_extra\0\x13m\
                    inecraft:glowstone\0\x1fminecraft:brown_mushroom_nether\0\x1dminec\
                    raft:red_mushroom_nether\0\x13minecraft:ore_magma\0\x17minecraft:spring_c\
                    losed\0\x1bminecraft:ore_gravel_nether\0\x18minecraft:ore_blacks\
                    tone\0\x19minecraft:ore_gold_nether\0\x1bminecraft:ore_quartz_nether\0\"\
                    minecraft:ore_ancient_debris_large\0\x1aminecraft:ore_debris_small\0\
                    \0\0\0\0\x08\0\0\0\x03\0\x15minecraft:spring_lava\0\x1fminecraft:brown_m\
                    ushroom_normal\0\x1dminecraft:red_mushroom_normal\x01\0\x11has_preci\
                    pitation\0\x06\0\x0btemperature@\0\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "ocean",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x08creative\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0\x18minecraft:music.creative\0\x0a\0\x07default\x03\0\x09max_d\
                    elay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\x05sound\0\x14minec\
                    raft:music.game\0\x0a\0\x0aunderwater\x03\0\x09max_delay\0\0]\xc0\
                    \x03\0\x09min_delay\0\0.\xe0\x08\0\x05sound\0\x1bminecraft:music.under_water\0\
                    \0\x0a\0%minecraft:gameplay/natural_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_c\
                    osts\0\x0a\0\x12spawns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05coun\
                    t\0\0\0\x08\x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x07mo\
                    nster\x0a\0\0\0\x09\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:drowned\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\x09\0\x0dwat\
                    er_ambient\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x03\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x0dminecraft:cod\x03\0\x06weight\0\0\0\x0a\0\x09\0\x0ewat\
                    er_creature\x0a\0\0\0\x03\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x04\x03\
                    \0\x0dmin_inclusive\0\0\0\x01\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x0fminecraft:squid\x03\0\x06weight\0\0\0\x01\0\x0a\0\
                    \x05count\x03\0\x0dmax_inclusive\0\0\0\x02\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x11minecraft:dolph\
                    in\x03\0\x06weight\0\0\0\x01\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x12minecraft:nautilus\x03\0\x06weight\0\0\0\x05\0\0\0\x08\
                    \0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#7ba4ff\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 m\
                    inecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xe0\0\0\0\0\0\0\x0a\0\x07effects\x08\0\x0bwater_color\0\
                    \x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\0\0\0\x02\0\x1fm\
                    inecraft:lake_lava_underground\0\x1bminecraft:lake_lava_surface\x08\0\0\
                    \0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x02\0\x16minecraf\
                    t:monster_room\0\x1bminecraft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x1d\0\x12minecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1b\
                    minecraft:ore_granite_upper\0\x1bminecraft:ore_granite_lower\0\x1b\
                    minecraft:ore_diorite_upper\0\x1bminecraft:ore_diorite_lower\0\x1c\
                    minecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_lower\0\x12\
                    minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18\
                    minecraft:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18min\
                    ecraft:ore_iron_small\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x0b\0\x15\
                    minecraft:glow_lichen\0\x15minecraft:trees_water\0\x18minecraft:fl\
                    ower_default\0\x1eminecraft:patch_grass_badlands\0\x1fminecraft:brown_m\
                    ushroom_normal\0\x1dminecraft:red_mushroom_normal\0\x17minecraft:patch_p\
                    umpkin\0\x1aminecraft:patch_sugar_cane\0'minecraft:patch_firefly_\
                    bush_near_water\0\x19minecraft:seagrass_normal\0\x13minecraft:ke\
                    lp_cold\x08\0\0\0\x01\0\x1aminecraft:freeze_top_layer\x01\0\x11has_preci\
                    pitation\x01\x06\0\x0btemperature?\xe0\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "old_growth_birch_forest",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x07default\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0 minecraft:music.overworld.forest\0\0\x0a\0%minecraft:gameplay/natur\
                    al_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12sp\
                    awns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\
                    \x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08c\
                    reature\x0a\0\0\0\x04\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:sheep\x03\0\x06weight\0\0\0\x0c\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:pig\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:chicken\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:cow\x03\0\x06weight\0\0\0\x08\0\x09\0\x07monster\x0a\0\0\0\x08\
                    \x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10minecraft:spider\x03\0\x06weig\
                    ht\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10minecraf\
                    t:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#7aa5ff\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 m\
                    inecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xe3333333\x0a\0\x07effects\x08\0\x0bwater_color\0\x07#3f\
                    76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\0\0\0\x02\0\x1fm\
                    inecraft:lake_lava_underground\0\x1bminecraft:lake_lava_surface\x08\0\0\
                    \0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x02\0\x16minecraf\
                    t:monster_room\0\x1bminecraft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x1d\0\x12minecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1b\
                    minecraft:ore_granite_upper\0\x1bminecraft:ore_granite_lower\0\x1b\
                    minecraft:ore_diorite_upper\0\x1bminecraft:ore_diorite_lower\0\x1c\
                    minecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_lower\0\x12\
                    minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18\
                    minecraft:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18min\
                    ecraft:ore_iron_small\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x0c\0\
                    \x15minecraft:glow_lichen\0\x18minecraft:forest_flowers\0\"minec\
                    raft:wildflowers_birch_forest\0\x14minecraft:birch_tall\0\x14minec\
                    raft:patch_bush\0\x18minecraft:flower_default\0\x1cminecraft:patch_g\
                    rass_forest\0\x1fminecraft:brown_mushroom_normal\0\x1dminecraft:red_\
                    mushroom_normal\0\x17minecraft:patch_pumpkin\0\x1aminecraft:patch_s\
                    ugar_cane\0'minecraft:patch_firefly_bush_near_water\x08\0\0\0\x01\0\x1ami\
                    necraft:freeze_top_layer\x01\0\x11has_precipitation\x01\x06\0\x0b\
                    temperature?\xe3333333\0",
            },
            StaticRegistryEntry {
                name: "old_growth_pine_taiga",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x07default\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0*minecraft:music.overworld.old_growth_taiga\0\0\x0a\0%m\
                    inecraft:gameplay/natural_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_c\
                    osts\0\x0a\0\x12spawns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05coun\
                    t\0\0\0\x08\x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08c\
                    reature\x0a\0\0\0\x07\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:sheep\x03\0\x06weight\0\0\0\x0c\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:pig\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:chicken\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:cow\x03\0\x06weight\0\0\0\x08\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0eminec\
                    raft:wolf\x03\0\x06weight\0\0\0\x08\0\x0a\0\x05count\x03\0\x0dmax\
                    _inclusive\0\0\0\x03\x03\0\x0dmin_inclusive\0\0\0\x02\x08\0\x04type\0\x11minec\
                    raft:uniform\0\x08\0\x04type\0\x10minecraft:rabbit\x03\0\x06weig\
                    ht\0\0\0\x04\0\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x04\x03\
                    \0\x0dmin_inclusive\0\0\0\x02\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x0dminecraft:fox\x03\0\x06weight\0\0\0\x08\0\x09\
                    \0\x07monster\x0a\0\0\0\x08\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x19\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#7ca3ff\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 m\
                    inecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xe9\x99\x99\x99\x99\x99\x9a\x0a\0\x07effects\x08\0\x0bw\
                    ater_color\0\x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\
                    \0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminecraft:lake_lava_su\
                    rface\x08\0\0\0\x02\0\x18minecraft:amethyst_geode\0\x15minecraft:fo\
                    rest_rock\x08\0\0\0\x02\0\x16minecraft:monster_room\0\x1bminecraf\
                    t:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\0\0\0\x1d\0\x12minec\
                    raft:ore_dirt\0\x14minecraft:ore_gravel\0\x1bminecraft:ore_granit\
                    e_upper\0\x1bminecraft:ore_granite_lower\0\x1bminecraft:ore_diori\
                    te_upper\0\x1bminecraft:ore_diorite_lower\0\x1cminecraft:ore_andesite_\
                    upper\0\x1cminecraft:ore_andesite_lower\0\x12minecraft:ore_tuff\0\x18min\
                    ecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18minecraf\
                    t:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18minecraft:ore_iron_s\
                    mall\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x0e\0\x15\
                    minecraft:glow_lichen\0\x1aminecraft:patch_large_fern\0%minecraf\
                    t:trees_old_growth_pine_taiga\0\x18minecraft:flower_default\0\x1b\
                    minecraft:patch_grass_taiga\0\x19minecraft:patch_dead_bush\0#minec\
                    raft:brown_mushroom_old_growth\0!minecraft:red_mushroom_old_growth\
                    \0\x1fminecraft:brown_mushroom_normal\0\x1dminecraft:red_mushroom_norma\
                    l\0\x17minecraft:patch_pumpkin\0\x1aminecraft:patch_sugar_cane\0'minec\
                    raft:patch_firefly_bush_near_water\0\x1cminecraft:patch_berry_common\
                    \x08\0\0\0\x01\0\x1aminecraft:freeze_top_layer\x01\0\x11has_preci\
                    pitation\x01\x06\0\x0btemperature?\xd3333333\0",
            },
            StaticRegistryEntry {
                name: "old_growth_spruce_taiga",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x07default\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0*minecraft:music.overworld.old_growth_taiga\0\0\x0a\0%m\
                    inecraft:gameplay/natural_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_c\
                    osts\0\x0a\0\x12spawns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05coun\
                    t\0\0\0\x08\x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08c\
                    reature\x0a\0\0\0\x07\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:sheep\x03\0\x06weight\0\0\0\x0c\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:pig\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:chicken\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:cow\x03\0\x06weight\0\0\0\x08\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0eminec\
                    raft:wolf\x03\0\x06weight\0\0\0\x08\0\x0a\0\x05count\x03\0\x0dmax\
                    _inclusive\0\0\0\x03\x03\0\x0dmin_inclusive\0\0\0\x02\x08\0\x04type\0\x11minec\
                    raft:uniform\0\x08\0\x04type\0\x10minecraft:rabbit\x03\0\x06weig\
                    ht\0\0\0\x04\0\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x04\x03\
                    \0\x0dmin_inclusive\0\0\0\x02\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x0dminecraft:fox\x03\0\x06weight\0\0\0\x08\0\x09\
                    \0\x07monster\x0a\0\0\0\x08\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#7da3ff\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 m\
                    inecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xe9\x99\x99\x99\x99\x99\x9a\x0a\0\x07effects\x08\0\x0bw\
                    ater_color\0\x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\
                    \0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminecraft:lake_lava_su\
                    rface\x08\0\0\0\x02\0\x18minecraft:amethyst_geode\0\x15minecraft:fo\
                    rest_rock\x08\0\0\0\x02\0\x16minecraft:monster_room\0\x1bminecraf\
                    t:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\0\0\0\x1d\0\x12minec\
                    raft:ore_dirt\0\x14minecraft:ore_gravel\0\x1bminecraft:ore_granit\
                    e_upper\0\x1bminecraft:ore_granite_lower\0\x1bminecraft:ore_diori\
                    te_upper\0\x1bminecraft:ore_diorite_lower\0\x1cminecraft:ore_andesite_\
                    upper\0\x1cminecraft:ore_andesite_lower\0\x12minecraft:ore_tuff\0\x18min\
                    ecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18minecraf\
                    t:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18minecraft:ore_iron_s\
                    mall\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x0e\0\x15\
                    minecraft:glow_lichen\0\x1aminecraft:patch_large_fern\0'minecraf\
                    t:trees_old_growth_spruce_taiga\0\x18minecraft:flower_default\0\x1b\
                    minecraft:patch_grass_taiga\0\x19minecraft:patch_dead_bush\0#minec\
                    raft:brown_mushroom_old_growth\0!minecraft:red_mushroom_old_growth\
                    \0\x1fminecraft:brown_mushroom_normal\0\x1dminecraft:red_mushroom_norma\
                    l\0\x17minecraft:patch_pumpkin\0\x1aminecraft:patch_sugar_cane\0'minec\
                    raft:patch_firefly_bush_near_water\0\x1cminecraft:patch_berry_common\
                    \x08\0\0\0\x01\0\x1aminecraft:freeze_top_layer\x01\0\x11has_preci\
                    pitation\x01\x06\0\x0btemperature?\xd0\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "pale_garden",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\0\
                    \x06\0\x1cminecraft:audio/music_volume\0\0\0\0\0\0\0\0\x0a\0%min\
                    ecraft:gameplay/natural_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_c\
                    osts\0\x0a\0\x12spawns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05coun\
                    t\0\0\0\x08\x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x07mo\
                    nster\x0a\0\0\0\x08\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/fog_color\0\
                    \x07#817770\x08\0\x1aminecraft:visual/sky_color\0\x07#b9b9b9\x08\
                    \0 minecraft:visual/water_fog_color\0\x07#556980\0\x09\0\x07carvers\x08\0\0\0\x03\0\
                    \x0eminecraft:cave\0 minecraft:cave_extra_underground\0\x10minec\
                    raft:canyon\x06\0\x08downfall?\xe9\x99\x99\x99\x99\x99\x9a\x0a\0\x07effe\
                    cts\x08\0\x11dry_foliage_color\0\x07#a0a69c\x08\0\x0dfoliage_color\0\
                    \x07#878d76\x08\0\x0bgrass_color\0\x07#778272\x08\0\x0bwater_color\0\
                    \x07#76889d\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\0\0\0\x02\0\x1fm\
                    inecraft:lake_lava_underground\0\x1bminecraft:lake_lava_surface\x08\0\0\
                    \0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x02\0\x16minecraf\
                    t:monster_room\0\x1bminecraft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x1d\0\x12minecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1b\
                    minecraft:ore_granite_upper\0\x1bminecraft:ore_granite_lower\0\x1b\
                    minecraft:ore_diorite_upper\0\x1bminecraft:ore_diorite_lower\0\x1c\
                    minecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_lower\0\x12\
                    minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18\
                    minecraft:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18min\
                    ecraft:ore_iron_small\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x09\0\x15m\
                    inecraft:glow_lichen\0 minecraft:pale_garden_vegetation\0\x19min\
                    ecraft:pale_moss_patch\0\x1dminecraft:pale_garden_flowers\0\x1cminec\
                    raft:flower_pale_garden\0\x1cminecraft:patch_grass_forest\0\x17m\
                    inecraft:patch_pumpkin\0\x1aminecraft:patch_sugar_cane\0'minecraf\
                    t:patch_firefly_bush_near_water\x08\0\0\0\x01\0\x1aminecraft:fre\
                    eze_top_layer\x01\0\x11has_precipitation\x01\x06\0\x0btemperatur\
                    e?\xe6ffffff\0",
            },
            StaticRegistryEntry {
                name: "plains",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0%minecraft:gameplay/natural_mob_spawns\x0a\
                    \0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12spawns_by_categor\
                    y\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\x08\0\x04type\0\x0dminec\
                    raft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08creature\x0a\0\0\0\
                    \x06\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fminecraft:sheep\
                    \x03\0\x06weight\0\0\0\x0c\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:pig\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:chicken\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:cow\x03\0\x06weight\0\0\0\x08\0\x0a\0\x05count\x03\0\x0dmax\
                    _inclusive\0\0\0\x06\x03\0\x0dmin_inclusive\0\0\0\x02\x08\0\x04type\0\x11minec\
                    raft:uniform\0\x08\0\x04type\0\x0fminecraft:horse\x03\0\x06weight\
                    \0\0\0\x05\0\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x03\x03\
                    \0\x0dmin_inclusive\0\0\0\x01\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x10minecraft:donkey\x03\0\x06weight\0\0\0\x01\0\x09\0\
                    \x07monster\x0a\0\0\0\x09\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0Z\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x01\x08\0\x04type\0\x16minecraft:zombie_horse\x03\0\x06weig\
                    ht\0\0\0\x05\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x12minec\
                    raft:skeleton\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#78a7ff\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 m\
                    inecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xd9\x99\x99\x99\x99\x99\x9a\x0a\0\x07effects\x08\0\x0bw\
                    ater_color\0\x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\
                    \0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminecraft:lake_lava_su\
                    rface\x08\0\0\0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x02\0\x16m\
                    inecraft:monster_room\0\x1bminecraft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x1d\0\x12minecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1b\
                    minecraft:ore_granite_upper\0\x1bminecraft:ore_granite_lower\0\x1b\
                    minecraft:ore_diorite_upper\0\x1bminecraft:ore_diorite_lower\0\x1c\
                    minecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_lower\0\x12\
                    minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18\
                    minecraft:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18min\
                    ecraft:ore_iron_small\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x0b\0\x15\
                    minecraft:glow_lichen\0\x1cminecraft:patch_tall_grass_2\0\x14minec\
                    raft:patch_bush\0\x16minecraft:trees_plains\0\x17minecraft:flower_pla\
                    ins\0\x1bminecraft:patch_grass_plain\0\x1fminecraft:brown_mushroom_norma\
                    l\0\x1dminecraft:red_mushroom_normal\0\x17minecraft:patch_pumpki\
                    n\0\x1aminecraft:patch_sugar_cane\0'minecraft:patch_firefly_bush_\
                    near_water\x08\0\0\0\x01\0\x1aminecraft:freeze_top_layer\x01\0\x11has_preci\
                    pitation\x01\x06\0\x0btemperature?\xe9\x99\x99\x99\x99\x99\x9a\0",
            },
            StaticRegistryEntry {
                name: "river",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x08creative\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0\x18minecraft:music.creative\0\x0a\0\x07default\x03\0\x09max_d\
                    elay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\x05sound\0\x14minec\
                    raft:music.game\0\x0a\0\x0aunderwater\x03\0\x09max_delay\0\0]\xc0\
                    \x03\0\x09min_delay\0\0.\xe0\x08\0\x05sound\0\x1bminecraft:music.under_water\0\
                    \0\x0a\0%minecraft:gameplay/natural_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_c\
                    osts\0\x0a\0\x12spawns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05coun\
                    t\0\0\0\x08\x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x07mo\
                    nster\x0a\0\0\0\x09\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:drowned\x03\0\x06weight\0\0\0d\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\x09\0\x0dwat\
                    er_ambient\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x05\x03\0\x0dm\
                    in_inclusive\0\0\0\x01\x08\0\x04type\0\x11minecraft:uniform\0\x08\0\x04\
                    type\0\x10minecraft:salmon\x03\0\x06weight\0\0\0\x05\0\x09\0\x0ewat\
                    er_creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x04\x03\
                    \0\x0dmin_inclusive\0\0\0\x01\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x0fminecraft:squid\x03\0\x06weight\0\0\0\x02\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#7ba4ff\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 m\
                    inecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xe0\0\0\0\0\0\0\x0a\0\x07effects\x08\0\x0bwater_color\0\
                    \x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\0\0\0\x02\0\x1fm\
                    inecraft:lake_lava_underground\0\x1bminecraft:lake_lava_surface\x08\0\0\
                    \0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x02\0\x16minecraf\
                    t:monster_room\0\x1bminecraft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x1d\0\x12minecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1b\
                    minecraft:ore_granite_upper\0\x1bminecraft:ore_granite_lower\0\x1b\
                    minecraft:ore_diorite_upper\0\x1bminecraft:ore_diorite_lower\0\x1c\
                    minecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_lower\0\x12\
                    minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18\
                    minecraft:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18min\
                    ecraft:ore_iron_small\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x0b\0\x15\
                    minecraft:glow_lichen\0\x15minecraft:trees_water\0\x14minecraft:patch_b\
                    ush\0\x18minecraft:flower_default\0\x1eminecraft:patch_grass_badla\
                    nds\0\x1fminecraft:brown_mushroom_normal\0\x1dminecraft:red_mushr\
                    oom_normal\0\x17minecraft:patch_pumpkin\0\x1aminecraft:patch_sugar_c\
                    ane\0'minecraft:patch_firefly_bush_near_water\0\x18minecraft:seag\
                    rass_river\x08\0\0\0\x01\0\x1aminecraft:freeze_top_layer\x01\0\x11has_preci\
                    pitation\x01\x06\0\x0btemperature?\xe0\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "savanna",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0%minecraft:gameplay/natural_mob_spawns\x0a\
                    \0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12spawns_by_categor\
                    y\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\x08\0\x04type\0\x0dminec\
                    raft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08creature\x0a\0\0\0\
                    \x07\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fminecraft:sheep\
                    \x03\0\x06weight\0\0\0\x0c\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:pig\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:chicken\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:cow\x03\0\x06weight\0\0\0\x08\0\x0a\0\x05count\x03\0\x0dmax\
                    _inclusive\0\0\0\x06\x03\0\x0dmin_inclusive\0\0\0\x02\x08\0\x04type\0\x11minec\
                    raft:uniform\0\x08\0\x04type\0\x0fminecraft:horse\x03\0\x06weight\
                    \0\0\0\x01\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x10minecraf\
                    t:donkey\x03\0\x06weight\0\0\0\x01\0\x0a\0\x05count\x03\0\x0dmax\
                    _inclusive\0\0\0\x03\x03\0\x0dmin_inclusive\0\0\0\x02\x08\0\x04type\0\x11minec\
                    raft:uniform\0\x08\0\x04type\0\x13minecraft:armadillo\x03\0\x06weig\
                    ht\0\0\0\x0a\0\x09\0\x07monster\x0a\0\0\0\x09\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0Z\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x01\x08\0\x04type\0\x16minecraft:zombie_horse\x03\0\x06weig\
                    ht\0\0\0\x05\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x12minec\
                    raft:skeleton\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x01\0#minecraft:gameplay/snow_\
                    golem_melts\x01\x08\0\x1aminecraft:visual/sky_color\0\x07#6eb1ff\0\
                    \x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 minecraft:cave_\
                    extra_underground\0\x10minecraft:canyon\x06\0\x08downfall\0\0\0\0\0\0\0\0\x0a\0\x07effe\
                    cts\x08\0\x0bwater_color\0\x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\
                    \0\0\0\x08\0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminec\
                    raft:lake_lava_surface\x08\0\0\0\x01\0\x18minecraft:amethyst_geod\
                    e\x08\0\0\0\x02\0\x16minecraft:monster_room\0\x1bminecraft:monster\
                    _room_deep\0\0\0\0\0\0\0\0\0\0\x08\0\0\0\x1d\0\x12minecraft:ore_di\
                    rt\0\x14minecraft:ore_gravel\0\x1bminecraft:ore_granite_upper\0\x1b\
                    minecraft:ore_granite_lower\0\x1bminecraft:ore_diorite_upper\0\x1b\
                    minecraft:ore_diorite_lower\0\x1cminecraft:ore_andesite_upper\0\x1c\
                    minecraft:ore_andesite_lower\0\x12minecraft:ore_tuff\0\x18minecraf\
                    t:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18minecraft:ore_iron_u\
                    pper\0\x19minecraft:ore_iron_middle\0\x18minecraft:ore_iron_small\0\
                    \x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16minecraf\
                    t:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minecraft:ore_di\
                    amond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraft:ore_diamond_large\0\
                    \x1cminecraft:ore_diamond_buried\0\x13minecraft:ore_lapis\0\x1am\
                    inecraft:ore_lapis_buried\0\x14minecraft:ore_copper\0\x1aminecraf\
                    t:underwater_magma\0\x13minecraft:disk_sand\0\x13minecraft:disk_\
                    clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16min\
                    ecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x0a\0\x15minec\
                    raft:glow_lichen\0\x1aminecraft:patch_tall_grass\0\x17minecraft:tr\
                    ees_savanna\0\x15minecraft:flower_warm\0\x1dminecraft:patch_grass_savanna\0\x1fminec\
                    raft:brown_mushroom_normal\0\x1dminecraft:red_mushroom_normal\0\x17m\
                    inecraft:patch_pumpkin\0\x1aminecraft:patch_sugar_cane\0'minecraf\
                    t:patch_firefly_bush_near_water\x08\0\0\0\x01\0\x1aminecraft:fre\
                    eze_top_layer\x01\0\x11has_precipitation\0\x06\0\x0btemperature@\0\0\
                    \0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "savanna_plateau",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0%minecraft:gameplay/natural_mob_spawns\x0a\
                    \0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12spawns_by_categor\
                    y\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\x08\0\x04type\0\x0dminec\
                    raft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08creature\x0a\0\0\0\
                    \x09\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fminecraft:sheep\
                    \x03\0\x06weight\0\0\0\x0c\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:pig\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:chicken\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:cow\x03\0\x06weight\0\0\0\x08\0\x0a\0\x05count\x03\0\x0dmax\
                    _inclusive\0\0\0\x06\x03\0\x0dmin_inclusive\0\0\0\x02\x08\0\x04type\0\x11minec\
                    raft:uniform\0\x08\0\x04type\0\x0fminecraft:horse\x03\0\x06weight\
                    \0\0\0\x01\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x10minecraf\
                    t:donkey\x03\0\x06weight\0\0\0\x01\0\x0a\0\x05count\x03\0\x0dmax\
                    _inclusive\0\0\0\x03\x03\0\x0dmin_inclusive\0\0\0\x02\x08\0\x04type\0\x11minec\
                    raft:uniform\0\x08\0\x04type\0\x13minecraft:armadillo\x03\0\x06weig\
                    ht\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fminec\
                    raft:llama\x03\0\x06weight\0\0\0\x08\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x08\x03\0\x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:uniform\0\x08\0\x04type\0\x0eminecraft:wolf\x03\0\x06weight\
                    \0\0\0\x08\0\x09\0\x07monster\x0a\0\0\0\x09\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0Z\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x01\x08\0\x04type\0\x16minecraft:zombie_horse\x03\0\x06weig\
                    ht\0\0\0\x05\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x12minec\
                    raft:skeleton\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x01\0#minecraft:gameplay/snow_\
                    golem_melts\x01\x08\0\x1aminecraft:visual/sky_color\0\x07#6eb1ff\0\
                    \x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 minecraft:cave_\
                    extra_underground\0\x10minecraft:canyon\x06\0\x08downfall\0\0\0\0\0\0\0\0\x0a\0\x07effe\
                    cts\x08\0\x0bwater_color\0\x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\
                    \0\0\0\x08\0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminec\
                    raft:lake_lava_surface\x08\0\0\0\x01\0\x18minecraft:amethyst_geod\
                    e\x08\0\0\0\x02\0\x16minecraft:monster_room\0\x1bminecraft:monster\
                    _room_deep\0\0\0\0\0\0\0\0\0\0\x08\0\0\0\x1d\0\x12minecraft:ore_di\
                    rt\0\x14minecraft:ore_gravel\0\x1bminecraft:ore_granite_upper\0\x1b\
                    minecraft:ore_granite_lower\0\x1bminecraft:ore_diorite_upper\0\x1b\
                    minecraft:ore_diorite_lower\0\x1cminecraft:ore_andesite_upper\0\x1c\
                    minecraft:ore_andesite_lower\0\x12minecraft:ore_tuff\0\x18minecraf\
                    t:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18minecraft:ore_iron_u\
                    pper\0\x19minecraft:ore_iron_middle\0\x18minecraft:ore_iron_small\0\
                    \x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16minecraf\
                    t:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minecraft:ore_di\
                    amond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraft:ore_diamond_large\0\
                    \x1cminecraft:ore_diamond_buried\0\x13minecraft:ore_lapis\0\x1am\
                    inecraft:ore_lapis_buried\0\x14minecraft:ore_copper\0\x1aminecraf\
                    t:underwater_magma\0\x13minecraft:disk_sand\0\x13minecraft:disk_\
                    clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16min\
                    ecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x0a\0\x15minec\
                    raft:glow_lichen\0\x1aminecraft:patch_tall_grass\0\x17minecraft:tr\
                    ees_savanna\0\x15minecraft:flower_warm\0\x1dminecraft:patch_grass_savanna\0\x1fminec\
                    raft:brown_mushroom_normal\0\x1dminecraft:red_mushroom_normal\0\x17m\
                    inecraft:patch_pumpkin\0\x1aminecraft:patch_sugar_cane\0'minecraf\
                    t:patch_firefly_bush_near_water\x08\0\0\0\x01\0\x1aminecraft:fre\
                    eze_top_layer\x01\0\x11has_precipitation\0\x06\0\x0btemperature@\0\0\
                    \0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "small_end_islands",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0%minecraft:gameplay/natural_mob_spawns\x0a\
                    \0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12spawns_by_categor\
                    y\x09\0\x07monster\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x12mi\
                    necraft:enderman\x03\0\x06weight\0\0\0\x0a\0\0\0\x08\0\x08modifie\
                    r\0\x07overlay\0\x08\0\x1aminecraft:visual/fog_color\0\x07#181318\x08\0\x1ami\
                    necraft:visual/sky_color\0\x07#000000\0\x09\0\x07carvers\0\0\0\0\0\x06\0\x08d\
                    ownfall?\xe0\0\0\0\0\0\0\x0a\0\x07effects\x08\0\x0bwater_color\0\
                    \x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x01\x08\0\0\0\x01\0\x1eminec\
                    raft:end_island_decorated\x01\0\x11has_precipitation\0\x06\0\x0btempera\
                    ture?\xe0\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "snowy_beach",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0%minecraft:gameplay/natural_mob_spawns\x0a\
                    \0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12spawns_by_categor\
                    y\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\x08\0\x04type\0\x0dminec\
                    raft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x07monster\x0a\0\0\0\x08\
                    \x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10minecraft:spider\x03\0\x06weig\
                    ht\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10minecraf\
                    t:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#7fa1ff\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 m\
                    inecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xd3333333\x0a\0\x07effects\x08\0\x0bwater_color\0\x07#3d\
                    57d6\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\0\0\0\x02\0\x1fm\
                    inecraft:lake_lava_underground\0\x1bminecraft:lake_lava_surface\x08\0\0\
                    \0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x02\0\x16minecraf\
                    t:monster_room\0\x1bminecraft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x1d\0\x12minecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1b\
                    minecraft:ore_granite_upper\0\x1bminecraft:ore_granite_lower\0\x1b\
                    minecraft:ore_diorite_upper\0\x1bminecraft:ore_diorite_lower\0\x1c\
                    minecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_lower\0\x12\
                    minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18\
                    minecraft:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18min\
                    ecraft:ore_iron_small\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x08\0\
                    \x15minecraft:glow_lichen\0\x18minecraft:flower_default\0\x1eminec\
                    raft:patch_grass_badlands\0\x1fminecraft:brown_mushroom_normal\0\x1d\
                    minecraft:red_mushroom_normal\0\x17minecraft:patch_pumpkin\0\x1am\
                    inecraft:patch_sugar_cane\0'minecraft:patch_firefly_bush_near_water\x08\
                    \0\0\0\x01\0\x1aminecraft:freeze_top_layer\x01\0\x11has_precipita\
                    tion\x01\x06\0\x0btemperature?\xa9\x99\x99\x99\x99\x99\x9a\0",
            },
            StaticRegistryEntry {
                name: "snowy_plains",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x06\07minecraft:gameplay/creature_world_\
                    gen_spawn_probability?\xb1\xeb\x85\x1e\xb8Q\xec\x0a\0%minecraft:gameplay/natur\
                    al_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12sp\
                    awns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\
                    \x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08c\
                    reature\x0a\0\0\0\x02\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x03\x03\
                    \0\x0dmin_inclusive\0\0\0\x02\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x10minecraft:rabbit\x03\0\x06weight\0\0\0\x0a\0\x0a\0\x05coun\
                    t\x03\0\x0dmax_inclusive\0\0\0\x02\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x14minecraft:polar_b\
                    ear\x03\0\x06weight\0\0\0\x01\0\x09\0\x07monster\x0a\0\0\0\x0b\x03\0\x05coun\
                    t\0\0\0\x04\x08\0\x04type\0\x10minecraft:spider\x03\0\x06weight\0\0\0d\
                    \0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10minecraft:zombie\x03\0\x06weig\
                    ht\0\0\0Z\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x19minecraf\
                    t:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x16minecraft:zombie_horse\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0\x14\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:stray\x03\0\x06weight\0\0\0P\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x13min\
                    ecraft:frostbite\x03\0\x06weight\0\0\0\x0a\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#7fa1ff\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 m\
                    inecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xe0\0\0\0\0\0\0\x0a\0\x07effects\x08\0\x0bwater_color\0\
                    \x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\0\0\0\x02\0\x1fm\
                    inecraft:lake_lava_underground\0\x1bminecraft:lake_lava_surface\x08\0\0\
                    \0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x02\0\x16minecraf\
                    t:monster_room\0\x1bminecraft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x1d\0\x12minecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1b\
                    minecraft:ore_granite_upper\0\x1bminecraft:ore_granite_lower\0\x1b\
                    minecraft:ore_diorite_upper\0\x1bminecraft:ore_diorite_lower\0\x1c\
                    minecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_lower\0\x12\
                    minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18\
                    minecraft:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18min\
                    ecraft:ore_iron_small\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x09\0\x15m\
                    inecraft:glow_lichen\0\x15minecraft:trees_snowy\0\x18minecraft:fl\
                    ower_default\0\x1eminecraft:patch_grass_badlands\0\x1fminecraft:brown_m\
                    ushroom_normal\0\x1dminecraft:red_mushroom_normal\0\x17minecraft:patch_p\
                    umpkin\0\x1aminecraft:patch_sugar_cane\0'minecraft:patch_firefly_\
                    bush_near_water\x08\0\0\0\x01\0\x1aminecraft:freeze_top_layer\x01\0\x11has_preci\
                    pitation\x01\x06\0\x0btemperature\0\0\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "snowy_slopes",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x07default\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0&minecraft:music.overworld.snowy_slopes\0\0\x01\0)minec\
                    raft:gameplay/increased_fire_burnout\x01\x0a\0%minecraft:gameplay/natur\
                    al_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12sp\
                    awns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\
                    \x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08c\
                    reature\x0a\0\0\0\x02\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x03\x03\
                    \0\x0dmin_inclusive\0\0\0\x02\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x10minecraft:rabbit\x03\0\x06weight\0\0\0\x04\0\
                    \x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x03\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x0eminecraft:goat\x03\0\
                    \x06weight\0\0\0\x05\0\x09\0\x07monster\x0a\0\0\0\x0a\x03\0\x05coun\
                    t\0\0\0\x04\x08\0\x04type\0\x13minecraft:frostbite\x03\0\x06weig\
                    ht\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fminec\
                    raft:stray\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#829fff\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 m\
                    inecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xec\xcc\xcc\xcc\xcc\xcc\xcd\x0a\0\x07effects\x08\0\x0bw\
                    ater_color\0\x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\
                    \0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminecraft:lake_lava_su\
                    rface\x08\0\0\0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x02\0\x16m\
                    inecraft:monster_room\0\x1bminecraft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x1e\0\x12minecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1b\
                    minecraft:ore_granite_upper\0\x1bminecraft:ore_granite_lower\0\x1b\
                    minecraft:ore_diorite_upper\0\x1bminecraft:ore_diorite_lower\0\x1c\
                    minecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_lower\0\x12\
                    minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18\
                    minecraft:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18min\
                    ecraft:ore_iron_small\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\x15minecraft:ore_em\
                    erald\x08\0\0\0\x01\0\x16minecraft:ore_infested\x08\0\0\0\x03\0\x16min\
                    ecraft:spring_water\0\x15minecraft:spring_lava\0\x1cminecraft:spring_l\
                    ava_frozen\x08\0\0\0\x02\0\x15minecraft:glow_lichen\0\x17minecraf\
                    t:patch_pumpkin\x08\0\0\0\x01\0\x1aminecraft:freeze_top_layer\x01\0\x11has_preci\
                    pitation\x01\x06\0\x0btemperature\xbf\xd3333333\0",
            },
            StaticRegistryEntry {
                name: "snowy_taiga",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0%minecraft:gameplay/natural_mob_spawns\x0a\
                    \0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12spawns_by_categor\
                    y\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\x08\0\x04type\0\x0dminec\
                    raft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08creature\x0a\0\0\0\
                    \x07\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fminecraft:sheep\
                    \x03\0\x06weight\0\0\0\x0c\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:pig\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:chicken\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:cow\x03\0\x06weight\0\0\0\x08\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0eminec\
                    raft:wolf\x03\0\x06weight\0\0\0\x08\0\x0a\0\x05count\x03\0\x0dmax\
                    _inclusive\0\0\0\x03\x03\0\x0dmin_inclusive\0\0\0\x02\x08\0\x04type\0\x11minec\
                    raft:uniform\0\x08\0\x04type\0\x10minecraft:rabbit\x03\0\x06weig\
                    ht\0\0\0\x04\0\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x04\x03\
                    \0\x0dmin_inclusive\0\0\0\x02\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x0dminecraft:fox\x03\0\x06weight\0\0\0\x08\0\x09\
                    \0\x07monster\x0a\0\0\0\x08\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#839eff\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 m\
                    inecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xd9\x99\x99\x99\x99\x99\x9a\x0a\0\x07effects\x08\0\x0bw\
                    ater_color\0\x07#3d57d6\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\
                    \0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminecraft:lake_lava_su\
                    rface\x08\0\0\0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x02\0\x16m\
                    inecraft:monster_room\0\x1bminecraft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x1d\0\x12minecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1b\
                    minecraft:ore_granite_upper\0\x1bminecraft:ore_granite_lower\0\x1b\
                    minecraft:ore_diorite_upper\0\x1bminecraft:ore_diorite_lower\0\x1c\
                    minecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_lower\0\x12\
                    minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18\
                    minecraft:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18min\
                    ecraft:ore_iron_small\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x0b\0\x15\
                    minecraft:glow_lichen\0\x1aminecraft:patch_large_fern\0\x15minec\
                    raft:trees_taiga\0\x18minecraft:flower_default\0\x1dminecraft:patch_g\
                    rass_taiga_2\0\x1eminecraft:brown_mushroom_taiga\0\x1cminecraft:red_\
                    mushroom_taiga\0\x17minecraft:patch_pumpkin\0\x1aminecraft:patch_s\
                    ugar_cane\0'minecraft:patch_firefly_bush_near_water\0\x1aminecraf\
                    t:patch_berry_rare\x08\0\0\0\x01\0\x1aminecraft:freeze_top_layer\x01\0\x11has_preci\
                    pitation\x01\x06\0\x0btemperature\xbf\xe0\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "soul_sand_valley",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0\x1eminecraft:audio/ambient_sounds\x0a\0\x09\
                    additions\x08\0\x05sound\0,minecraft:ambient.soul_sand_valley.addition\
                    s\x06\0\x0btick_chance?\x86\xbb\x98\xc7\xe2\x82A\0\x08\0\x04loop\0'minec\
                    raft:ambient.soul_sand_valley.loop\x0a\0\x04mood\x03\0\x13block_se\
                    arch_extent\0\0\0\x08\x06\0\x06offset@\0\0\0\0\0\0\0\x08\0\x05sound\0\
                    'minecraft:ambient.soul_sand_valley.mood\x03\0\x0atick_delay\0\0\x17p\
                    \0\0\x0a\0 minecraft:audio/background_music\x0a\0\x07default\x03\
                    \0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\x05sound\0\
                    'minecraft:music.nether.soul_sand_valley\0\0\x0a\0%minecraft:gameplay/natur\
                    al_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_costs\x0a\0\x12mi\
                    necraft:enderman\x06\0\x06charge?\xe6ffffff\x06\0\x0denergy_budg\
                    et?\xc3333333\0\x0a\0\x0fminecraft:ghast\x06\0\x06charge?\xe6fff\
                    fff\x06\0\x0denergy_budget?\xc3333333\0\x0a\0\x12minecraft:skele\
                    ton\x06\0\x06charge?\xe6ffffff\x06\0\x0denergy_budget?\xc3333333\0\x0a\0\x11minec\
                    raft:strider\x06\0\x06charge?\xe6ffffff\x06\0\x0denergy_budget?\xc3333333\0\0\x0a\
                    \0\x12spawns_by_category\x09\0\x08creature\x0a\0\0\0\x01\x0a\0\x05coun\
                    t\x03\0\x0dmax_inclusive\0\0\0\x02\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x11minecraft:strid\
                    er\x03\0\x06weight\0\0\0<\0\x09\0\x07monster\x0a\0\0\0\x03\x03\0\x05coun\
                    t\0\0\0\x05\x08\0\x04type\0\x12minecraft:skeleton\x03\0\x06weight\
                    \0\0\0\x14\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fminecraf\
                    t:ghast\x03\0\x06weight\0\0\02\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x12mi\
                    necraft:enderman\x03\0\x06weight\0\0\0\x01\0\0\0\x08\0\x08modifie\
                    r\0\x07overlay\0\x0a\0\"minecraft:visual/ambient_particles\x09\0\x08a\
                    rgument\x0a\0\0\0\x01\x0a\0\x08particle\x08\0\x04type\0\x0dminec\
                    raft:ash\0\x06\0\x0bprobability?y\x99\x99\x99\x99\x99\x9a\0\x08\0\x08\
                    modifier\0\x06append\0\x08\0\x1aminecraft:visual/fog_color\0\x07#1b474\
                    5\0\x08\0\x07carvers\0\x15minecraft:nether_cave\x06\0\x08downfall\
                    \0\0\0\0\0\0\0\0\x0a\0\x07effects\x08\0\x0bwater_color\0\x07#3f76e4\0\x09\
                    \0\x08features\x09\0\0\0\x0a\0\0\0\0\0\0\0\0\0\0\x08\0\0\0\x01\0\x17mi\
                    necraft:basalt_pillar\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x0f\0\x15minecraft:spring_open\0\x14minecraft:patch_fire\0\
                    \x19minecraft:patch_soul_fire\0\x19minecraft:glowstone_extra\0\x13m\
                    inecraft:glowstone\0\x1dminecraft:patch_crimson_roots\0\x13minec\
                    raft:ore_magma\0\x17minecraft:spring_closed\0\x17minecraft:ore_sou\
                    l_sand\0\x1bminecraft:ore_gravel_nether\0\x18minecraft:ore_black\
                    stone\0\x19minecraft:ore_gold_nether\0\x1bminecraft:ore_quartz_nether\0\"\
                    minecraft:ore_ancient_debris_large\0\x1aminecraft:ore_debris_small\0\
                    \0\0\0\0\x08\0\0\0\x01\0\x15minecraft:spring_lava\x01\0\x11has_preci\
                    pitation\0\x06\0\x0btemperature@\0\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "sparse_jungle",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x07default\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0'minecraft:music.overworld.sparse_jungle\0\0\x0a\0%min\
                    ecraft:gameplay/natural_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_c\
                    osts\0\x0a\0\x12spawns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05coun\
                    t\0\0\0\x08\x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08c\
                    reature\x0a\0\0\0\x06\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:sheep\x03\0\x06weight\0\0\0\x0c\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:pig\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:chicken\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:cow\x03\0\x06weight\0\0\0\x08\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:chicken\x03\0\x06weight\0\0\0\x0a\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x02\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x0eminecraft:wolf\x03\0\
                    \x06weight\0\0\0\x08\0\x09\0\x07monster\x0a\0\0\0\x08\x03\0\x05coun\
                    t\0\0\0\x04\x08\0\x04type\0\x10minecraft:spider\x03\0\x06weight\0\0\0d\
                    \0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10minecraft:zombie\x03\0\x06weig\
                    ht\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x19minecraf\
                    t:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x12mi\
                    necraft:skeleton\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#77a8ff\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 m\
                    inecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xe9\x99\x99\x99\x99\x99\x9a\x0a\0\x07effects\x08\0\x0bw\
                    ater_color\0\x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\
                    \0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminecraft:lake_lava_su\
                    rface\x08\0\0\0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x02\0\x16m\
                    inecraft:monster_room\0\x1bminecraft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x1d\0\x12minecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1b\
                    minecraft:ore_granite_upper\0\x1bminecraft:ore_granite_lower\0\x1b\
                    minecraft:ore_diorite_upper\0\x1bminecraft:ore_diorite_lower\0\x1c\
                    minecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_lower\0\x12\
                    minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18\
                    minecraft:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18min\
                    ecraft:ore_iron_small\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x0b\0\x15\
                    minecraft:glow_lichen\0\x1dminecraft:trees_sparse_jungle\0\x15minec\
                    raft:flower_warm\0\x1cminecraft:patch_grass_jungle\0\x1fminecraf\
                    t:brown_mushroom_normal\0\x1dminecraft:red_mushroom_normal\0\x17m\
                    inecraft:patch_pumpkin\0\x1aminecraft:patch_sugar_cane\0'minecraf\
                    t:patch_firefly_bush_near_water\0\x0fminecraft:vines\0\x1cminecraf\
                    t:patch_melon_sparse\x08\0\0\0\x01\0\x1aminecraft:freeze_top_layer\x01\0\x11has_preci\
                    pitation\x01\x06\0\x0btemperature?\xeeffffff\0",
            },
            StaticRegistryEntry {
                name: "stony_peaks",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x07default\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0%minecraft:music.overworld.stony_peaks\0\0\x0a\0%minec\
                    raft:gameplay/natural_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_c\
                    osts\0\x0a\0\x12spawns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05coun\
                    t\0\0\0\x08\x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x07mo\
                    nster\x0a\0\0\0\x08\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#76a8ff\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 m\
                    inecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xd3333333\x0a\0\x07effects\x08\0\x0bwater_color\0\x07#3f\
                    76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\0\0\0\x02\0\x1fm\
                    inecraft:lake_lava_underground\0\x1bminecraft:lake_lava_surface\x08\0\0\
                    \0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x02\0\x16minecraf\
                    t:monster_room\0\x1bminecraft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x1e\0\x12minecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1b\
                    minecraft:ore_granite_upper\0\x1bminecraft:ore_granite_lower\0\x1b\
                    minecraft:ore_diorite_upper\0\x1bminecraft:ore_diorite_lower\0\x1c\
                    minecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_lower\0\x12\
                    minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18\
                    minecraft:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18min\
                    ecraft:ore_iron_small\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\x15minecraft:ore_em\
                    erald\x08\0\0\0\x01\0\x16minecraft:ore_infested\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x01\0\x15minec\
                    raft:glow_lichen\x08\0\0\0\x01\0\x1aminecraft:freeze_top_layer\x01\0\x11has_preci\
                    pitation\x01\x06\0\x0btemperature?\xf0\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "stony_shore",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0%minecraft:gameplay/natural_mob_spawns\x0a\
                    \0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12spawns_by_categor\
                    y\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\x08\0\x04type\0\x0dminec\
                    raft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x07monster\x0a\0\0\0\x08\
                    \x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10minecraft:spider\x03\0\x06weig\
                    ht\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10minecraf\
                    t:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#7da2ff\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 m\
                    inecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xd3333333\x0a\0\x07effects\x08\0\x0bwater_color\0\x07#3f\
                    76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\0\0\0\x02\0\x1fm\
                    inecraft:lake_lava_underground\0\x1bminecraft:lake_lava_surface\x08\0\0\
                    \0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x02\0\x16minecraf\
                    t:monster_room\0\x1bminecraft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x1d\0\x12minecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1b\
                    minecraft:ore_granite_upper\0\x1bminecraft:ore_granite_lower\0\x1b\
                    minecraft:ore_diorite_upper\0\x1bminecraft:ore_diorite_lower\0\x1c\
                    minecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_lower\0\x12\
                    minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18\
                    minecraft:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18min\
                    ecraft:ore_iron_small\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x08\0\
                    \x15minecraft:glow_lichen\0\x18minecraft:flower_default\0\x1eminec\
                    raft:patch_grass_badlands\0\x1fminecraft:brown_mushroom_normal\0\x1d\
                    minecraft:red_mushroom_normal\0\x17minecraft:patch_pumpkin\0\x1am\
                    inecraft:patch_sugar_cane\0'minecraft:patch_firefly_bush_near_water\x08\
                    \0\0\0\x01\0\x1aminecraft:freeze_top_layer\x01\0\x11has_precipita\
                    tion\x01\x06\0\x0btemperature?\xc9\x99\x99\x99\x99\x99\x9a\0",
            },
            StaticRegistryEntry {
                name: "sulfur_caves",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x07default\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0&minecraft:music.overworld.sulfur_caves\0\0\x0a\0%min\
                    ecraft:gameplay/natural_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_c\
                    osts\0\x0a\0\x12spawns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05coun\
                    t\0\0\0\x08\x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x07mo\
                    nster\x0a\0\0\0\x09\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x04\x03\
                    \0\x0dmin_inclusive\0\0\0\x02\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x15minecraft:sulfur_cube\x03\0\x06weight\0\0\0d\
                    \0\x03\0\x05count\0\0\0\x02\x08\0\x04type\0\x11minecraft:creeper\
                    \x03\0\x06weight\0\0\02\0\x03\0\x05count\0\0\0\x02\x08\0\x04type\0\x12mi\
                    necraft:skeleton\x03\0\x06weight\0\0\02\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x0fminecraft:slime\x03\0\x06weight\0\0\0\x19\0\x03\0\x05coun\
                    t\0\0\0\x01\x08\0\x04type\0\x15minecraft:cave_spider\x03\0\x06weig\
                    ht\0\0\0\x14\0\x03\0\x05count\0\0\0\x02\x08\0\x04type\0\x10minec\
                    raft:zombie\x03\0\x06weight\0\0\02\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x12minecraft:enderman\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05coun\
                    t\0\0\0\x01\x08\0\x04type\0\x0fminecraft:witch\x03\0\x06weight\0\0\0\x01\0\x03\0\x05coun\
                    t\0\0\0\x01\x08\0\x04type\0\x19minecraft:zombie_villager\x03\0\x06weig\
                    ht\0\0\0\x05\0\0\0\x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminec\
                    raft:visual/fog_color\0\x07#8cb831\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#78a7ff\x08\0 minecraft:visual/water_fog_color\0\x07#17543c\0\x09\0\x07carvers\x08\0\0\0\
                    \x03\0\x0eminecraft:cave\0 minecraft:cave_extra_underground\0\x10mi\
                    necraft:canyon\x06\0\x08downfall?\xd9\x99\x99\x99\x99\x99\x9a\x0a\
                    \0\x07effects\x08\0\x0bgrass_color\0\x07#aba64f\x08\0\x0bwater_color\0\
                    \x07#34bf89\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\0\0\0\x04\0\
                    \x1fminecraft:lake_lava_underground\0\x1bminecraft:lake_lava_surface\0\x1eminec\
                    raft:rooted_sulfur_spring\0\x15minecraft:sulfur_pool\x08\0\0\0\x01\0\x18min\
                    ecraft:amethyst_geode\x08\0\0\0\x02\0\x16minecraft:monster_room\0\x1bminec\
                    raft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\0\0\0\x1d\0\x12mi\
                    necraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1bminecraft:ore_granit\
                    e_upper\0\x1bminecraft:ore_granite_lower\0\x1bminecraft:ore_diori\
                    te_upper\0\x1bminecraft:ore_diorite_lower\0\x1cminecraft:ore_andesite_\
                    upper\0\x1cminecraft:ore_andesite_lower\0\x12minecraft:ore_tuff\0\x18min\
                    ecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18minecraf\
                    t:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18minecraft:ore_iron_s\
                    mall\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\x08\0\0\0\x02\0\x1eminec\
                    raft:sulfur_spike_cluster\0\x16minecraft:sulfur_spike\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x02\0\x15minec\
                    raft:glow_lichen\0\x1cminecraft:patch_tall_grass_2\x08\0\0\0\x01\0\x1ami\
                    necraft:freeze_top_layer\x01\0\x11has_precipitation\x01\x06\0\x0b\
                    temperature?\xe9\x99\x99\x99\x99\x99\x9a\0",
            },
            StaticRegistryEntry {
                name: "sunflower_plains",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0%minecraft:gameplay/natural_mob_spawns\x0a\
                    \0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12spawns_by_categor\
                    y\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\x08\0\x04type\0\x0dminec\
                    raft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08creature\x0a\0\0\0\
                    \x06\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fminecraft:sheep\
                    \x03\0\x06weight\0\0\0\x0c\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:pig\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:chicken\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:cow\x03\0\x06weight\0\0\0\x08\0\x0a\0\x05count\x03\0\x0dmax\
                    _inclusive\0\0\0\x06\x03\0\x0dmin_inclusive\0\0\0\x02\x08\0\x04type\0\x11minec\
                    raft:uniform\0\x08\0\x04type\0\x0fminecraft:horse\x03\0\x06weight\
                    \0\0\0\x05\0\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x03\x03\
                    \0\x0dmin_inclusive\0\0\0\x01\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x10minecraft:donkey\x03\0\x06weight\0\0\0\x01\0\x09\0\
                    \x07monster\x0a\0\0\0\x09\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0Z\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x01\x08\0\x04type\0\x16minecraft:zombie_horse\x03\0\x06weig\
                    ht\0\0\0\x05\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x12minec\
                    raft:skeleton\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#78a7ff\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 m\
                    inecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xd9\x99\x99\x99\x99\x99\x9a\x0a\0\x07effects\x08\0\x0bw\
                    ater_color\0\x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\
                    \0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminecraft:lake_lava_su\
                    rface\x08\0\0\0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x02\0\x16m\
                    inecraft:monster_room\0\x1bminecraft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x1d\0\x12minecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1b\
                    minecraft:ore_granite_upper\0\x1bminecraft:ore_granite_lower\0\x1b\
                    minecraft:ore_diorite_upper\0\x1bminecraft:ore_diorite_lower\0\x1c\
                    minecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_lower\0\x12\
                    minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18\
                    minecraft:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18min\
                    ecraft:ore_iron_small\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x0b\0\x15\
                    minecraft:glow_lichen\0\x1cminecraft:patch_tall_grass_2\0\x19min\
                    ecraft:patch_sunflower\0\x16minecraft:trees_plains\0\x17minecraf\
                    t:flower_plains\0\x1bminecraft:patch_grass_plain\0\x1fminecraft:brown_m\
                    ushroom_normal\0\x1dminecraft:red_mushroom_normal\0\x17minecraft:patch_p\
                    umpkin\0\x1aminecraft:patch_sugar_cane\0'minecraft:patch_firefly_\
                    bush_near_water\x08\0\0\0\x01\0\x1aminecraft:freeze_top_layer\x01\0\x11has_preci\
                    pitation\x01\x06\0\x0btemperature?\xe9\x99\x99\x99\x99\x99\x9a\0",
            },
            StaticRegistryEntry {
                name: "swamp",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x07default\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0\x1fminecraft:music.overworld.swamp\0\0\x01\0)minecraf\
                    t:gameplay/increased_fire_burnout\x01\x0a\0%minecraft:gameplay/natur\
                    al_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12sp\
                    awns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\
                    \x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08c\
                    reature\x0a\0\0\0\x05\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:sheep\x03\0\x06weight\0\0\0\x0c\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:pig\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:chicken\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:cow\x03\0\x06weight\0\0\0\x08\0\x0a\0\x05count\x03\0\x0dmax\
                    _inclusive\0\0\0\x05\x03\0\x0dmin_inclusive\0\0\0\x02\x08\0\x04type\0\x11minec\
                    raft:uniform\0\x08\0\x04type\0\x0eminecraft:frog\x03\0\x06weight\
                    \0\0\0\x0a\0\x09\0\x07monster\x0a\0\0\0\x0a\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0F\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x0fminecraft:slime\x03\0\x06weight\0\0\0\x01\0\x03\0\x05coun\
                    t\0\0\0\x04\x08\0\x04type\0\x10minecraft:bogged\x03\0\x06weight\0\0\0\x1e\0\x09\0\x1aundergr\
                    ound_water_creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#78a7ff\x08\0 minecraft:visual/water_fog_color\0\x07#232317\x0a\0'minec\
                    raft:visual/water_fog_end_distance\x06\0\x08argument?\xeb333333\x08\0\x08modif\
                    ier\0\x08multiply\0\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraf\
                    t:cave\0 minecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xec\xcc\xcc\xcc\xcc\xcc\xcd\x0a\0\x07effects\x08\0\x11dr\
                    y_foliage_color\0\x07#7b5334\x08\0\x0dfoliage_color\0\x07#6a7039\
                    \x08\0\x14grass_color_modifier\0\x05swamp\x08\0\x0bwater_color\0\
                    \x07#617b64\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\0\0\0\x02\0\x1fm\
                    inecraft:lake_lava_underground\0\x1bminecraft:lake_lava_surface\x08\0\0\
                    \0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x04\0\x16minecraf\
                    t:fossil_upper\0\x16minecraft:fossil_lower\0\x16minecraft:monster\
                    _room\0\x1bminecraft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\0\
                    \0\0\x1b\0\x12minecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1b\
                    minecraft:ore_granite_upper\0\x1bminecraft:ore_granite_lower\0\x1b\
                    minecraft:ore_diorite_upper\0\x1bminecraft:ore_diorite_lower\0\x1c\
                    minecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_lower\0\x12\
                    minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18\
                    minecraft:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18min\
                    ecraft:ore_iron_small\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_clay\0\0\0\0\0\x08\
                    \0\0\0\x02\0\x16minecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\
                    \0\x0f\0\x15minecraft:glow_lichen\0\x15minecraft:trees_swamp\0\x16min\
                    ecraft:flower_swamp\0\x1cminecraft:patch_grass_normal\0\x19minec\
                    raft:patch_dead_bush\0\x19minecraft:patch_waterlily\0\x1eminecraf\
                    t:brown_mushroom_swamp\0\x1cminecraft:red_mushroom_swamp\0\x1fminec\
                    raft:brown_mushroom_normal\0\x1dminecraft:red_mushroom_normal\0 \
                    minecraft:patch_sugar_cane_swamp\0\x17minecraft:patch_pumpkin\0\"mi\
                    necraft:patch_firefly_bush_swamp\0-minecraft:patch_firefly_bush_\
                    near_water_swamp\0\x18minecraft:seagrass_swamp\x08\0\0\0\x01\0\x1ami\
                    necraft:freeze_top_layer\x01\0\x11has_precipitation\x01\x06\0\x0b\
                    temperature?\xe9\x99\x99\x99\x99\x99\x9a\0",
            },
            StaticRegistryEntry {
                name: "taiga",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0%minecraft:gameplay/natural_mob_spawns\x0a\
                    \0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12spawns_by_categor\
                    y\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\x08\0\x04type\0\x0dminec\
                    raft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08creature\x0a\0\0\0\
                    \x07\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fminecraft:sheep\
                    \x03\0\x06weight\0\0\0\x0c\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:pig\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:chicken\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:cow\x03\0\x06weight\0\0\0\x08\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0eminec\
                    raft:wolf\x03\0\x06weight\0\0\0\x08\0\x0a\0\x05count\x03\0\x0dmax\
                    _inclusive\0\0\0\x03\x03\0\x0dmin_inclusive\0\0\0\x02\x08\0\x04type\0\x11minec\
                    raft:uniform\0\x08\0\x04type\0\x10minecraft:rabbit\x03\0\x06weig\
                    ht\0\0\0\x04\0\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x04\x03\
                    \0\x0dmin_inclusive\0\0\0\x02\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x0dminecraft:fox\x03\0\x06weight\0\0\0\x08\0\x09\
                    \0\x07monster\x0a\0\0\0\x08\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#7da3ff\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 m\
                    inecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xe9\x99\x99\x99\x99\x99\x9a\x0a\0\x07effects\x08\0\x0bw\
                    ater_color\0\x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\
                    \0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminecraft:lake_lava_su\
                    rface\x08\0\0\0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x02\0\x16m\
                    inecraft:monster_room\0\x1bminecraft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x1d\0\x12minecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1b\
                    minecraft:ore_granite_upper\0\x1bminecraft:ore_granite_lower\0\x1b\
                    minecraft:ore_diorite_upper\0\x1bminecraft:ore_diorite_lower\0\x1c\
                    minecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_lower\0\x12\
                    minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18\
                    minecraft:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18min\
                    ecraft:ore_iron_small\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x0b\0\x15\
                    minecraft:glow_lichen\0\x1aminecraft:patch_large_fern\0\x15minec\
                    raft:trees_taiga\0\x18minecraft:flower_default\0\x1dminecraft:patch_g\
                    rass_taiga_2\0\x1eminecraft:brown_mushroom_taiga\0\x1cminecraft:red_\
                    mushroom_taiga\0\x17minecraft:patch_pumpkin\0\x1aminecraft:patch_s\
                    ugar_cane\0'minecraft:patch_firefly_bush_near_water\0\x1cminecraf\
                    t:patch_berry_common\x08\0\0\0\x01\0\x1aminecraft:freeze_top_layer\x01\0\x11has_preci\
                    pitation\x01\x06\0\x0btemperature?\xd0\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "the_end",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0%minecraft:gameplay/natural_mob_spawns\x0a\
                    \0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12spawns_by_categor\
                    y\x09\0\x07monster\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x12mi\
                    necraft:enderman\x03\0\x06weight\0\0\0\x0a\0\0\0\x08\0\x08modifie\
                    r\0\x07overlay\0\x08\0\x1aminecraft:visual/fog_color\0\x07#181318\x08\0\x1ami\
                    necraft:visual/sky_color\0\x07#000000\0\x09\0\x07carvers\0\0\0\0\0\x06\0\x08d\
                    ownfall?\xe0\0\0\0\0\0\0\x0a\0\x07effects\x08\0\x0bwater_color\0\
                    \x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x01\0\x13minecraft:end_spike\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x01\0\x16minecraft:end_platform\x01\0\x11has_precipitation\
                    \0\x06\0\x0btemperature?\xe0\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "the_void",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0%minecraft:gameplay/natural_mob_spawns\x0a\
                    \0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12spawns_by_categor\
                    y\x09\0\x07ambient\0\0\0\0\0\x09\0\x08axolotls\0\0\0\0\0\x09\0\x08c\
                    reature\0\0\0\0\0\x09\0\x04misc\0\0\0\0\0\x09\0\x07monster\0\0\0\0\0\x09\
                    \0\x1aunderground_water_creature\0\0\0\0\0\x09\0\x0dwater_ambient\
                    \0\0\0\0\0\x09\0\x0ewater_creature\0\0\0\0\0\0\0\x08\0\x08modifie\
                    r\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\x07#7ba4ff\0\x09\0\x07carvers\0\0\0\
                    \0\0\x06\0\x08downfall?\xe0\0\0\0\0\0\0\x0a\0\x07effects\x08\0\x0bw\
                    ater_color\0\x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\
                    \0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x01\0\x1dminecraft:void_start_platform\x01\0\x11has_preci\
                    pitation\0\x06\0\x0btemperature?\xe0\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "warm_ocean",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x08creative\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0\x18minecraft:music.creative\0\x0a\0\x07default\x03\0\x09max_d\
                    elay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\x05sound\0\x14minec\
                    raft:music.game\0\x0a\0\x0aunderwater\x03\0\x09max_delay\0\0]\xc0\
                    \x03\0\x09min_delay\0\0.\xe0\x08\0\x05sound\0\x1bminecraft:music.under_water\0\
                    \0\x0a\0%minecraft:gameplay/natural_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_c\
                    osts\0\x0a\0\x12spawns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05coun\
                    t\0\0\0\x08\x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x07mo\
                    nster\x0a\0\0\0\x09\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x11minec\
                    raft:drowned\x03\0\x06weight\0\0\0\x05\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\x09\0\x0dwat\
                    er_ambient\x0a\0\0\0\x02\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x03\x03\
                    \0\x0dmin_inclusive\0\0\0\x01\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:pufferfish\x03\0\x06weight\0\0\0\x0f\0\x03\0\x05coun\
                    t\0\0\0\x08\x08\0\x04type\0\x17minecraft:tropical_fish\x03\0\x06weig\
                    ht\0\0\0\x19\0\x09\0\x0ewater_creature\x0a\0\0\0\x03\x03\0\x05coun\
                    t\0\0\0\x01\x08\0\x04type\0\x12minecraft:nautilus\x03\0\x06weight\
                    \0\0\0\x05\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fminecraf\
                    t:squid\x03\0\x06weight\0\0\0\x0a\0\x0a\0\x05count\x03\0\x0dmax_i\
                    nclusive\0\0\0\x02\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04type\0\x11minec\
                    raft:uniform\0\x08\0\x04type\0\x11minecraft:dolphin\x03\0\x06weig\
                    ht\0\0\0\x02\0\0\0\x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminec\
                    raft:visual/sky_color\0\x07#7ba4ff\x08\0 minecraft:visual/water_\
                    fog_color\0\x07#041f33\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminec\
                    raft:cave\0 minecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xe0\0\0\0\0\0\0\x0a\0\x07effects\x08\0\x0bwater_color\0\
                    \x07#43d5ee\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\0\0\0\x02\0\x1fm\
                    inecraft:lake_lava_underground\0\x1bminecraft:lake_lava_surface\x08\0\0\
                    \0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x02\0\x16minecraf\
                    t:monster_room\0\x1bminecraft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x1d\0\x12minecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1b\
                    minecraft:ore_granite_upper\0\x1bminecraft:ore_granite_lower\0\x1b\
                    minecraft:ore_diorite_upper\0\x1bminecraft:ore_diorite_lower\0\x1c\
                    minecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_lower\0\x12\
                    minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18\
                    minecraft:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18min\
                    ecraft:ore_iron_small\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x0c\0\
                    \x15minecraft:glow_lichen\0\x15minecraft:trees_water\0\x18minecraf\
                    t:flower_default\0\x1eminecraft:patch_grass_badlands\0\x1fminecraf\
                    t:brown_mushroom_normal\0\x1dminecraft:red_mushroom_normal\0\x17m\
                    inecraft:patch_pumpkin\0\x1aminecraft:patch_sugar_cane\0'minecraf\
                    t:patch_firefly_bush_near_water\0\x1fminecraft:warm_ocean_vegetat\
                    ion\0\x17minecraft:seagrass_warm\0\x14minecraft:sea_pickle\x08\0\0\
                    \0\x01\0\x1aminecraft:freeze_top_layer\x01\0\x11has_precipitation\
                    \x01\x06\0\x0btemperature?\xe0\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "warped_forest",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0\x1eminecraft:audio/ambient_sounds\x0a\0\x09\
                    additions\x08\0\x05sound\0)minecraft:ambient.warped_forest.addition\
                    s\x06\0\x0btick_chance?\x86\xbb\x98\xc7\xe2\x82A\0\x08\0\x04loop\0$mi\
                    necraft:ambient.warped_forest.loop\x0a\0\x04mood\x03\0\x13block_se\
                    arch_extent\0\0\0\x08\x06\0\x06offset@\0\0\0\0\0\0\0\x08\0\x05sound\0\
                    $minecraft:ambient.warped_forest.mood\x03\0\x0atick_delay\0\0\x17p\
                    \0\0\x0a\0 minecraft:audio/background_music\x0a\0\x07default\x03\
                    \0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\x05sound\0\
                    $minecraft:music.nether.warped_forest\0\0\x0a\0%minecraft:gameplay/natur\
                    al_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_costs\x0a\0\x12mi\
                    necraft:enderman\x06\0\x06charge?\xf0\0\0\0\0\0\0\x06\0\x0denerg\
                    y_budget?\xbe\xb8Q\xeb\x85\x1e\xb8\0\0\x0a\0\x12spawns_by_categor\
                    y\x09\0\x08creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x02\x03\0\x0dm\
                    in_inclusive\0\0\0\x01\x08\0\x04type\0\x11minecraft:uniform\0\x08\0\x04\
                    type\0\x11minecraft:strider\x03\0\x06weight\0\0\0<\0\x09\0\x07mo\
                    nster\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x12mi\
                    necraft:enderman\x03\0\x06weight\0\0\0\x01\0\0\0\x08\0\x08modifie\
                    r\0\x07overlay\0\x0a\0\"minecraft:visual/ambient_particles\x09\0\x08a\
                    rgument\x0a\0\0\0\x01\x0a\0\x08particle\x08\0\x04type\0\x16minec\
                    raft:warped_spore\0\x06\0\x0bprobability?\x8d>\xd5'\xe5!W\0\x08\0\x08\
                    modifier\0\x06append\0\x08\0\x1aminecraft:visual/fog_color\0\x07#1a05\
                    1a\0\x08\0\x07carvers\0\x15minecraft:nether_cave\x06\0\x08downfa\
                    ll\0\0\0\0\0\0\0\0\x0a\0\x07effects\x08\0\x0bwater_color\0\x07#3f\
                    76e4\0\x09\0\x08features\x09\0\0\0\x0a\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\
                    \0\0\0\0\0\0\0\0\x08\0\0\0\x0d\0\x15minecraft:spring_open\0\x14minec\
                    raft:patch_fire\0\x19minecraft:patch_soul_fire\0\x19minecraft:glow\
                    stone_extra\0\x13minecraft:glowstone\0\x13minecraft:ore_magma\0\x17\
                    minecraft:spring_closed\0\x1bminecraft:ore_gravel_nether\0\x18min\
                    ecraft:ore_blackstone\0\x19minecraft:ore_gold_nether\0\x1bminecraf\
                    t:ore_quartz_nether\0\"minecraft:ore_ancient_debris_large\0\x1ami\
                    necraft:ore_debris_small\0\0\0\0\0\x08\0\0\0\x07\0\x15minecraft:spring_l\
                    ava\0\x1fminecraft:brown_mushroom_normal\0\x1dminecraft:red_mushr\
                    oom_normal\0\x16minecraft:warped_fungi\0\"minecraft:warped_fores\
                    t_vegetation\0\x18minecraft:nether_sprouts\0\x18minecraft:twisting_v\
                    ines\x01\0\x11has_precipitation\0\x06\0\x0btemperature@\0\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "windswept_forest",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0%minecraft:gameplay/natural_mob_spawns\x0a\
                    \0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12spawns_by_categor\
                    y\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\x08\0\x04type\0\x0dminec\
                    raft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08creature\x0a\0\0\0\
                    \x05\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fminecraft:sheep\
                    \x03\0\x06weight\0\0\0\x0c\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:pig\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:chicken\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:cow\x03\0\x06weight\0\0\0\x08\0\x0a\0\x05count\x03\0\x0dmax\
                    _inclusive\0\0\0\x06\x03\0\x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:uniform\0\x08\0\x04type\0\x0fminecraft:llama\x03\0\x06weight\
                    \0\0\0\x05\0\x09\0\x07monster\x0a\0\0\0\x08\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#7da2ff\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 m\
                    inecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xd3333333\x0a\0\x07effects\x08\0\x0bwater_color\0\x07#3f\
                    76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\0\0\0\x02\0\x1fm\
                    inecraft:lake_lava_underground\0\x1bminecraft:lake_lava_surface\x08\0\0\
                    \0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x02\0\x16minecraf\
                    t:monster_room\0\x1bminecraft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x1e\0\x12minecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1b\
                    minecraft:ore_granite_upper\0\x1bminecraft:ore_granite_lower\0\x1b\
                    minecraft:ore_diorite_upper\0\x1bminecraft:ore_diorite_lower\0\x1c\
                    minecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_lower\0\x12\
                    minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18\
                    minecraft:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18min\
                    ecraft:ore_iron_small\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\x15minecraft:ore_em\
                    erald\x08\0\0\0\x01\0\x16minecraft:ore_infested\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x0a\0\x15minec\
                    raft:glow_lichen\0 minecraft:trees_windswept_forest\0\x14minecraf\
                    t:patch_bush\0\x18minecraft:flower_default\0\x1eminecraft:patch_g\
                    rass_badlands\0\x1fminecraft:brown_mushroom_normal\0\x1dminecraf\
                    t:red_mushroom_normal\0\x17minecraft:patch_pumpkin\0\x1aminecraf\
                    t:patch_sugar_cane\0'minecraft:patch_firefly_bush_near_water\x08\
                    \0\0\0\x01\0\x1aminecraft:freeze_top_layer\x01\0\x11has_precipita\
                    tion\x01\x06\0\x0btemperature?\xc9\x99\x99\x99\x99\x99\x9a\0",
            },
            StaticRegistryEntry {
                name: "windswept_gravelly_hills",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0%minecraft:gameplay/natural_mob_spawns\x0a\
                    \0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12spawns_by_categor\
                    y\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\x08\0\x04type\0\x0dminec\
                    raft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08creature\x0a\0\0\0\
                    \x05\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fminecraft:sheep\
                    \x03\0\x06weight\0\0\0\x0c\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:pig\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:chicken\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:cow\x03\0\x06weight\0\0\0\x08\0\x0a\0\x05count\x03\0\x0dmax\
                    _inclusive\0\0\0\x06\x03\0\x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:uniform\0\x08\0\x04type\0\x0fminecraft:llama\x03\0\x06weight\
                    \0\0\0\x05\0\x09\0\x07monster\x0a\0\0\0\x08\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#7da2ff\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 m\
                    inecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xd3333333\x0a\0\x07effects\x08\0\x0bwater_color\0\x07#3f\
                    76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\0\0\0\x02\0\x1fm\
                    inecraft:lake_lava_underground\0\x1bminecraft:lake_lava_surface\x08\0\0\
                    \0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x02\0\x16minecraf\
                    t:monster_room\0\x1bminecraft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x1e\0\x12minecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1b\
                    minecraft:ore_granite_upper\0\x1bminecraft:ore_granite_lower\0\x1b\
                    minecraft:ore_diorite_upper\0\x1bminecraft:ore_diorite_lower\0\x1c\
                    minecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_lower\0\x12\
                    minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18\
                    minecraft:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18min\
                    ecraft:ore_iron_small\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\x15minecraft:ore_em\
                    erald\x08\0\0\0\x01\0\x16minecraft:ore_infested\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x0a\0\x15minec\
                    raft:glow_lichen\0\x1fminecraft:trees_windswept_hills\0\x14minec\
                    raft:patch_bush\0\x18minecraft:flower_default\0\x1eminecraft:patch_g\
                    rass_badlands\0\x1fminecraft:brown_mushroom_normal\0\x1dminecraf\
                    t:red_mushroom_normal\0\x17minecraft:patch_pumpkin\0\x1aminecraf\
                    t:patch_sugar_cane\0'minecraft:patch_firefly_bush_near_water\x08\
                    \0\0\0\x01\0\x1aminecraft:freeze_top_layer\x01\0\x11has_precipita\
                    tion\x01\x06\0\x0btemperature?\xc9\x99\x99\x99\x99\x99\x9a\0",
            },
            StaticRegistryEntry {
                name: "windswept_hills",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0%minecraft:gameplay/natural_mob_spawns\x0a\
                    \0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12spawns_by_categor\
                    y\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\x08\0\x04type\0\x0dminec\
                    raft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08creature\x0a\0\0\0\
                    \x05\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fminecraft:sheep\
                    \x03\0\x06weight\0\0\0\x0c\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:pig\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:chicken\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:cow\x03\0\x06weight\0\0\0\x08\0\x0a\0\x05count\x03\0\x0dmax\
                    _inclusive\0\0\0\x06\x03\0\x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:uniform\0\x08\0\x04type\0\x0fminecraft:llama\x03\0\x06weight\
                    \0\0\0\x05\0\x09\0\x07monster\x0a\0\0\0\x08\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x08\0\x1aminecraft:visual/sky_color\0\
                    \x07#7da2ff\0\x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 m\
                    inecraft:cave_extra_underground\0\x10minecraft:canyon\x06\0\x08d\
                    ownfall?\xd3333333\x0a\0\x07effects\x08\0\x0bwater_color\0\x07#3f\
                    76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\0\0\0\x08\0\0\0\x02\0\x1fm\
                    inecraft:lake_lava_underground\0\x1bminecraft:lake_lava_surface\x08\0\0\
                    \0\x01\0\x18minecraft:amethyst_geode\x08\0\0\0\x02\0\x16minecraf\
                    t:monster_room\0\x1bminecraft:monster_room_deep\0\0\0\0\0\0\0\0\0\0\x08\
                    \0\0\0\x1e\0\x12minecraft:ore_dirt\0\x14minecraft:ore_gravel\0\x1b\
                    minecraft:ore_granite_upper\0\x1bminecraft:ore_granite_lower\0\x1b\
                    minecraft:ore_diorite_upper\0\x1bminecraft:ore_diorite_lower\0\x1c\
                    minecraft:ore_andesite_upper\0\x1cminecraft:ore_andesite_lower\0\x12\
                    minecraft:ore_tuff\0\x18minecraft:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18\
                    minecraft:ore_iron_upper\0\x19minecraft:ore_iron_middle\0\x18min\
                    ecraft:ore_iron_small\0\x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16\
                    minecraft:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minec\
                    raft:ore_diamond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraf\
                    t:ore_diamond_large\0\x1cminecraft:ore_diamond_buried\0\x13minec\
                    raft:ore_lapis\0\x1aminecraft:ore_lapis_buried\0\x14minecraft:ore_coppe\
                    r\0\x1aminecraft:underwater_magma\0\x13minecraft:disk_sand\0\x13min\
                    ecraft:disk_clay\0\x15minecraft:disk_gravel\0\x15minecraft:ore_em\
                    erald\x08\0\0\0\x01\0\x16minecraft:ore_infested\x08\0\0\0\x02\0\x16m\
                    inecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x0a\0\x15minec\
                    raft:glow_lichen\0\x1fminecraft:trees_windswept_hills\0\x14minec\
                    raft:patch_bush\0\x18minecraft:flower_default\0\x1eminecraft:patch_g\
                    rass_badlands\0\x1fminecraft:brown_mushroom_normal\0\x1dminecraf\
                    t:red_mushroom_normal\0\x17minecraft:patch_pumpkin\0\x1aminecraf\
                    t:patch_sugar_cane\0'minecraft:patch_firefly_bush_near_water\x08\
                    \0\0\0\x01\0\x1aminecraft:freeze_top_layer\x01\0\x11has_precipita\
                    tion\x01\x06\0\x0btemperature?\xc9\x99\x99\x99\x99\x99\x9a\0",
            },
            StaticRegistryEntry {
                name: "windswept_savanna",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0%minecraft:gameplay/natural_mob_spawns\x0a\
                    \0\x08argument\x0a\0\x0bspawn_costs\0\x0a\0\x12spawns_by_categor\
                    y\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05count\0\0\0\x08\x08\0\x04type\0\x0dminec\
                    raft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08creature\x0a\0\0\0\
                    \x07\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fminecraft:sheep\
                    \x03\0\x06weight\0\0\0\x0c\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:pig\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:chicken\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:cow\x03\0\x06weight\0\0\0\x08\0\x0a\0\x05count\x03\0\x0dmax\
                    _inclusive\0\0\0\x06\x03\0\x0dmin_inclusive\0\0\0\x02\x08\0\x04type\0\x11minec\
                    raft:uniform\0\x08\0\x04type\0\x0fminecraft:horse\x03\0\x06weight\
                    \0\0\0\x01\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x10minecraf\
                    t:donkey\x03\0\x06weight\0\0\0\x01\0\x0a\0\x05count\x03\0\x0dmax\
                    _inclusive\0\0\0\x03\x03\0\x0dmin_inclusive\0\0\0\x02\x08\0\x04type\0\x11minec\
                    raft:uniform\0\x08\0\x04type\0\x13minecraft:armadillo\x03\0\x06weig\
                    ht\0\0\0\x0a\0\x09\0\x07monster\x0a\0\0\0\x09\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0Z\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x01\x08\0\x04type\0\x16minecraft:zombie_horse\x03\0\x06weig\
                    ht\0\0\0\x05\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x12minec\
                    raft:skeleton\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x01\0#minecraft:gameplay/snow_\
                    golem_melts\x01\x08\0\x1aminecraft:visual/sky_color\0\x07#6eb1ff\0\
                    \x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 minecraft:cave_\
                    extra_underground\0\x10minecraft:canyon\x06\0\x08downfall\0\0\0\0\0\0\0\0\x0a\0\x07effe\
                    cts\x08\0\x0bwater_color\0\x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\
                    \0\0\0\x08\0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminec\
                    raft:lake_lava_surface\x08\0\0\0\x01\0\x18minecraft:amethyst_geod\
                    e\x08\0\0\0\x02\0\x16minecraft:monster_room\0\x1bminecraft:monster\
                    _room_deep\0\0\0\0\0\0\0\0\0\0\x08\0\0\0\x1d\0\x12minecraft:ore_di\
                    rt\0\x14minecraft:ore_gravel\0\x1bminecraft:ore_granite_upper\0\x1b\
                    minecraft:ore_granite_lower\0\x1bminecraft:ore_diorite_upper\0\x1b\
                    minecraft:ore_diorite_lower\0\x1cminecraft:ore_andesite_upper\0\x1c\
                    minecraft:ore_andesite_lower\0\x12minecraft:ore_tuff\0\x18minecraf\
                    t:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18minecraft:ore_iron_u\
                    pper\0\x19minecraft:ore_iron_middle\0\x18minecraft:ore_iron_small\0\
                    \x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16minecraf\
                    t:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minecraft:ore_di\
                    amond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraft:ore_diamond_large\0\
                    \x1cminecraft:ore_diamond_buried\0\x13minecraft:ore_lapis\0\x1am\
                    inecraft:ore_lapis_buried\0\x14minecraft:ore_copper\0\x1aminecraf\
                    t:underwater_magma\0\x13minecraft:disk_sand\0\x13minecraft:disk_\
                    clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\0\0\0\x02\0\x16min\
                    ecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\0\x09\0\x15m\
                    inecraft:glow_lichen\0!minecraft:trees_windswept_savanna\0\x18min\
                    ecraft:flower_default\0\x1cminecraft:patch_grass_normal\0\x1fminec\
                    raft:brown_mushroom_normal\0\x1dminecraft:red_mushroom_normal\0\x17m\
                    inecraft:patch_pumpkin\0\x1aminecraft:patch_sugar_cane\0'minecraf\
                    t:patch_firefly_bush_near_water\x08\0\0\0\x01\0\x1aminecraft:fre\
                    eze_top_layer\x01\0\x11has_precipitation\0\x06\0\x0btemperature@\0\0\
                    \0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "wooded_badlands",
                data: b"\
                    \x0a\x0a\0\x0aattributes\x0a\0 minecraft:audio/background_music\x0a\
                    \0\x07default\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\
                    \x05sound\0\"minecraft:music.overworld.badlands\0\0\x06\07minecraf\
                    t:gameplay/creature_world_gen_spawn_probability?\xa4z\xe1G\xae\x14{\x0a\0%m\
                    inecraft:gameplay/natural_mob_spawns\x0a\0\x08argument\x0a\0\x0bspawn_c\
                    osts\0\x0a\0\x12spawns_by_category\x09\0\x07ambient\x0a\0\0\0\x01\x03\0\x05coun\
                    t\0\0\0\x08\x08\0\x04type\0\x0dminecraft:bat\x03\0\x06weight\0\0\0\x0a\0\x09\0\x08c\
                    reature\x0a\0\0\0\x06\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:sheep\x03\0\x06weight\0\0\0\x0c\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:pig\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:chicken\x03\0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0dminec\
                    raft:cow\x03\0\x06weight\0\0\0\x08\0\x0a\0\x05count\x03\0\x0dmax\
                    _inclusive\0\0\0\x02\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04type\0\x11minec\
                    raft:uniform\0\x08\0\x04type\0\x13minecraft:armadillo\x03\0\x06weig\
                    ht\0\0\0\x06\0\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x08\x03\
                    \0\x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x0eminecraft:wolf\x03\0\x06weight\0\0\0\x02\0\x09\0\
                    \x07monster\x0a\0\0\0\x08\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:spider\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x10mi\
                    necraft:zombie\x03\0\x06weight\0\0\0_\0\x03\0\x05count\0\0\0\x01\x08\0\x04\
                    type\0\x19minecraft:zombie_villager\x03\0\x06weight\0\0\0\x05\0\x03\
                    \0\x05count\0\0\0\x04\x08\0\x04type\0\x12minecraft:skeleton\x03\0\
                    \x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x11minec\
                    raft:creeper\x03\0\x06weight\0\0\0d\0\x03\0\x05count\0\0\0\x04\x08\0\x04type\0\x0fmi\
                    necraft:slime\x03\0\x06weight\0\0\0d\0\x0a\0\x05count\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\x01\x08\0\x04\
                    type\0\x11minecraft:uniform\0\x08\0\x04type\0\x12minecraft:enderman\x03\
                    \0\x06weight\0\0\0\x0a\0\x03\0\x05count\0\0\0\x01\x08\0\x04type\0\x0fmi\
                    necraft:witch\x03\0\x06weight\0\0\0\x05\0\x09\0\x1aunderground_water_\
                    creature\x0a\0\0\0\x01\x0a\0\x05count\x03\0\x0dmax_inclusive\0\0\0\x06\x03\0\
                    \x0dmin_inclusive\0\0\0\x04\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x04type\0\x14minecraft:glow_squid\x03\0\x06weight\0\0\0\x0a\0\0\0\
                    \x08\0\x08modifier\0\x07overlay\0\x01\0#minecraft:gameplay/snow_\
                    golem_melts\x01\x08\0\x1aminecraft:visual/sky_color\0\x07#6eb1ff\0\
                    \x09\0\x07carvers\x08\0\0\0\x03\0\x0eminecraft:cave\0 minecraft:cave_\
                    extra_underground\0\x10minecraft:canyon\x06\0\x08downfall\0\0\0\0\0\0\0\0\x0a\0\x07effe\
                    cts\x08\0\x0dfoliage_color\0\x07#9e814d\x08\0\x0bgrass_color\0\x07#90814d\x08\0\
                    \x0bwater_color\0\x07#3f76e4\0\x09\0\x08features\x09\0\0\0\x0b\0\0\
                    \0\0\0\x08\0\0\0\x02\0\x1fminecraft:lake_lava_underground\0\x1bminec\
                    raft:lake_lava_surface\x08\0\0\0\x01\0\x18minecraft:amethyst_geod\
                    e\x08\0\0\0\x02\0\x16minecraft:monster_room\0\x1bminecraft:monster\
                    _room_deep\0\0\0\0\0\0\0\0\0\0\x08\0\0\0\x1e\0\x12minecraft:ore_di\
                    rt\0\x14minecraft:ore_gravel\0\x1bminecraft:ore_granite_upper\0\x1b\
                    minecraft:ore_granite_lower\0\x1bminecraft:ore_diorite_upper\0\x1b\
                    minecraft:ore_diorite_lower\0\x1cminecraft:ore_andesite_upper\0\x1c\
                    minecraft:ore_andesite_lower\0\x12minecraft:ore_tuff\0\x18minecraf\
                    t:ore_coal_upper\0\x18minecraft:ore_coal_lower\0\x18minecraft:ore_iron_u\
                    pper\0\x19minecraft:ore_iron_middle\0\x18minecraft:ore_iron_small\0\
                    \x12minecraft:ore_gold\0\x18minecraft:ore_gold_lower\0\x16minecraf\
                    t:ore_redstone\0\x1cminecraft:ore_redstone_lower\0\x15minecraft:ore_di\
                    amond\0\x1cminecraft:ore_diamond_medium\0\x1bminecraft:ore_diamond_large\0\
                    \x1cminecraft:ore_diamond_buried\0\x13minecraft:ore_lapis\0\x1am\
                    inecraft:ore_lapis_buried\0\x14minecraft:ore_copper\0\x1aminecraf\
                    t:underwater_magma\0\x18minecraft:ore_gold_extra\0\x13minecraft:disk\
                    _sand\0\x13minecraft:disk_clay\0\x15minecraft:disk_gravel\0\0\0\0\0\x08\
                    \0\0\0\x02\0\x16minecraft:spring_water\0\x15minecraft:spring_lava\x08\0\0\
                    \0\x0b\0\x15minecraft:glow_lichen\0\x18minecraft:trees_badlands\0\x1eminec\
                    raft:patch_grass_badlands\0\"minecraft:patch_dry_grass_badlands\0\"mi\
                    necraft:patch_dead_bush_badlands\0\x1fminecraft:brown_mushroom_norma\
                    l\0\x1dminecraft:red_mushroom_normal\0#minecraft:patch_sugar_cane_\
                    badlands\0\x17minecraft:patch_pumpkin\0 minecraft:patch_cactus_de\
                    corated\0'minecraft:patch_firefly_bush_near_water\x08\0\0\0\x01\0\x1ami\
                    necraft:freeze_top_layer\x01\0\x11has_precipitation\0\x06\0\x0btempera\
                    ture@\0\0\0\0\0\0\0\0",
            },
        ],
    },
    StaticRegistry {
        registry_id: "chat_type",
        entries: &[
            StaticRegistryEntry {
                name: "chat",
                data: b"\
                    \x0a\x0a\0\x04chat\x09\0\x0aparameters\x08\0\0\0\x02\0\x06sender\0\x07\
                    content\x08\0\x0ftranslation_key\0\x0echat.type.text\0\x0a\0\x09narration\
                    \x09\0\x0aparameters\x08\0\0\0\x02\0\x06sender\0\x07content\x08\0\x0ftran\
                    slation_key\0\x16chat.type.text.narrate\0\0",
            },
            StaticRegistryEntry {
                name: "emote_command",
                data: b"\
                    \x0a\x0a\0\x04chat\x09\0\x0aparameters\x08\0\0\0\x02\0\x06sender\0\x07\
                    content\x08\0\x0ftranslation_key\0\x0fchat.type.emote\0\x0a\0\x09narration\
                    \x09\0\x0aparameters\x08\0\0\0\x02\0\x06sender\0\x07content\x08\0\x0ftran\
                    slation_key\0\x0fchat.type.emote\0\0",
            },
            StaticRegistryEntry {
                name: "msg_command_incoming",
                data: b"\
                    \x0a\x0a\0\x04chat\x09\0\x0aparameters\x08\0\0\0\x02\0\x06sender\0\x07\
                    content\x0a\0\x05style\x08\0\x05color\0\x04gray\x01\0\x06italic\x01\
                    \0\x08\0\x0ftranslation_key\0!commands.message.display.incoming\0\x0a\0\
                    \x09narration\x09\0\x0aparameters\x08\0\0\0\x02\0\x06sender\0\x07\
                    content\x08\0\x0ftranslation_key\0\x16chat.type.text.narrate\0\0",
            },
            StaticRegistryEntry {
                name: "msg_command_outgoing",
                data: b"\
                    \x0a\x0a\0\x04chat\x09\0\x0aparameters\x08\0\0\0\x02\0\x06target\0\x07cont\
                    ent\x0a\0\x05style\x08\0\x05color\0\x04gray\x01\0\x06italic\x01\0\x08\0\x0f\
                    translation_key\0!commands.message.display.outgoing\0\x0a\0\x09narration\
                    \x09\0\x0aparameters\x08\0\0\0\x02\0\x06sender\0\x07content\x08\0\x0ftran\
                    slation_key\0\x16chat.type.text.narrate\0\0",
            },
            StaticRegistryEntry {
                name: "say_command",
                data: b"\
                    \x0a\x0a\0\x04chat\x09\0\x0aparameters\x08\0\0\0\x02\0\x06sender\0\x07\
                    content\x08\0\x0ftranslation_key\0\x16chat.type.announcement\0\x0a\0\
                    \x09narration\x09\0\x0aparameters\x08\0\0\0\x02\0\x06sender\0\x07\
                    content\x08\0\x0ftranslation_key\0\x16chat.type.text.narrate\0\0",
            },
            StaticRegistryEntry {
                name: "team_msg_command_incoming",
                data: b"\
                    \x0a\x0a\0\x04chat\x09\0\x0aparameters\x08\0\0\0\x03\0\x06target\0\x06sender\0\x07\
                    content\x08\0\x0ftranslation_key\0\x13chat.type.team.text\0\x0a\0\
                    \x09narration\x09\0\x0aparameters\x08\0\0\0\x02\0\x06sender\0\x07\
                    content\x08\0\x0ftranslation_key\0\x16chat.type.text.narrate\0\0",
            },
            StaticRegistryEntry {
                name: "team_msg_command_outgoing",
                data: b"\
                    \x0a\x0a\0\x04chat\x09\0\x0aparameters\x08\0\0\0\x03\0\x06target\0\x06sender\0\x07\
                    content\x08\0\x0ftranslation_key\0\x13chat.type.team.sent\0\x0a\0\
                    \x09narration\x09\0\x0aparameters\x08\0\0\0\x02\0\x06sender\0\x07\
                    content\x08\0\x0ftranslation_key\0\x16chat.type.text.narrate\0\0",
            },
            StaticRegistryEntry {
                name: "raw",
                data: b"\
                    \x0a\x0a\0\x04chat\x09\0\x0aparameters\x08\0\0\0\x01\0\x07content\x08\0\x0ftran\
                    slation_key\0\x02%s\0\x0a\0\x09narration\x09\0\x0aparameters\x08\0\0\0\x02\0\x06sender\0\x07\
                    content\x08\0\x0ftranslation_key\0\x0a%s says %s\0\0",
            },
        ],
    },
    StaticRegistry {
        registry_id: "trim_pattern",
        entries: &[
            StaticRegistryEntry {
                name: "bolt",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0eminecraft:bolt\x01\0\x05decal\0\x0a\0\x0bde\
                    scription\x08\0\x09translate\0\x1btrim_pattern.minecraft.bolt\0\0",
            },
            StaticRegistryEntry {
                name: "coast",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0fminecraft:coast\x01\0\x05decal\0\x0a\0\x0bde\
                    scription\x08\0\x09translate\0\x1ctrim_pattern.minecraft.coast\0\0",
            },
            StaticRegistryEntry {
                name: "dune",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0eminecraft:dune\x01\0\x05decal\0\x0a\0\x0bde\
                    scription\x08\0\x09translate\0\x1btrim_pattern.minecraft.dune\0\0",
            },
            StaticRegistryEntry {
                name: "eye",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0dminecraft:eye\x01\0\x05decal\0\x0a\0\x0bde\
                    scription\x08\0\x09translate\0\x1atrim_pattern.minecraft.eye\0\0",
            },
            StaticRegistryEntry {
                name: "flow",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0eminecraft:flow\x01\0\x05decal\0\x0a\0\x0bde\
                    scription\x08\0\x09translate\0\x1btrim_pattern.minecraft.flow\0\0",
            },
            StaticRegistryEntry {
                name: "host",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0eminecraft:host\x01\0\x05decal\0\x0a\0\x0bde\
                    scription\x08\0\x09translate\0\x1btrim_pattern.minecraft.host\0\0",
            },
            StaticRegistryEntry {
                name: "raiser",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x10minecraft:raiser\x01\0\x05decal\0\x0a\0\x0bde\
                    scription\x08\0\x09translate\0\x1dtrim_pattern.minecraft.raiser\0\0",
            },
            StaticRegistryEntry {
                name: "rib",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0dminecraft:rib\x01\0\x05decal\0\x0a\0\x0bde\
                    scription\x08\0\x09translate\0\x1atrim_pattern.minecraft.rib\0\0",
            },
            StaticRegistryEntry {
                name: "sentry",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x10minecraft:sentry\x01\0\x05decal\0\x0a\0\x0bde\
                    scription\x08\0\x09translate\0\x1dtrim_pattern.minecraft.sentry\0\
                    \0",
            },
            StaticRegistryEntry {
                name: "shaper",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x10minecraft:shaper\x01\0\x05decal\0\x0a\0\x0bde\
                    scription\x08\0\x09translate\0\x1dtrim_pattern.minecraft.shaper\0\0",
            },
            StaticRegistryEntry {
                name: "silence",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x11minecraft:silence\x01\0\x05decal\0\x0a\0\x0bde\
                    scription\x08\0\x09translate\0\x1etrim_pattern.minecraft.silence\0\0",
            },
            StaticRegistryEntry {
                name: "snout",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0fminecraft:snout\x01\0\x05decal\0\x0a\0\x0bde\
                    scription\x08\0\x09translate\0\x1ctrim_pattern.minecraft.snout\0\0",
            },
            StaticRegistryEntry {
                name: "spire",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0fminecraft:spire\x01\0\x05decal\0\x0a\0\x0bde\
                    scription\x08\0\x09translate\0\x1ctrim_pattern.minecraft.spire\0\
                    \0",
            },
            StaticRegistryEntry {
                name: "tide",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0eminecraft:tide\x01\0\x05decal\0\x0a\0\x0bde\
                    scription\x08\0\x09translate\0\x1btrim_pattern.minecraft.tide\0\0",
            },
            StaticRegistryEntry {
                name: "vex",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0dminecraft:vex\x01\0\x05decal\0\x0a\0\x0bde\
                    scription\x08\0\x09translate\0\x1atrim_pattern.minecraft.vex\0\0",
            },
            StaticRegistryEntry {
                name: "ward",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0eminecraft:ward\x01\0\x05decal\0\x0a\0\x0bde\
                    scription\x08\0\x09translate\0\x1btrim_pattern.minecraft.ward\0\0",
            },
            StaticRegistryEntry {
                name: "wayfinder",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x13minecraft:wayfinder\x01\0\x05decal\0\x0a\0\x0bde\
                    scription\x08\0\x09translate\0 trim_pattern.minecraft.wayfinder\0\0",
            },
            StaticRegistryEntry {
                name: "wild",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0eminecraft:wild\x01\0\x05decal\0\x0a\0\x0bde\
                    scription\x08\0\x09translate\0\x1btrim_pattern.minecraft.wild\0\0",
            },
        ],
    },
    StaticRegistry {
        registry_id: "trim_material",
        entries: &[
            StaticRegistryEntry {
                name: "amethyst",
                data: b"\
                    \x0a\x0a\0\x0bdescription\x08\0\x05color\0\x07#9A5CC6\x08\0\x09tr\
                    anslate\0 trim_material.minecraft.amethyst\0\x08\0\x0apalette_id\0\x17mi\
                    necraft:trim/amethyst\0",
            },
            StaticRegistryEntry {
                name: "copper",
                data: b"\
                    \x0a\x0a\0\x0bdescription\x08\0\x05color\0\x07#B4684D\x08\0\x09tr\
                    anslate\0\x1etrim_material.minecraft.copper\0\x08\0\x0apalette_i\
                    d\0\x15minecraft:trim/copper\0",
            },
            StaticRegistryEntry {
                name: "diamond",
                data: b"\
                    \x0a\x0a\0\x0bdescription\x08\0\x05color\0\x07#6EECD2\x08\0\x09tr\
                    anslate\0\x1ftrim_material.minecraft.diamond\0\x08\0\x0apalette_i\
                    d\0\x16minecraft:trim/diamond\0",
            },
            StaticRegistryEntry {
                name: "emerald",
                data: b"\
                    \x0a\x0a\0\x0bdescription\x08\0\x05color\0\x07#11A036\x08\0\x09tr\
                    anslate\0\x1ftrim_material.minecraft.emerald\0\x08\0\x0apalette_i\
                    d\0\x16minecraft:trim/emerald\0",
            },
            StaticRegistryEntry {
                name: "gold",
                data: b"\
                    \x0a\x0a\0\x0bdescription\x08\0\x05color\0\x07#DEB12D\x08\0\x09tr\
                    anslate\0\x1ctrim_material.minecraft.gold\0\x08\0\x0apalette_id\0\x13min\
                    ecraft:trim/gold\0",
            },
            StaticRegistryEntry {
                name: "iron",
                data: b"\
                    \x0a\x0a\0\x0bdescription\x08\0\x05color\0\x07#ECECEC\x08\0\x09tr\
                    anslate\0\x1ctrim_material.minecraft.iron\0\x08\0\x0apalette_id\0\x13min\
                    ecraft:trim/iron\0",
            },
            StaticRegistryEntry {
                name: "lapis",
                data: b"\
                    \x0a\x0a\0\x0bdescription\x08\0\x05color\0\x07#416E97\x08\0\x09tr\
                    anslate\0\x1dtrim_material.minecraft.lapis\0\x08\0\x0apalette_id\0\x14minec\
                    raft:trim/lapis\0",
            },
            StaticRegistryEntry {
                name: "netherite",
                data: b"\
                    \x0a\x0a\0\x0bdescription\x08\0\x05color\0\x07#625859\x08\0\x09tr\
                    anslate\0!trim_material.minecraft.netherite\0\x08\0\x0apalette_i\
                    d\0\x18minecraft:trim/netherite\0",
            },
            StaticRegistryEntry {
                name: "quartz",
                data: b"\
                    \x0a\x0a\0\x0bdescription\x08\0\x05color\0\x07#E3D4C4\x08\0\x09tr\
                    anslate\0\x1etrim_material.minecraft.quartz\0\x08\0\x0apalette_i\
                    d\0\x15minecraft:trim/quartz\0",
            },
            StaticRegistryEntry {
                name: "redstone",
                data: b"\
                    \x0a\x0a\0\x0bdescription\x08\0\x05color\0\x07#971607\x08\0\x09tr\
                    anslate\0 trim_material.minecraft.redstone\0\x08\0\x0apalette_id\0\x17mi\
                    necraft:trim/redstone\0",
            },
            StaticRegistryEntry {
                name: "resin",
                data: b"\
                    \x0a\x0a\0\x0bdescription\x08\0\x05color\0\x07#FC7812\x08\0\x09tr\
                    anslate\0\x1dtrim_material.minecraft.resin\0\x08\0\x0apalette_id\0\x14minec\
                    raft:trim/resin\0",
            },
        ],
    },
    StaticRegistry {
        registry_id: "wolf_variant",
        entries: &[
            StaticRegistryEntry {
                name: "ashen",
                data: b"\
                    \x0a\x0a\0\x06assets\x08\0\x05angry\0&minecraft:entity/wolf/wolf_ashen_angry\
                    \x08\0\x04tame\0%minecraft:entity/wolf/wolf_ashen_tame\x08\0\x04\
                    wild\0 minecraft:entity/wolf/wolf_ashen\0\x0a\0\x0bbaby_assets\x08\0\
                    \x05angry\0+minecraft:entity/wolf/wolf_ashen_angry_baby\x08\0\x04tame\0*m\
                    inecraft:entity/wolf/wolf_ashen_tame_baby\x08\0\x04wild\0%minecraf\
                    t:entity/wolf/wolf_ashen_baby\0\x09\0\x10spawn_conditions\x0a\0\0\
                    \0\x01\x0a\0\x09condition\x08\0\x06biomes\0\x15minecraft:snowy_taiga\x08\
                    \0\x04type\0\x0fminecraft:biome\0\x03\0\x08priority\0\0\0\x01\0\0",
            },
            StaticRegistryEntry {
                name: "black",
                data: b"\
                    \x0a\x0a\0\x06assets\x08\0\x05angry\0&minecraft:entity/wolf/wolf_blac\
                    k_angry\x08\0\x04tame\0%minecraft:entity/wolf/wolf_black_tame\x08\0\x04\
                    wild\0 minecraft:entity/wolf/wolf_black\0\x0a\0\x0bbaby_assets\x08\0\
                    \x05angry\0+minecraft:entity/wolf/wolf_black_angry_baby\x08\0\x04tame\0*m\
                    inecraft:entity/wolf/wolf_black_tame_baby\x08\0\x04wild\0%minecraf\
                    t:entity/wolf/wolf_black_baby\0\x09\0\x10spawn_conditions\x0a\0\0\
                    \0\x01\x0a\0\x09condition\x08\0\x06biomes\0\x1fminecraft:old_growth\
                    _pine_taiga\x08\0\x04type\0\x0fminecraft:biome\0\x03\0\x08priori\
                    ty\0\0\0\x01\0\0",
            },
            StaticRegistryEntry {
                name: "chestnut",
                data: b"\
                    \x0a\x0a\0\x06assets\x08\0\x05angry\0)minecraft:entity/wolf/wolf_chestnut_\
                    angry\x08\0\x04tame\0(minecraft:entity/wolf/wolf_chestnut_tame\x08\0\x04\
                    wild\0#minecraft:entity/wolf/wolf_chestnut\0\x0a\0\x0bbaby_assets\x08\0\
                    \x05angry\0.minecraft:entity/wolf/wolf_chestnut_angry_baby\x08\0\x04tame\0-minec\
                    raft:entity/wolf/wolf_chestnut_tame_baby\x08\0\x04wild\0(minecraf\
                    t:entity/wolf/wolf_chestnut_baby\0\x09\0\x10spawn_conditions\x0a\0\
                    \0\0\x01\x0a\0\x09condition\x08\0\x06biomes\0!minecraft:old_growth\
                    _spruce_taiga\x08\0\x04type\0\x0fminecraft:biome\0\x03\0\x08priori\
                    ty\0\0\0\x01\0\0",
            },
            StaticRegistryEntry {
                name: "pale",
                data: b"\
                    \x0a\x0a\0\x06assets\x08\0\x05angry\0 minecraft:entity/wolf/wolf_angry\
                    \x08\0\x04tame\0\x1fminecraft:entity/wolf/wolf_tame\x08\0\x04wild\
                    \0\x1aminecraft:entity/wolf/wolf\0\x0a\0\x0bbaby_assets\x08\0\x05ang\
                    ry\0%minecraft:entity/wolf/wolf_angry_baby\x08\0\x04tame\0$minec\
                    raft:entity/wolf/wolf_tame_baby\x08\0\x04wild\0\x1fminecraft:ent\
                    ity/wolf/wolf_baby\0\x09\0\x10spawn_conditions\x0a\0\0\0\x01\x03\0\x08pr\
                    iority\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "rusty",
                data: b"\
                    \x0a\x0a\0\x06assets\x08\0\x05angry\0&minecraft:entity/wolf/wolf_rusty_angry\
                    \x08\0\x04tame\0%minecraft:entity/wolf/wolf_rusty_tame\x08\0\x04\
                    wild\0 minecraft:entity/wolf/wolf_rusty\0\x0a\0\x0bbaby_assets\x08\0\
                    \x05angry\0+minecraft:entity/wolf/wolf_rusty_angry_baby\x08\0\x04tame\0*m\
                    inecraft:entity/wolf/wolf_rusty_tame_baby\x08\0\x04wild\0%minecraf\
                    t:entity/wolf/wolf_rusty_baby\0\x09\0\x10spawn_conditions\x0a\0\0\
                    \0\x01\x0a\0\x09condition\x08\0\x06biomes\0\x14#minecraft:is_jun\
                    gle\x08\0\x04type\0\x0fminecraft:biome\0\x03\0\x08priority\0\0\0\x01\0\0",
            },
            StaticRegistryEntry {
                name: "snowy",
                data: b"\
                    \x0a\x0a\0\x06assets\x08\0\x05angry\0&minecraft:entity/wolf/wolf_sn\
                    owy_angry\x08\0\x04tame\0%minecraft:entity/wolf/wolf_snowy_tame\x08\0\x04\
                    wild\0 minecraft:entity/wolf/wolf_snowy\0\x0a\0\x0bbaby_assets\x08\0\
                    \x05angry\0+minecraft:entity/wolf/wolf_snowy_angry_baby\x08\0\x04tame\0*m\
                    inecraft:entity/wolf/wolf_snowy_tame_baby\x08\0\x04wild\0%minecraf\
                    t:entity/wolf/wolf_snowy_baby\0\x09\0\x10spawn_conditions\x0a\0\0\
                    \0\x01\x0a\0\x09condition\x08\0\x06biomes\0\x0fminecraft:grove\x08\0\x04\
                    type\0\x0fminecraft:biome\0\x03\0\x08priority\0\0\0\x01\0\0",
            },
            StaticRegistryEntry {
                name: "spotted",
                data: b"\
                    \x0a\x0a\0\x06assets\x08\0\x05angry\0(minecraft:entity/wolf/wolf_spott\
                    ed_angry\x08\0\x04tame\0'minecraft:entity/wolf/wolf_spotted_tame\x08\0\x04\
                    wild\0\"minecraft:entity/wolf/wolf_spotted\0\x0a\0\x0bbaby_assets\x08\0\
                    \x05angry\0-minecraft:entity/wolf/wolf_spotted_angry_baby\x08\0\x04tame\0,mi\
                    necraft:entity/wolf/wolf_spotted_tame_baby\x08\0\x04wild\0'minec\
                    raft:entity/wolf/wolf_spotted_baby\0\x09\0\x10spawn_conditions\x0a\0\
                    \0\0\x01\x0a\0\x09condition\x08\0\x06biomes\0\x15#minecraft:is_savanna\x08\0\x04\
                    type\0\x0fminecraft:biome\0\x03\0\x08priority\0\0\0\x01\0\0",
            },
            StaticRegistryEntry {
                name: "striped",
                data: b"\
                    \x0a\x0a\0\x06assets\x08\0\x05angry\0(minecraft:entity/wolf/wolf_strip\
                    ed_angry\x08\0\x04tame\0'minecraft:entity/wolf/wolf_striped_tame\x08\0\x04\
                    wild\0\"minecraft:entity/wolf/wolf_striped\0\x0a\0\x0bbaby_assets\x08\0\
                    \x05angry\0-minecraft:entity/wolf/wolf_striped_angry_baby\x08\0\x04tame\0,mi\
                    necraft:entity/wolf/wolf_striped_tame_baby\x08\0\x04wild\0'minec\
                    raft:entity/wolf/wolf_striped_baby\0\x09\0\x10spawn_conditions\x0a\0\
                    \0\0\x01\x0a\0\x09condition\x08\0\x06biomes\0\x16#minecraft:is_badla\
                    nds\x08\0\x04type\0\x0fminecraft:biome\0\x03\0\x08priority\0\0\0\x01\0\0",
            },
            StaticRegistryEntry {
                name: "woods",
                data: b"\
                    \x0a\x0a\0\x06assets\x08\0\x05angry\0&minecraft:entity/wolf/wolf_woods\
                    _angry\x08\0\x04tame\0%minecraft:entity/wolf/wolf_woods_tame\x08\0\x04\
                    wild\0 minecraft:entity/wolf/wolf_woods\0\x0a\0\x0bbaby_assets\x08\0\
                    \x05angry\0+minecraft:entity/wolf/wolf_woods_angry_baby\x08\0\x04tame\0*m\
                    inecraft:entity/wolf/wolf_woods_tame_baby\x08\0\x04wild\0%minecraf\
                    t:entity/wolf/wolf_woods_baby\0\x09\0\x10spawn_conditions\x0a\0\0\
                    \0\x01\x0a\0\x09condition\x08\0\x06biomes\0\x10minecraft:forest\x08\0\x04type\0\x0fmi\
                    necraft:biome\0\x03\0\x08priority\0\0\0\x01\0\0",
            },
        ],
    },
    StaticRegistry {
        registry_id: "wolf_sound_variant",
        entries: &[
            StaticRegistryEntry {
                name: "angry",
                data: b"\
                    \x0a\x0a\0\x0cadult_sounds\x08\0\x0dambient_sound\0#minecraft:ent\
                    ity.wolf_angry.ambient\x08\0\x0bdeath_sound\0!minecraft:entity.w\
                    olf_angry.death\x08\0\x0bgrowl_sound\0!minecraft:entity.wolf_angry\
                    .growl\x08\0\x0ahurt_sound\0 minecraft:entity.wolf_angry.hurt\x08\0\x0apant_so\
                    und\0 minecraft:entity.wolf_angry.pant\x08\0\x0astep_sound\0\x1ami\
                    necraft:entity.wolf.step\x08\0\x0bwhine_sound\0!minecraft:entity.w\
                    olf_angry.whine\0\x0a\0\x0bbaby_sounds\x08\0\x0dambient_sound\0\"mi\
                    necraft:entity.baby_wolf.ambient\x08\0\x0bdeath_sound\0 minecraf\
                    t:entity.baby_wolf.death\x08\0\x0bgrowl_sound\0 minecraft:entity.b\
                    aby_wolf.growl\x08\0\x0ahurt_sound\0\x1fminecraft:entity.baby_wolf.h\
                    urt\x08\0\x0apant_sound\0\x1fminecraft:entity.baby_wolf.pant\x08\0\x0astep\
                    _sound\0\x1fminecraft:entity.baby_wolf.step\x08\0\x0bwhine_sound\0\
                    \x20minecraft:entity.baby_wolf.whine\0\0",
            },
            StaticRegistryEntry {
                name: "big",
                data: b"\
                    \x0a\x0a\0\x0cadult_sounds\x08\0\x0dambient_sound\0!minecraft:ent\
                    ity.wolf_big.ambient\x08\0\x0bdeath_sound\0\x1fminecraft:entity.w\
                    olf_big.death\x08\0\x0bgrowl_sound\0\x1fminecraft:entity.wolf_big\
                    .growl\x08\0\x0ahurt_sound\0\x1eminecraft:entity.wolf_big.hurt\x08\0\x0apant_so\
                    und\0\x1eminecraft:entity.wolf_big.pant\x08\0\x0astep_sound\0\x1ami\
                    necraft:entity.wolf.step\x08\0\x0bwhine_sound\0\x1fminecraft:ent\
                    ity.wolf_big.whine\0\x0a\0\x0bbaby_sounds\x08\0\x0dambient_sound\0\
                    \"minecraft:entity.baby_wolf.ambient\x08\0\x0bdeath_sound\0 minec\
                    raft:entity.baby_wolf.death\x08\0\x0bgrowl_sound\0 minecraft:ent\
                    ity.baby_wolf.growl\x08\0\x0ahurt_sound\0\x1fminecraft:entity.ba\
                    by_wolf.hurt\x08\0\x0apant_sound\0\x1fminecraft:entity.baby_wolf.p\
                    ant\x08\0\x0astep_sound\0\x1fminecraft:entity.baby_wolf.step\x08\0\x0b\
                    whine_sound\0 minecraft:entity.baby_wolf.whine\0\0",
            },
            StaticRegistryEntry {
                name: "classic",
                data: b"\
                    \x0a\x0a\0\x0cadult_sounds\x08\0\x0dambient_sound\0\x1dminecraft:ent\
                    ity.wolf.ambient\x08\0\x0bdeath_sound\0\x1bminecraft:entity.wolf.d\
                    eath\x08\0\x0bgrowl_sound\0\x1bminecraft:entity.wolf.growl\x08\0\x0ah\
                    urt_sound\0\x1aminecraft:entity.wolf.hurt\x08\0\x0apant_sound\0\x1ami\
                    necraft:entity.wolf.pant\x08\0\x0astep_sound\0\x1aminecraft:entity.w\
                    olf.step\x08\0\x0bwhine_sound\0\x1bminecraft:entity.wolf.whine\0\
                    \x0a\0\x0bbaby_sounds\x08\0\x0dambient_sound\0\"minecraft:entity.b\
                    aby_wolf.ambient\x08\0\x0bdeath_sound\0 minecraft:entity.baby_wolf.d\
                    eath\x08\0\x0bgrowl_sound\0 minecraft:entity.baby_wolf.growl\x08\0\x0ah\
                    urt_sound\0\x1fminecraft:entity.baby_wolf.hurt\x08\0\x0apant_sou\
                    nd\0\x1fminecraft:entity.baby_wolf.pant\x08\0\x0astep_sound\0\x1fminec\
                    raft:entity.baby_wolf.step\x08\0\x0bwhine_sound\0 minecraft:entity.b\
                    aby_wolf.whine\0\0",
            },
            StaticRegistryEntry {
                name: "cute",
                data: b"\
                    \x0a\x0a\0\x0cadult_sounds\x08\0\x0dambient_sound\0\"minecraft:ent\
                    ity.wolf_cute.ambient\x08\0\x0bdeath_sound\0 minecraft:entity.wolf_cute.\
                    death\x08\0\x0bgrowl_sound\0 minecraft:entity.wolf_cute.growl\x08\0\x0ah\
                    urt_sound\0\x1fminecraft:entity.wolf_cute.hurt\x08\0\x0apant_sou\
                    nd\0\x1fminecraft:entity.wolf_cute.pant\x08\0\x0astep_sound\0\x1ami\
                    necraft:entity.wolf.step\x08\0\x0bwhine_sound\0 minecraft:entity.w\
                    olf_cute.whine\0\x0a\0\x0bbaby_sounds\x08\0\x0dambient_sound\0\"mi\
                    necraft:entity.baby_wolf.ambient\x08\0\x0bdeath_sound\0 minecraf\
                    t:entity.baby_wolf.death\x08\0\x0bgrowl_sound\0 minecraft:entity.b\
                    aby_wolf.growl\x08\0\x0ahurt_sound\0\x1fminecraft:entity.baby_wolf.h\
                    urt\x08\0\x0apant_sound\0\x1fminecraft:entity.baby_wolf.pant\x08\0\x0astep\
                    _sound\0\x1fminecraft:entity.baby_wolf.step\x08\0\x0bwhine_sound\0\
                    \x20minecraft:entity.baby_wolf.whine\0\0",
            },
            StaticRegistryEntry {
                name: "grumpy",
                data: b"\
                    \x0a\x0a\0\x0cadult_sounds\x08\0\x0dambient_sound\0$minecraft:ent\
                    ity.wolf_grumpy.ambient\x08\0\x0bdeath_sound\0\"minecraft:entity.w\
                    olf_grumpy.death\x08\0\x0bgrowl_sound\0\"minecraft:entity.wolf_grumpy\
                    .growl\x08\0\x0ahurt_sound\0!minecraft:entity.wolf_grumpy.hurt\x08\0\x0apant_so\
                    und\0!minecraft:entity.wolf_grumpy.pant\x08\0\x0astep_sound\0\x1ami\
                    necraft:entity.wolf.step\x08\0\x0bwhine_sound\0\"minecraft:entity.w\
                    olf_grumpy.whine\0\x0a\0\x0bbaby_sounds\x08\0\x0dambient_sound\0\
                    \"minecraft:entity.baby_wolf.ambient\x08\0\x0bdeath_sound\0 minec\
                    raft:entity.baby_wolf.death\x08\0\x0bgrowl_sound\0 minecraft:ent\
                    ity.baby_wolf.growl\x08\0\x0ahurt_sound\0\x1fminecraft:entity.ba\
                    by_wolf.hurt\x08\0\x0apant_sound\0\x1fminecraft:entity.baby_wolf.p\
                    ant\x08\0\x0astep_sound\0\x1fminecraft:entity.baby_wolf.step\x08\0\x0b\
                    whine_sound\0 minecraft:entity.baby_wolf.whine\0\0",
            },
            StaticRegistryEntry {
                name: "puglin",
                data: b"\
                    \x0a\x0a\0\x0cadult_sounds\x08\0\x0dambient_sound\0$minecraft:ent\
                    ity.wolf_puglin.ambient\x08\0\x0bdeath_sound\0\"minecraft:entity.w\
                    olf_puglin.death\x08\0\x0bgrowl_sound\0\"minecraft:entity.wolf_pu\
                    glin.growl\x08\0\x0ahurt_sound\0!minecraft:entity.wolf_puglin.hurt\x08\0\x0apant_so\
                    und\0!minecraft:entity.wolf_puglin.pant\x08\0\x0astep_sound\0\x1ami\
                    necraft:entity.wolf.step\x08\0\x0bwhine_sound\0\"minecraft:entity.w\
                    olf_puglin.whine\0\x0a\0\x0bbaby_sounds\x08\0\x0dambient_sound\0\
                    \"minecraft:entity.baby_wolf.ambient\x08\0\x0bdeath_sound\0 minec\
                    raft:entity.baby_wolf.death\x08\0\x0bgrowl_sound\0 minecraft:ent\
                    ity.baby_wolf.growl\x08\0\x0ahurt_sound\0\x1fminecraft:entity.ba\
                    by_wolf.hurt\x08\0\x0apant_sound\0\x1fminecraft:entity.baby_wolf.p\
                    ant\x08\0\x0astep_sound\0\x1fminecraft:entity.baby_wolf.step\x08\0\x0b\
                    whine_sound\0 minecraft:entity.baby_wolf.whine\0\0",
            },
            StaticRegistryEntry {
                name: "sad",
                data: b"\
                    \x0a\x0a\0\x0cadult_sounds\x08\0\x0dambient_sound\0!minecraft:ent\
                    ity.wolf_sad.ambient\x08\0\x0bdeath_sound\0\x1fminecraft:entity.w\
                    olf_sad.death\x08\0\x0bgrowl_sound\0\x1fminecraft:entity.wolf_sa\
                    d.growl\x08\0\x0ahurt_sound\0\x1eminecraft:entity.wolf_sad.hurt\x08\0\x0apant_so\
                    und\0\x1eminecraft:entity.wolf_sad.pant\x08\0\x0astep_sound\0\x1ami\
                    necraft:entity.wolf.step\x08\0\x0bwhine_sound\0\x1fminecraft:ent\
                    ity.wolf_sad.whine\0\x0a\0\x0bbaby_sounds\x08\0\x0dambient_sound\0\
                    \"minecraft:entity.baby_wolf.ambient\x08\0\x0bdeath_sound\0 minec\
                    raft:entity.baby_wolf.death\x08\0\x0bgrowl_sound\0 minecraft:ent\
                    ity.baby_wolf.growl\x08\0\x0ahurt_sound\0\x1fminecraft:entity.ba\
                    by_wolf.hurt\x08\0\x0apant_sound\0\x1fminecraft:entity.baby_wolf.p\
                    ant\x08\0\x0astep_sound\0\x1fminecraft:entity.baby_wolf.step\x08\0\x0b\
                    whine_sound\0 minecraft:entity.baby_wolf.whine\0\0",
            },
        ],
    },
    StaticRegistry {
        registry_id: "pig_variant",
        entries: &[
            StaticRegistryEntry {
                name: "cold",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x1dminecraft:entity/pig/pig_cold\x08\0\x0dba\
                    by_asset_id\0\"minecraft:entity/pig/pig_cold_baby\x08\0\x05model\0\x04cold\x09\
                    \0\x10spawn_conditions\x0a\0\0\0\x01\x0a\0\x09condition\x08\0\x06b\
                    iomes\0+#minecraft:spawns_cold_variant_farm_animals\x08\0\x04type\0\x0fmi\
                    necraft:biome\0\x03\0\x08priority\0\0\0\x01\0\0",
            },
            StaticRegistryEntry {
                name: "temperate",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\"minecraft:entity/pig/pig_temperate\x08\0\x0d\
                    baby_asset_id\0'minecraft:entity/pig/pig_temperate_baby\x09\0\x10\
                    spawn_conditions\x0a\0\0\0\x01\x03\0\x08priority\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "warm",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x1dminecraft:entity/pig/pig_warm\x08\0\x0dba\
                    by_asset_id\0\"minecraft:entity/pig/pig_warm_baby\x09\0\x10spawn_c\
                    onditions\x0a\0\0\0\x01\x0a\0\x09condition\x08\0\x06biomes\0+#mi\
                    necraft:spawns_warm_variant_farm_animals\x08\0\x04type\0\x0fminec\
                    raft:biome\0\x03\0\x08priority\0\0\0\x01\0\0",
            },
        ],
    },
    StaticRegistry {
        registry_id: "pig_sound_variant",
        entries: &[
            StaticRegistryEntry {
                name: "big",
                data: b"\
                    \x0a\x0a\0\x0cadult_sounds\x08\0\x0dambient_sound\0 minecraft:ent\
                    ity.pig_big.ambient\x08\0\x0bdeath_sound\0\x1eminecraft:entity.p\
                    ig_big.death\x08\0\x09eat_sound\0\x1cminecraft:entity.pig_big.eat\x08\0\x0ah\
                    urt_sound\0\x1dminecraft:entity.pig_big.hurt\x08\0\x0astep_sound\0\
                    \x19minecraft:entity.pig.step\0\x0a\0\x0bbaby_sounds\x08\0\x0dambie\
                    nt_sound\0!minecraft:entity.baby_pig.ambient\x08\0\x0bdeath_sound\0\
                    \x1fminecraft:entity.baby_pig.death\x08\0\x09eat_sound\0\x1dminec\
                    raft:entity.baby_pig.eat\x08\0\x0ahurt_sound\0\x1eminecraft:entity.b\
                    aby_pig.hurt\x08\0\x0astep_sound\0\x1eminecraft:entity.baby_pig.\
                    step\0\0",
            },
            StaticRegistryEntry {
                name: "classic",
                data: b"\
                    \x0a\x0a\0\x0cadult_sounds\x08\0\x0dambient_sound\0\x1cminecraft:ent\
                    ity.pig.ambient\x08\0\x0bdeath_sound\0\x1aminecraft:entity.pig.dea\
                    th\x08\0\x09eat_sound\0\x18minecraft:entity.pig.eat\x08\0\x0ahurt_so\
                    und\0\x19minecraft:entity.pig.hurt\x08\0\x0astep_sound\0\x19minec\
                    raft:entity.pig.step\0\x0a\0\x0bbaby_sounds\x08\0\x0dambient_sou\
                    nd\0!minecraft:entity.baby_pig.ambient\x08\0\x0bdeath_sound\0\x1fminec\
                    raft:entity.baby_pig.death\x08\0\x09eat_sound\0\x1dminecraft:ent\
                    ity.baby_pig.eat\x08\0\x0ahurt_sound\0\x1eminecraft:entity.baby_\
                    pig.hurt\x08\0\x0astep_sound\0\x1eminecraft:entity.baby_pig.step\
                    \0\0",
            },
            StaticRegistryEntry {
                name: "mini",
                data: b"\
                    \x0a\x0a\0\x0cadult_sounds\x08\0\x0dambient_sound\0!minecraft:ent\
                    ity.pig_mini.ambient\x08\0\x0bdeath_sound\0\x1fminecraft:entity.p\
                    ig_mini.death\x08\0\x09eat_sound\0\x1dminecraft:entity.pig_mini.\
                    eat\x08\0\x0ahurt_sound\0\x1eminecraft:entity.pig_mini.hurt\x08\0\x0astep\
                    _sound\0\x19minecraft:entity.pig.step\0\x0a\0\x0bbaby_sounds\x08\0\
                    \x0dambient_sound\0!minecraft:entity.baby_pig.ambient\x08\0\x0bd\
                    eath_sound\0\x1fminecraft:entity.baby_pig.death\x08\0\x09eat_sou\
                    nd\0\x1dminecraft:entity.baby_pig.eat\x08\0\x0ahurt_sound\0\x1eminec\
                    raft:entity.baby_pig.hurt\x08\0\x0astep_sound\0\x1eminecraft:ent\
                    ity.baby_pig.step\0\0",
            },
        ],
    },
    StaticRegistry {
        registry_id: "frog_variant",
        entries: &[
            StaticRegistryEntry {
                name: "cold",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x1fminecraft:entity/frog/frog_cold\x09\0\x10\
                    spawn_conditions\x0a\0\0\0\x01\x0a\0\x09condition\x08\0\x06biomes\0$#m\
                    inecraft:spawns_cold_variant_frogs\x08\0\x04type\0\x0fminecraft:biome\0\
                    \x03\0\x08priority\0\0\0\x01\0\0",
            },
            StaticRegistryEntry {
                name: "temperate",
                data: b"\
                    \x0a\x08\0\x08asset_id\0$minecraft:entity/frog/frog_temperate\x09\0\x10spawn_c\
                    onditions\x0a\0\0\0\x01\x03\0\x08priority\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "warm",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x1fminecraft:entity/frog/frog_warm\x09\0\
                    \x10spawn_conditions\x0a\0\0\0\x01\x0a\0\x09condition\x08\0\x06b\
                    iomes\0$#minecraft:spawns_warm_variant_frogs\x08\0\x04type\0\x0fmi\
                    necraft:biome\0\x03\0\x08priority\0\0\0\x01\0\0",
            },
        ],
    },
    StaticRegistry {
        registry_id: "cat_variant",
        entries: &[
            StaticRegistryEntry {
                name: "all_black",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\"minecraft:entity/cat/cat_all_black\x08\0\x0dba\
                    by_asset_id\0'minecraft:entity/cat/cat_all_black_baby\x09\0\x10spawn_c\
                    onditions\x0a\0\0\0\x02\x0a\0\x09condition\x08\0\x0astructures\0\x1e#minec\
                    raft:cats_spawn_as_black\x08\0\x04type\0\x13minecraft:structure\0\x03\
                    \0\x08priority\0\0\0\x01\0\x0a\0\x09condition\x0a\0\x05range\x06\0\x03min?\
                    \xec\xcc\xcc\xcc\xcc\xcc\xcd\0\x08\0\x04type\0\x19minecraft:moon_b\
                    rightness\0\x03\0\x08priority\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "black",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x1eminecraft:entity/cat/cat_black\x08\0\x0dba\
                    by_asset_id\0#minecraft:entity/cat/cat_black_baby\x09\0\x10spawn_c\
                    onditions\x0a\0\0\0\x01\x03\0\x08priority\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "british_shorthair",
                data: b"\
                    \x0a\x08\0\x08asset_id\0*minecraft:entity/cat/cat_british_shorthai\
                    r\x08\0\x0dbaby_asset_id\0/minecraft:entity/cat/cat_british_shorthai\
                    r_baby\x09\0\x10spawn_conditions\x0a\0\0\0\x01\x03\0\x08priority\
                    \0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "calico",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x1fminecraft:entity/cat/cat_calico\x08\0\x0dba\
                    by_asset_id\0$minecraft:entity/cat/cat_calico_baby\x09\0\x10spawn_c\
                    onditions\x0a\0\0\0\x01\x03\0\x08priority\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "jellie",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x1fminecraft:entity/cat/cat_jellie\x08\0\x0d\
                    baby_asset_id\0$minecraft:entity/cat/cat_jellie_baby\x09\0\x10spawn_c\
                    onditions\x0a\0\0\0\x01\x03\0\x08priority\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "persian",
                data: b"\
                    \x0a\x08\0\x08asset_id\0 minecraft:entity/cat/cat_persian\x08\0\x0dba\
                    by_asset_id\0%minecraft:entity/cat/cat_persian_baby\x09\0\x10spawn_c\
                    onditions\x0a\0\0\0\x01\x03\0\x08priority\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "ragdoll",
                data: b"\
                    \x0a\x08\0\x08asset_id\0 minecraft:entity/cat/cat_ragdoll\x08\0\x0dba\
                    by_asset_id\0%minecraft:entity/cat/cat_ragdoll_baby\x09\0\x10spawn_c\
                    onditions\x0a\0\0\0\x01\x03\0\x08priority\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "red",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x1cminecraft:entity/cat/cat_red\x08\0\x0dba\
                    by_asset_id\0!minecraft:entity/cat/cat_red_baby\x09\0\x10spawn_c\
                    onditions\x0a\0\0\0\x01\x03\0\x08priority\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "siamese",
                data: b"\
                    \x0a\x08\0\x08asset_id\0 minecraft:entity/cat/cat_siamese\x08\0\x0d\
                    baby_asset_id\0%minecraft:entity/cat/cat_siamese_baby\x09\0\x10spawn_c\
                    onditions\x0a\0\0\0\x01\x03\0\x08priority\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "tabby",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x1eminecraft:entity/cat/cat_tabby\x08\0\x0dba\
                    by_asset_id\0#minecraft:entity/cat/cat_tabby_baby\x09\0\x10spawn_c\
                    onditions\x0a\0\0\0\x01\x03\0\x08priority\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "white",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x1eminecraft:entity/cat/cat_white\x08\0\x0d\
                    baby_asset_id\0#minecraft:entity/cat/cat_white_baby\x09\0\x10spawn_c\
                    onditions\x0a\0\0\0\x01\x03\0\x08priority\0\0\0\0\0\0",
            },
        ],
    },
    StaticRegistry {
        registry_id: "cat_sound_variant",
        entries: &[
            StaticRegistryEntry {
                name: "classic",
                data: b"\
                    \x0a\x0a\0\x0cadult_sounds\x08\0\x0dambient_sound\0\x1cminecraft:ent\
                    ity.cat.ambient\x08\0\x12beg_for_food_sound\0!minecraft:entity.c\
                    at.beg_for_food\x08\0\x0bdeath_sound\0\x1aminecraft:entity.cat.dea\
                    th\x08\0\x09eat_sound\0\x18minecraft:entity.cat.eat\x08\0\x0ahiss\
                    _sound\0\x19minecraft:entity.cat.hiss\x08\0\x0ahurt_sound\0\x19min\
                    ecraft:entity.cat.hurt\x08\0\x0apurr_sound\0\x19minecraft:entity.c\
                    at.purr\x08\0\x0dpurreow_sound\0\x1cminecraft:entity.cat.purreow\
                    \x08\0\x13stray_ambient_sound\0\"minecraft:entity.cat.stray_ambie\
                    nt\0\x0a\0\x0bbaby_sounds\x08\0\x0dambient_sound\0!minecraft:ent\
                    ity.baby_cat.ambient\x08\0\x12beg_for_food_sound\0&minecraft:ent\
                    ity.baby_cat.beg_for_food\x08\0\x0bdeath_sound\0\x1fminecraft:ent\
                    ity.baby_cat.death\x08\0\x09eat_sound\0\x1dminecraft:entity.baby_\
                    cat.eat\x08\0\x0ahiss_sound\0\x1eminecraft:entity.baby_cat.hiss\x08\0\x0ah\
                    urt_sound\0\x1eminecraft:entity.baby_cat.hurt\x08\0\x0apurr_sound\0\
                    \x1eminecraft:entity.baby_cat.purr\x08\0\x0dpurreow_sound\0!minec\
                    raft:entity.baby_cat.purreow\x08\0\x13stray_ambient_sound\0'minec\
                    raft:entity.baby_cat.stray_ambient\0\0",
            },
            StaticRegistryEntry {
                name: "royal",
                data: b"\
                    \x0a\x0a\0\x0cadult_sounds\x08\0\x0dambient_sound\0\"minecraft:ent\
                    ity.cat_royal.ambient\x08\0\x12beg_for_food_sound\0'minecraft:ent\
                    ity.cat_royal.beg_for_food\x08\0\x0bdeath_sound\0 minecraft:entity.c\
                    at_royal.death\x08\0\x09eat_sound\0\x1eminecraft:entity.cat_royal.e\
                    at\x08\0\x0ahiss_sound\0\x1fminecraft:entity.cat_royal.hiss\x08\0\x0ah\
                    urt_sound\0\x1fminecraft:entity.cat_royal.hurt\x08\0\x0apurr_sou\
                    nd\0\x1fminecraft:entity.cat_royal.purr\x08\0\x0dpurreow_sound\0\
                    \"minecraft:entity.cat_royal.purreow\x08\0\x13stray_ambient_sound\0\
                    (minecraft:entity.cat_royal.stray_ambient\0\x0a\0\x0bbaby_sounds\x08\0\
                    \x0dambient_sound\0!minecraft:entity.baby_cat.ambient\x08\0\x12beg_fo\
                    r_food_sound\0&minecraft:entity.baby_cat.beg_for_food\x08\0\x0bd\
                    eath_sound\0\x1fminecraft:entity.baby_cat.death\x08\0\x09eat_sou\
                    nd\0\x1dminecraft:entity.baby_cat.eat\x08\0\x0ahiss_sound\0\x1eminec\
                    raft:entity.baby_cat.hiss\x08\0\x0ahurt_sound\0\x1eminecraft:ent\
                    ity.baby_cat.hurt\x08\0\x0apurr_sound\0\x1eminecraft:entity.baby_\
                    cat.purr\x08\0\x0dpurreow_sound\0!minecraft:entity.baby_cat.purreow\
                    \x08\0\x13stray_ambient_sound\0'minecraft:entity.baby_cat.stray_amb\
                    ient\0\0",
            },
        ],
    },
    StaticRegistry {
        registry_id: "cow_variant",
        entries: &[
            StaticRegistryEntry {
                name: "cold",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x1dminecraft:entity/cow/cow_cold\x08\0\x0dba\
                    by_asset_id\0\"minecraft:entity/cow/cow_cold_baby\x08\0\x05model\0\x04cold\x09\
                    \0\x10spawn_conditions\x0a\0\0\0\x01\x0a\0\x09condition\x08\0\x06b\
                    iomes\0+#minecraft:spawns_cold_variant_farm_animals\x08\0\x04type\0\x0fmi\
                    necraft:biome\0\x03\0\x08priority\0\0\0\x01\0\0",
            },
            StaticRegistryEntry {
                name: "temperate",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\"minecraft:entity/cow/cow_temperate\x08\0\x0d\
                    baby_asset_id\0'minecraft:entity/cow/cow_temperate_baby\x09\0\x10\
                    spawn_conditions\x0a\0\0\0\x01\x03\0\x08priority\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "warm",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x1dminecraft:entity/cow/cow_warm\x08\0\x0dba\
                    by_asset_id\0\"minecraft:entity/cow/cow_warm_baby\x08\0\x05model\0\x04warm\
                    \x09\0\x10spawn_conditions\x0a\0\0\0\x01\x0a\0\x09condition\x08\0\x06b\
                    iomes\0+#minecraft:spawns_warm_variant_farm_animals\x08\0\x04type\0\x0fmi\
                    necraft:biome\0\x03\0\x08priority\0\0\0\x01\0\0",
            },
        ],
    },
    StaticRegistry {
        registry_id: "cow_sound_variant",
        entries: &[
            StaticRegistryEntry {
                name: "classic",
                data: b"\
                    \x0a\x08\0\x0dambient_sound\0\x1cminecraft:entity.cow.ambient\x08\0\x0bd\
                    eath_sound\0\x1aminecraft:entity.cow.death\x08\0\x0ahurt_sound\0\
                    \x19minecraft:entity.cow.hurt\x08\0\x0astep_sound\0\x19minecraft:ent\
                    ity.cow.step\0",
            },
            StaticRegistryEntry {
                name: "moody",
                data: b"\
                    \x0a\x08\0\x0dambient_sound\0\"minecraft:entity.cow_moody.ambient\
                    \x08\0\x0bdeath_sound\0 minecraft:entity.cow_moody.death\x08\0\x0ah\
                    urt_sound\0\x1fminecraft:entity.cow_moody.hurt\x08\0\x0astep_sou\
                    nd\0\x1fminecraft:entity.cow_moody.step\0",
            },
        ],
    },
    StaticRegistry {
        registry_id: "chicken_variant",
        entries: &[
            StaticRegistryEntry {
                name: "cold",
                data: b"\
                    \x0a\x08\0\x08asset_id\0%minecraft:entity/chicken/chicken_cold\x08\
                    \0\x0dbaby_asset_id\0*minecraft:entity/chicken/chicken_cold_baby\x08\0\x05model\0\x04cold\x09\
                    \0\x10spawn_conditions\x0a\0\0\0\x01\x0a\0\x09condition\x08\0\x06b\
                    iomes\0+#minecraft:spawns_cold_variant_farm_animals\x08\0\x04type\0\x0fmi\
                    necraft:biome\0\x03\0\x08priority\0\0\0\x01\0\0",
            },
            StaticRegistryEntry {
                name: "temperate",
                data: b"\
                    \x0a\x08\0\x08asset_id\0*minecraft:entity/chicken/chicken_tempera\
                    te\x08\0\x0dbaby_asset_id\0/minecraft:entity/chicken/chicken_tempera\
                    te_baby\x09\0\x10spawn_conditions\x0a\0\0\0\x01\x03\0\x08priority\
                    \0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "warm",
                data: b"\
                    \x0a\x08\0\x08asset_id\0%minecraft:entity/chicken/chicken_warm\x08\0\
                    \x0dbaby_asset_id\0*minecraft:entity/chicken/chicken_warm_baby\x09\0\x10\
                    spawn_conditions\x0a\0\0\0\x01\x0a\0\x09condition\x08\0\x06biomes\0+#\
                    minecraft:spawns_warm_variant_farm_animals\x08\0\x04type\0\x0fmi\
                    necraft:biome\0\x03\0\x08priority\0\0\0\x01\0\0",
            },
        ],
    },
    StaticRegistry {
        registry_id: "chicken_sound_variant",
        entries: &[
            StaticRegistryEntry {
                name: "classic",
                data: b"\
                    \x0a\x0a\0\x0cadult_sounds\x08\0\x0dambient_sound\0 minecraft:ent\
                    ity.chicken.ambient\x08\0\x0bdeath_sound\0\x1eminecraft:entity.c\
                    hicken.death\x08\0\x0ahurt_sound\0\x1dminecraft:entity.chicken.hurt\x08\0\x0astep\
                    _sound\0\x1dminecraft:entity.chicken.step\0\x0a\0\x0bbaby_sounds\x08\0\
                    \x0dambient_sound\0%minecraft:entity.baby_chicken.ambient\x08\0\x0bd\
                    eath_sound\0#minecraft:entity.baby_chicken.death\x08\0\x0ahurt_so\
                    und\0\"minecraft:entity.baby_chicken.hurt\x08\0\x0astep_sound\0\"mi\
                    necraft:entity.baby_chicken.step\0\0",
            },
            StaticRegistryEntry {
                name: "picky",
                data: b"\
                    \x0a\x0a\0\x0cadult_sounds\x08\0\x0dambient_sound\0&minecraft:ent\
                    ity.chicken_picky.ambient\x08\0\x0bdeath_sound\0$minecraft:entity.c\
                    hicken_picky.death\x08\0\x0ahurt_sound\0#minecraft:entity.chicken_\
                    picky.hurt\x08\0\x0astep_sound\0#minecraft:entity.chicken_picky.step\
                    \0\x0a\0\x0bbaby_sounds\x08\0\x0dambient_sound\0%minecraft:entity.b\
                    aby_chicken.ambient\x08\0\x0bdeath_sound\0#minecraft:entity.baby_\
                    chicken.death\x08\0\x0ahurt_sound\0\"minecraft:entity.baby_chicken.hurt\x08\0\x0astep\
                    _sound\0\"minecraft:entity.baby_chicken.step\0\0",
            },
        ],
    },
    StaticRegistry {
        registry_id: "zombie_nautilus_variant",
        entries: &[
            StaticRegistryEntry {
                name: "temperate",
                data: b"\
                    \x0a\x08\0\x08asset_id\0)minecraft:entity/nautilus/zombie_nautil\
                    us\x09\0\x10spawn_conditions\x0a\0\0\0\x01\x03\0\x08priority\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "warm",
                data: b"\
                    \x0a\x08\0\x08asset_id\0/minecraft:entity/nautilus/zombie_nautil\
                    us_coral\x08\0\x05model\0\x04warm\x09\0\x10spawn_conditions\x0a\0\
                    \0\0\x01\x0a\0\x09condition\x08\0\x06biomes\0/#minecraft:spawns_c\
                    oral_variant_zombie_nautilus\x08\0\x04type\0\x0fminecraft:biome\0\
                    \x03\0\x08priority\0\0\0\x01\0\0",
            },
        ],
    },
    StaticRegistry {
        registry_id: "painting_variant",
        entries: &[
            StaticRegistryEntry {
                name: "alban",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0fminecraft:alban\x0a\0\x06author\x08\0\x05\
                    color\0\x04gray\x08\0\x09translate\0\x1fpainting.minecraft.alban.author\0\
                    \x03\0\x06height\0\0\0\x01\x0a\0\x05title\x08\0\x05color\0\x06yel\
                    low\x08\0\x09translate\0\x1epainting.minecraft.alban.title\0\x03\
                    \0\x05width\0\0\0\x01\0",
            },
            StaticRegistryEntry {
                name: "aztec",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0fminecraft:aztec\x0a\0\x06author\x08\0\x05\
                    color\0\x04gray\x08\0\x09translate\0\x1fpainting.minecraft.aztec\
                    .author\0\x03\0\x06height\0\0\0\x01\x0a\0\x05title\x08\0\x05color\0\
                    \x06yellow\x08\0\x09translate\0\x1epainting.minecraft.aztec.title\0\
                    \x03\0\x05width\0\0\0\x01\0",
            },
            StaticRegistryEntry {
                name: "aztec2",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x10minecraft:aztec2\x0a\0\x06author\x08\
                    \0\x05color\0\x04gray\x08\0\x09translate\0 painting.minecraft.aztec\
                    2.author\0\x03\0\x06height\0\0\0\x01\x0a\0\x05title\x08\0\x05color\0\
                    \x06yellow\x08\0\x09translate\0\x1fpainting.minecraft.aztec2.title\0\
                    \x03\0\x05width\0\0\0\x01\0",
            },
            StaticRegistryEntry {
                name: "backyard",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x12minecraft:backyard\x0a\0\x06author\x08\
                    \0\x05color\0\x04gray\x08\0\x09translate\0\"painting.minecraft.back\
                    yard.author\0\x03\0\x06height\0\0\0\x04\x0a\0\x05title\x08\0\x05\
                    color\0\x06yellow\x08\0\x09translate\0!painting.minecraft.backyard.t\
                    itle\0\x03\0\x05width\0\0\0\x03\0",
            },
            StaticRegistryEntry {
                name: "baroque",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x11minecraft:baroque\x0a\0\x06author\x08\
                    \0\x05color\0\x04gray\x08\0\x09translate\0!painting.minecraft.baro\
                    que.author\0\x03\0\x06height\0\0\0\x02\x0a\0\x05title\x08\0\x05color\0\
                    \x06yellow\x08\0\x09translate\0 painting.minecraft.baroque.title\0\
                    \x03\0\x05width\0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "bomb",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0eminecraft:bomb\x0a\0\x06author\x08\0\x05\
                    color\0\x04gray\x08\0\x09translate\0\x1epainting.minecraft.bomb.author\0\
                    \x03\0\x06height\0\0\0\x01\x0a\0\x05title\x08\0\x05color\0\x06yel\
                    low\x08\0\x09translate\0\x1dpainting.minecraft.bomb.title\0\x03\0\
                    \x05width\0\0\0\x01\0",
            },
            StaticRegistryEntry {
                name: "bouquet",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x11minecraft:bouquet\x0a\0\x06author\x08\
                    \0\x05color\0\x04gray\x08\0\x09translate\0!painting.minecraft.bouquet.a\
                    uthor\0\x03\0\x06height\0\0\0\x03\x0a\0\x05title\x08\0\x05color\0\
                    \x06yellow\x08\0\x09translate\0 painting.minecraft.bouquet.title\0\
                    \x03\0\x05width\0\0\0\x03\0",
            },
            StaticRegistryEntry {
                name: "burning_skull",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x17minecraft:burning_skull\x0a\0\x06author\x08\
                    \0\x05color\0\x04gray\x08\0\x09translate\0'painting.minecraft.burnin\
                    g_skull.author\0\x03\0\x06height\0\0\0\x04\x0a\0\x05title\x08\0\x05\
                    color\0\x06yellow\x08\0\x09translate\0&painting.minecraft.burnin\
                    g_skull.title\0\x03\0\x05width\0\0\0\x04\0",
            },
            StaticRegistryEntry {
                name: "bust",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0eminecraft:bust\x0a\0\x06author\x08\0\x05\
                    color\0\x04gray\x08\0\x09translate\0\x1epainting.minecraft.bust.\
                    author\0\x03\0\x06height\0\0\0\x02\x0a\0\x05title\x08\0\x05color\0\
                    \x06yellow\x08\0\x09translate\0\x1dpainting.minecraft.bust.title\0\
                    \x03\0\x05width\0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "cavebird",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x12minecraft:cavebird\x0a\0\x06author\x08\
                    \0\x05color\0\x04gray\x08\0\x09translate\0\"painting.minecraft.cav\
                    ebird.author\0\x03\0\x06height\0\0\0\x03\x0a\0\x05title\x08\0\x05\
                    color\0\x06yellow\x08\0\x09translate\0!painting.minecraft.cavebir\
                    d.title\0\x03\0\x05width\0\0\0\x03\0",
            },
            StaticRegistryEntry {
                name: "changing",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x12minecraft:changing\x0a\0\x06author\x08\
                    \0\x05color\0\x04gray\x08\0\x09translate\0\"painting.minecraft.chan\
                    ging.author\0\x03\0\x06height\0\0\0\x02\x0a\0\x05title\x08\0\x05\
                    color\0\x06yellow\x08\0\x09translate\0!painting.minecraft.changing.title\0\
                    \x03\0\x05width\0\0\0\x04\0",
            },
            StaticRegistryEntry {
                name: "cotan",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0fminecraft:cotan\x0a\0\x06author\x08\0\x05\
                    color\0\x04gray\x08\0\x09translate\0\x1fpainting.minecraft.cotan.author\0\
                    \x03\0\x06height\0\0\0\x03\x0a\0\x05title\x08\0\x05color\0\x06yel\
                    low\x08\0\x09translate\0\x1epainting.minecraft.cotan.title\0\x03\
                    \0\x05width\0\0\0\x03\0",
            },
            StaticRegistryEntry {
                name: "courbet",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x11minecraft:courbet\x0a\0\x06author\x08\
                    \0\x05color\0\x04gray\x08\0\x09translate\0!painting.minecraft.cour\
                    bet.author\0\x03\0\x06height\0\0\0\x01\x0a\0\x05title\x08\0\x05color\0\
                    \x06yellow\x08\0\x09translate\0 painting.minecraft.courbet.title\0\
                    \x03\0\x05width\0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "creebet",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x11minecraft:creebet\x0a\0\x06author\x08\
                    \0\x05color\0\x04gray\x08\0\x09translate\0!painting.minecraft.creebet\
                    .author\0\x03\0\x06height\0\0\0\x01\x0a\0\x05title\x08\0\x05color\0\
                    \x06yellow\x08\0\x09translate\0 painting.minecraft.creebet.title\0\
                    \x03\0\x05width\0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "dennis",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x10minecraft:dennis\x0a\0\x06author\x08\
                    \0\x05color\0\x04gray\x08\0\x09translate\0 painting.minecraft.den\
                    nis.author\0\x03\0\x06height\0\0\0\x03\x0a\0\x05title\x08\0\x05color\0\
                    \x06yellow\x08\0\x09translate\0\x1fpainting.minecraft.dennis.title\0\
                    \x03\0\x05width\0\0\0\x03\0",
            },
            StaticRegistryEntry {
                name: "donkey_kong",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x15minecraft:donkey_kong\x0a\0\x06author\x08\
                    \0\x05color\0\x04gray\x08\0\x09translate\0%painting.minecraft.donke\
                    y_kong.author\0\x03\0\x06height\0\0\0\x03\x0a\0\x05title\x08\0\x05\
                    color\0\x06yellow\x08\0\x09translate\0$painting.minecraft.donkey_\
                    kong.title\0\x03\0\x05width\0\0\0\x04\0",
            },
            StaticRegistryEntry {
                name: "earth",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0fminecraft:earth\x03\0\x06height\0\0\0\x02\x0a\0\x05title\x08\
                    \0\x05color\0\x06yellow\x08\0\x09translate\0\x1epainting.minecraf\
                    t.earth.title\0\x03\0\x05width\0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "endboss",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x11minecraft:endboss\x0a\0\x06author\x08\
                    \0\x05color\0\x04gray\x08\0\x09translate\0!painting.minecraft.endbo\
                    ss.author\0\x03\0\x06height\0\0\0\x03\x0a\0\x05title\x08\0\x05color\0\
                    \x06yellow\x08\0\x09translate\0 painting.minecraft.endboss.title\0\
                    \x03\0\x05width\0\0\0\x03\0",
            },
            StaticRegistryEntry {
                name: "fern",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0eminecraft:fern\x0a\0\x06author\x08\0\x05\
                    color\0\x04gray\x08\0\x09translate\0\x1epainting.minecraft.fern.author\0\
                    \x03\0\x06height\0\0\0\x03\x0a\0\x05title\x08\0\x05color\0\x06yel\
                    low\x08\0\x09translate\0\x1dpainting.minecraft.fern.title\0\x03\0\
                    \x05width\0\0\0\x03\0",
            },
            StaticRegistryEntry {
                name: "fighters",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x12minecraft:fighters\x0a\0\x06author\x08\
                    \0\x05color\0\x04gray\x08\0\x09translate\0\"painting.minecraft.fight\
                    ers.author\0\x03\0\x06height\0\0\0\x02\x0a\0\x05title\x08\0\x05color\0\
                    \x06yellow\x08\0\x09translate\0!painting.minecraft.fighters.title\0\
                    \x03\0\x05width\0\0\0\x04\0",
            },
            StaticRegistryEntry {
                name: "finding",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x11minecraft:finding\x0a\0\x06author\x08\
                    \0\x05color\0\x04gray\x08\0\x09translate\0!painting.minecraft.findi\
                    ng.author\0\x03\0\x06height\0\0\0\x02\x0a\0\x05title\x08\0\x05color\0\
                    \x06yellow\x08\0\x09translate\0 painting.minecraft.finding.title\0\
                    \x03\0\x05width\0\0\0\x04\0",
            },
            StaticRegistryEntry {
                name: "fire",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0eminecraft:fire\x03\0\x06height\0\0\0\x02\x0a\0\x05title\x08\
                    \0\x05color\0\x06yellow\x08\0\x09translate\0\x1dpainting.minecraf\
                    t.fire.title\0\x03\0\x05width\0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "graham",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x10minecraft:graham\x0a\0\x06author\x08\
                    \0\x05color\0\x04gray\x08\0\x09translate\0 painting.minecraft.gr\
                    aham.author\0\x03\0\x06height\0\0\0\x02\x0a\0\x05title\x08\0\x05\
                    color\0\x06yellow\x08\0\x09translate\0\x1fpainting.minecraft.graham.t\
                    itle\0\x03\0\x05width\0\0\0\x01\0",
            },
            StaticRegistryEntry {
                name: "humble",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x10minecraft:humble\x0a\0\x06author\x08\
                    \0\x05color\0\x04gray\x08\0\x09translate\0 painting.minecraft.humble.a\
                    uthor\0\x03\0\x06height\0\0\0\x02\x0a\0\x05title\x08\0\x05color\0\
                    \x06yellow\x08\0\x09translate\0\x1fpainting.minecraft.humble.title\0\
                    \x03\0\x05width\0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "kebab",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0fminecraft:kebab\x0a\0\x06author\x08\0\x05\
                    color\0\x04gray\x08\0\x09translate\0\x1fpainting.minecraft.kebab.\
                    author\0\x03\0\x06height\0\0\0\x01\x0a\0\x05title\x08\0\x05color\0\
                    \x06yellow\x08\0\x09translate\0\x1epainting.minecraft.kebab.title\0\
                    \x03\0\x05width\0\0\0\x01\0",
            },
            StaticRegistryEntry {
                name: "lowmist",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x11minecraft:lowmist\x0a\0\x06author\x08\
                    \0\x05color\0\x04gray\x08\0\x09translate\0!painting.minecraft.lo\
                    wmist.author\0\x03\0\x06height\0\0\0\x02\x0a\0\x05title\x08\0\x05\
                    color\0\x06yellow\x08\0\x09translate\0 painting.minecraft.lowmist\
                    .title\0\x03\0\x05width\0\0\0\x04\0",
            },
            StaticRegistryEntry {
                name: "match",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0fminecraft:match\x0a\0\x06author\x08\0\x05\
                    color\0\x04gray\x08\0\x09translate\0\x1fpainting.minecraft.match.a\
                    uthor\0\x03\0\x06height\0\0\0\x02\x0a\0\x05title\x08\0\x05color\0\
                    \x06yellow\x08\0\x09translate\0\x1epainting.minecraft.match.title\0\
                    \x03\0\x05width\0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "meditative",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x14minecraft:meditative\x0a\0\x06author\x08\
                    \0\x05color\0\x04gray\x08\0\x09translate\0$painting.minecraft.medita\
                    tive.author\0\x03\0\x06height\0\0\0\x01\x0a\0\x05title\x08\0\x05\
                    color\0\x06yellow\x08\0\x09translate\0#painting.minecraft.medita\
                    tive.title\0\x03\0\x05width\0\0\0\x01\0",
            },
            StaticRegistryEntry {
                name: "orb",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0dminecraft:orb\x0a\0\x06author\x08\0\x05\
                    color\0\x04gray\x08\0\x09translate\0\x1dpainting.minecraft.orb.author\0\
                    \x03\0\x06height\0\0\0\x04\x0a\0\x05title\x08\0\x05color\0\x06yel\
                    low\x08\0\x09translate\0\x1cpainting.minecraft.orb.title\0\x03\0\
                    \x05width\0\0\0\x04\0",
            },
            StaticRegistryEntry {
                name: "owlemons",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x12minecraft:owlemons\x0a\0\x06author\x08\
                    \0\x05color\0\x04gray\x08\0\x09translate\0\"painting.minecraft.ow\
                    lemons.author\0\x03\0\x06height\0\0\0\x03\x0a\0\x05title\x08\0\x05\
                    color\0\x06yellow\x08\0\x09translate\0!painting.minecraft.owlemo\
                    ns.title\0\x03\0\x05width\0\0\0\x03\0",
            },
            StaticRegistryEntry {
                name: "passage",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x11minecraft:passage\x0a\0\x06author\x08\
                    \0\x05color\0\x04gray\x08\0\x09translate\0!painting.minecraft.pass\
                    age.author\0\x03\0\x06height\0\0\0\x02\x0a\0\x05title\x08\0\x05color\0\
                    \x06yellow\x08\0\x09translate\0 painting.minecraft.passage.title\0\
                    \x03\0\x05width\0\0\0\x04\0",
            },
            StaticRegistryEntry {
                name: "pigscene",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x12minecraft:pigscene\x0a\0\x06author\x08\
                    \0\x05color\0\x04gray\x08\0\x09translate\0\"painting.minecraft.pigscene\
                    .author\0\x03\0\x06height\0\0\0\x04\x0a\0\x05title\x08\0\x05color\0\
                    \x06yellow\x08\0\x09translate\0!painting.minecraft.pigscene.title\0\
                    \x03\0\x05width\0\0\0\x04\0",
            },
            StaticRegistryEntry {
                name: "plant",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0fminecraft:plant\x0a\0\x06author\x08\0\x05\
                    color\0\x04gray\x08\0\x09translate\0\x1fpainting.minecraft.plant\
                    .author\0\x03\0\x06height\0\0\0\x01\x0a\0\x05title\x08\0\x05color\0\
                    \x06yellow\x08\0\x09translate\0\x1epainting.minecraft.plant.title\0\
                    \x03\0\x05width\0\0\0\x01\0",
            },
            StaticRegistryEntry {
                name: "pointer",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x11minecraft:pointer\x0a\0\x06author\x08\
                    \0\x05color\0\x04gray\x08\0\x09translate\0!painting.minecraft.poin\
                    ter.author\0\x03\0\x06height\0\0\0\x04\x0a\0\x05title\x08\0\x05color\0\
                    \x06yellow\x08\0\x09translate\0 painting.minecraft.pointer.title\0\
                    \x03\0\x05width\0\0\0\x04\0",
            },
            StaticRegistryEntry {
                name: "pond",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0eminecraft:pond\x0a\0\x06author\x08\0\x05\
                    color\0\x04gray\x08\0\x09translate\0\x1epainting.minecraft.pond.author\0\
                    \x03\0\x06height\0\0\0\x04\x0a\0\x05title\x08\0\x05color\0\x06yel\
                    low\x08\0\x09translate\0\x1dpainting.minecraft.pond.title\0\x03\0\
                    \x05width\0\0\0\x03\0",
            },
            StaticRegistryEntry {
                name: "pool",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0eminecraft:pool\x0a\0\x06author\x08\0\x05\
                    color\0\x04gray\x08\0\x09translate\0\x1epainting.minecraft.pool.a\
                    uthor\0\x03\0\x06height\0\0\0\x01\x0a\0\x05title\x08\0\x05color\0\
                    \x06yellow\x08\0\x09translate\0\x1dpainting.minecraft.pool.title\0\
                    \x03\0\x05width\0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "prairie_ride",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x16minecraft:prairie_ride\x0a\0\x06author\x08\
                    \0\x05color\0\x04gray\x08\0\x09translate\0&painting.minecraft.pra\
                    irie_ride.author\0\x03\0\x06height\0\0\0\x02\x0a\0\x05title\x08\0\x05\
                    color\0\x06yellow\x08\0\x09translate\0%painting.minecraft.prairie_ri\
                    de.title\0\x03\0\x05width\0\0\0\x01\0",
            },
            StaticRegistryEntry {
                name: "sea",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0dminecraft:sea\x0a\0\x06author\x08\0\x05\
                    color\0\x04gray\x08\0\x09translate\0\x1dpainting.minecraft.sea.au\
                    thor\0\x03\0\x06height\0\0\0\x01\x0a\0\x05title\x08\0\x05color\0\
                    \x06yellow\x08\0\x09translate\0\x1cpainting.minecraft.sea.title\0\
                    \x03\0\x05width\0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "skeleton",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x12minecraft:skeleton\x0a\0\x06author\x08\
                    \0\x05color\0\x04gray\x08\0\x09translate\0\"painting.minecraft.sk\
                    eleton.author\0\x03\0\x06height\0\0\0\x03\x0a\0\x05title\x08\0\x05\
                    color\0\x06yellow\x08\0\x09translate\0!painting.minecraft.skeleton.t\
                    itle\0\x03\0\x05width\0\0\0\x04\0",
            },
            StaticRegistryEntry {
                name: "skull_and_roses",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x19minecraft:skull_and_roses\x0a\0\x06author\x08\
                    \0\x05color\0\x04gray\x08\0\x09translate\0)painting.minecraft.sk\
                    ull_and_roses.author\0\x03\0\x06height\0\0\0\x02\x0a\0\x05title\x08\
                    \0\x05color\0\x06yellow\x08\0\x09translate\0(painting.minecraft.sk\
                    ull_and_roses.title\0\x03\0\x05width\0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "stage",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0fminecraft:stage\x0a\0\x06author\x08\0\x05\
                    color\0\x04gray\x08\0\x09translate\0\x1fpainting.minecraft.stage.author\0\
                    \x03\0\x06height\0\0\0\x02\x0a\0\x05title\x08\0\x05color\0\x06yel\
                    low\x08\0\x09translate\0\x1epainting.minecraft.stage.title\0\x03\
                    \0\x05width\0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "sunflowers",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x14minecraft:sunflowers\x0a\0\x06author\x08\
                    \0\x05color\0\x04gray\x08\0\x09translate\0$painting.minecraft.sunflow\
                    ers.author\0\x03\0\x06height\0\0\0\x03\x0a\0\x05title\x08\0\x05color\0\
                    \x06yellow\x08\0\x09translate\0#painting.minecraft.sunflowers.title\0\
                    \x03\0\x05width\0\0\0\x03\0",
            },
            StaticRegistryEntry {
                name: "sunset",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x10minecraft:sunset\x0a\0\x06author\x08\
                    \0\x05color\0\x04gray\x08\0\x09translate\0 painting.minecraft.sunset\
                    .author\0\x03\0\x06height\0\0\0\x01\x0a\0\x05title\x08\0\x05color\0\
                    \x06yellow\x08\0\x09translate\0\x1fpainting.minecraft.sunset.title\0\
                    \x03\0\x05width\0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "tides",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0fminecraft:tides\x0a\0\x06author\x08\0\x05\
                    color\0\x04gray\x08\0\x09translate\0\x1fpainting.minecraft.tides.a\
                    uthor\0\x03\0\x06height\0\0\0\x03\x0a\0\x05title\x08\0\x05color\0\
                    \x06yellow\x08\0\x09translate\0\x1epainting.minecraft.tides.title\0\
                    \x03\0\x05width\0\0\0\x03\0",
            },
            StaticRegistryEntry {
                name: "unpacked",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x12minecraft:unpacked\x0a\0\x06author\x08\
                    \0\x05color\0\x04gray\x08\0\x09translate\0\"painting.minecraft.unpacke\
                    d.author\0\x03\0\x06height\0\0\0\x04\x0a\0\x05title\x08\0\x05color\0\
                    \x06yellow\x08\0\x09translate\0!painting.minecraft.unpacked.title\0\
                    \x03\0\x05width\0\0\0\x04\0",
            },
            StaticRegistryEntry {
                name: "void",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0eminecraft:void\x0a\0\x06author\x08\0\x05\
                    color\0\x04gray\x08\0\x09translate\0\x1epainting.minecraft.void.\
                    author\0\x03\0\x06height\0\0\0\x02\x0a\0\x05title\x08\0\x05color\0\
                    \x06yellow\x08\0\x09translate\0\x1dpainting.minecraft.void.title\0\
                    \x03\0\x05width\0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "wanderer",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x12minecraft:wanderer\x0a\0\x06author\x08\
                    \0\x05color\0\x04gray\x08\0\x09translate\0\"painting.minecraft.wan\
                    derer.author\0\x03\0\x06height\0\0\0\x02\x0a\0\x05title\x08\0\x05\
                    color\0\x06yellow\x08\0\x09translate\0!painting.minecraft.wanderer.\
                    title\0\x03\0\x05width\0\0\0\x01\0",
            },
            StaticRegistryEntry {
                name: "wasteland",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x13minecraft:wasteland\x0a\0\x06author\x08\
                    \0\x05color\0\x04gray\x08\0\x09translate\0#painting.minecraft.was\
                    teland.author\0\x03\0\x06height\0\0\0\x01\x0a\0\x05title\x08\0\x05\
                    color\0\x06yellow\x08\0\x09translate\0\"painting.minecraft.wastel\
                    and.title\0\x03\0\x05width\0\0\0\x01\0",
            },
            StaticRegistryEntry {
                name: "water",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0fminecraft:water\x03\0\x06height\0\0\0\x02\x0a\0\x05title\x08\
                    \0\x05color\0\x06yellow\x08\0\x09translate\0\x1epainting.minecraf\
                    t.water.title\0\x03\0\x05width\0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "wind",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0eminecraft:wind\x03\0\x06height\0\0\0\x02\x0a\0\x05title\x08\
                    \0\x05color\0\x06yellow\x08\0\x09translate\0\x1dpainting.minecraf\
                    t.wind.title\0\x03\0\x05width\0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "wither",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x10minecraft:wither\x03\0\x06height\0\0\0\x02\x0a\0\x05title\x08\
                    \0\x05color\0\x06yellow\x08\0\x09translate\0\x1fpainting.minecraf\
                    t.wither.title\0\x03\0\x05width\0\0\0\x02\0",
            },
        ],
    },
    StaticRegistry {
        registry_id: "dimension_type",
        entries: &[
            StaticRegistryEntry {
                name: "overworld",
                data: b"\
                    \x0a\x06\0\x0dambient_light\0\0\0\0\0\0\0\0\x0a\0\x0aattributes\x0a\0\
                    \x1eminecraft:audio/ambient_sounds\x0a\0\x04mood\x03\0\x13block_se\
                    arch_extent\0\0\0\x08\x06\0\x06offset@\0\0\0\0\0\0\0\x08\0\x05sound\0\
                    \x16minecraft:ambient.cave\x03\0\x0atick_delay\0\0\x17p\0\0\x0a\0 minec\
                    raft:audio/background_music\x0a\0\x08creative\x03\0\x09max_delay\
                    \0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\x05sound\0\x18minecraf\
                    t:music.creative\0\x0a\0\x07default\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_d\
                    elay\0\0.\xe0\x08\0\x05sound\0\x14minecraft:music.game\0\0\x0a\0\x1bminec\
                    raft:gameplay/bed_rule\x08\0\x0dcan_set_spawn\0\x06always\x08\0\x09ca\
                    n_sleep\0\x09when_dark\x0a\0\x0derror_message\x08\0\x09translate\0\x1cbl\
                    ock.minecraft.bed.no_sleep\0\0\x01\0.minecraft:gameplay/nether_por\
                    tal_spawns_piglin\x01\x01\0'minecraft:gameplay/respawn_anchor_works\0\x0a\0!min\
                    ecraft:gameplay/straw_bed_rule\x08\0\x0dcan_set_spawn\0\x05never\x08\0\
                    \x09can_sleep\0\x09when_dark\x01\0\x10destroy_on_leave\x01\x0a\0\
                    \x0derror_message\x08\0\x09translate\0\x1cblock.minecraft.bed.no_sle\
                    ep\0\0\x08\0$minecraft:visual/ambient_light_color\0\x07#0a0a0a\x08\0\x1c\
                    minecraft:visual/cloud_color\0\x09#ccffffff\x06\0\x1dminecraft:vis\
                    ual/cloud_height@h\x0a\x8f\\(\xf5\xc3\x08\0\x1aminecraft:visual/f\
                    og_color\0\x07#c0d8ff\x01\0!minecraft:visual/has_sky_occluder\x01\x08\0\x1a\
                    minecraft:visual/sky_color\0\x07#78a7ff\0\x06\0\x10coordinate_scal\
                    e?\xf0\0\0\0\0\0\0\x08\0\x0ddefault_clock\0\x13minecraft:overworld\x01\0\x0b\
                    has_ceiling\0\x01\0\x16has_ender_dragon_fight\0\x01\0\x0chas_skylig\
                    ht\x01\x03\0\x06height\0\0\x01\x80\x08\0\x0ainfiniburn\0\x1f#minec\
                    raft:infiniburn_overworld\x03\0\x0elogical_height\0\0\x01\x80\x03\
                    \0\x05min_y\xff\xff\xff\xc0\x03\0\x1fmonster_spawn_block_light_limit\
                    \0\0\0\0\x0a\0\x19monster_spawn_light_level\x03\0\x0dmax_inclusive\0\0\0\x07\x03\0\
                    \x0dmin_inclusive\0\0\0\0\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x09timelines\0\x17#minecraft:in_overworld\0",
            },
            StaticRegistryEntry {
                name: "overworld_caves",
                data: b"\
                    \x0a\x06\0\x0dambient_light\0\0\0\0\0\0\0\0\x0a\0\x0aattributes\x0a\0\
                    \x1eminecraft:audio/ambient_sounds\x0a\0\x04mood\x03\0\x13block_se\
                    arch_extent\0\0\0\x08\x06\0\x06offset@\0\0\0\0\0\0\0\x08\0\x05sound\0\
                    \x16minecraft:ambient.cave\x03\0\x0atick_delay\0\0\x17p\0\0\x0a\0 minec\
                    raft:audio/background_music\x0a\0\x08creative\x03\0\x09max_delay\
                    \0\0]\xc0\x03\0\x09min_delay\0\0.\xe0\x08\0\x05sound\0\x18minecraf\
                    t:music.creative\0\x0a\0\x07default\x03\0\x09max_delay\0\0]\xc0\x03\0\x09min_d\
                    elay\0\0.\xe0\x08\0\x05sound\0\x14minecraft:music.game\0\0\x0a\0\x1bminec\
                    raft:gameplay/bed_rule\x08\0\x0dcan_set_spawn\0\x06always\x08\0\x09ca\
                    n_sleep\0\x09when_dark\x0a\0\x0derror_message\x08\0\x09translate\0\x1cbl\
                    ock.minecraft.bed.no_sleep\0\0\x01\0.minecraft:gameplay/nether_por\
                    tal_spawns_piglin\x01\x01\0'minecraft:gameplay/respawn_anchor_works\0\x0a\0!min\
                    ecraft:gameplay/straw_bed_rule\x08\0\x0dcan_set_spawn\0\x05never\x08\0\
                    \x09can_sleep\0\x09when_dark\x01\0\x10destroy_on_leave\x01\x0a\0\
                    \x0derror_message\x08\0\x09translate\0\x1cblock.minecraft.bed.no_sle\
                    ep\0\0\x08\0$minecraft:visual/ambient_light_color\0\x07#0a0a0a\x08\0\x1c\
                    minecraft:visual/cloud_color\0\x09#ccffffff\x06\0\x1dminecraft:vis\
                    ual/cloud_height@h\x0a\x8f\\(\xf5\xc3\x08\0\x1aminecraft:visual/f\
                    og_color\0\x07#c0d8ff\x01\0!minecraft:visual/has_sky_occluder\x01\x08\0\x1a\
                    minecraft:visual/sky_color\0\x07#78a7ff\0\x06\0\x10coordinate_scal\
                    e?\xf0\0\0\0\0\0\0\x08\0\x0ddefault_clock\0\x13minecraft:overworld\x01\0\x0b\
                    has_ceiling\x01\x01\0\x16has_ender_dragon_fight\0\x01\0\x0chas_skylig\
                    ht\x01\x03\0\x06height\0\0\x01\x80\x08\0\x0ainfiniburn\0\x1f#minec\
                    raft:infiniburn_overworld\x03\0\x0elogical_height\0\0\x01\x80\x03\
                    \0\x05min_y\xff\xff\xff\xc0\x03\0\x1fmonster_spawn_block_light_limit\
                    \0\0\0\0\x0a\0\x19monster_spawn_light_level\x03\0\x0dmax_inclusive\0\0\0\x07\x03\0\
                    \x0dmin_inclusive\0\0\0\0\x08\0\x04type\0\x11minecraft:uniform\0\
                    \x08\0\x09timelines\0\x17#minecraft:in_overworld\0",
            },
            StaticRegistryEntry {
                name: "the_end",
                data: b"\
                    \x0a\x06\0\x0dambient_light?\xd0\0\0\0\0\0\0\x0a\0\x0aattributes\x0a\0\
                    \x1eminecraft:audio/ambient_sounds\x0a\0\x04mood\x03\0\x13block_se\
                    arch_extent\0\0\0\x08\x06\0\x06offset@\0\0\0\0\0\0\0\x08\0\x05sound\0\
                    \x16minecraft:ambient.cave\x03\0\x0atick_delay\0\0\x17p\0\0\x0a\0 minec\
                    raft:audio/background_music\x0a\0\x07default\x03\0\x09max_delay\0\0]\
                    \xc0\x03\0\x09min_delay\0\0\x17p\x01\0\x15replace_current_music\x01\
                    \x08\0\x05sound\0\x13minecraft:music.end\0\0\x0a\0\x1bminecraft:gameplay/be\
                    d_rule\x08\0\x0dcan_set_spawn\0\x05never\x08\0\x09can_sleep\0\x05ne\
                    ver\x01\0\x0edestroy_on_use\x01\0\x01\0'minecraft:gameplay/respa\
                    wn_anchor_works\0\x0a\0!minecraft:gameplay/straw_bed_rule\x08\0\x0d\
                    can_set_spawn\0\x05never\x08\0\x09can_sleep\0\x05never\x01\0\x0ed\
                    estroy_on_use\x01\0\x08\0$minecraft:visual/ambient_light_color\0\
                    \x07#3f473f\x08\0\x1aminecraft:visual/fog_color\0\x07#181318\x08\0\x1ami\
                    necraft:visual/sky_color\0\x07#000000\x08\0 minecraft:visual/sky_light\
                    _color\0\x07#ac60cd\x06\0!minecraft:visual/sky_light_factor\0\0\0\0\0\0\0\0\0\x06\0\x10coor\
                    dinate_scale?\xf0\0\0\0\0\0\0\x08\0\x0ddefault_clock\0\x11minecraf\
                    t:the_end\x01\0\x0bhas_ceiling\0\x01\0\x16has_ender_dragon_fight\
                    \x01\x01\0\x0ehas_fixed_time\x01\x01\0\x0chas_skylight\x01\x03\0\x06he\
                    ight\0\0\x01\0\x08\0\x0ainfiniburn\0\x19#minecraft:infiniburn_end\x03\0\x0elogica\
                    l_height\0\0\x01\0\x03\0\x05min_y\0\0\0\0\x03\0\x1fmonster_spawn_b\
                    lock_light_limit\0\0\0\0\x03\0\x19monster_spawn_light_level\0\0\0\x0f\x08\0\x06s\
                    kybox\0\x03end\x08\0\x09timelines\0\x11#minecraft:in_end\0",
            },
            StaticRegistryEntry {
                name: "the_nether",
                data: b"\
                    \x0a\x06\0\x0dambient_light?\xb9\x99\x99\x99\x99\x99\x9a\x0a\0\x0aattr\
                    ibutes\x0a\0\x1bminecraft:gameplay/bed_rule\x08\0\x0dcan_set_spawn\0\
                    \x05never\x08\0\x09can_sleep\0\x05never\x01\0\x0edestroy_on_use\x01\0\x01\0\
                    !minecraft:gameplay/can_start_raid\0\x01\0\x1cminecraft:gameplay/fast\
                    _lava\x01\x01\0\"minecraft:gameplay/piglins_zombify\0\x01\0'minec\
                    raft:gameplay/respawn_anchor_works\x01\x06\0\"minecraft:gameplay/sky_light\
                    _level@\x10\0\0\0\0\0\0\x01\0#minecraft:gameplay/snow_golem_melts\x01\x0a\0\
                    !minecraft:gameplay/straw_bed_rule\x08\0\x0dcan_set_spawn\0\x05ne\
                    ver\x08\0\x09can_sleep\0\x05never\x01\0\x0edestroy_on_use\x01\0\x01\0\
                    #minecraft:gameplay/water_evaporates\x01\x08\0$minecraft:visual/a\
                    mbient_light_color\0\x07#302821\x0a\0+minecraft:visual/default_d\
                    ripstone_particle\x08\0\x04type\0!minecraft:dripping_dripstone_l\
                    ava\0\x06\0!minecraft:visual/fog_end_distance@X\0\0\0\0\0\0\x06\0#minec\
                    raft:visual/fog_start_distance@$\0\0\0\0\0\0\x08\0 minecraft:vis\
                    ual/sky_light_color\0\x07#7a7aff\x06\0!minecraft:visual/sky_light\
                    _factor\0\0\0\0\0\0\0\0\0\x08\0\x0ecardinal_light\0\x06nether\x06\0\x10coor\
                    dinate_scale@ \0\0\0\0\0\0\x01\0\x0bhas_ceiling\x01\x01\0\x16has_ender_dra\
                    gon_fight\0\x01\0\x0ehas_fixed_time\x01\x01\0\x0chas_skylight\0\x03\0\x06he\
                    ight\0\0\x01\0\x08\0\x0ainfiniburn\0\x1c#minecraft:infiniburn_nether\x03\0\x0elogica\
                    l_height\0\0\0\x80\x03\0\x05min_y\0\0\0\0\x03\0\x1fmonster_spawn_b\
                    lock_light_limit\0\0\0\x0f\x03\0\x19monster_spawn_light_level\0\0\
                    \0\x07\x08\0\x06skybox\0\x04none\x08\0\x09timelines\0\x14#minecraf\
                    t:in_nether\0",
            },
        ],
    },
    StaticRegistry {
        registry_id: "damage_type",
        entries: &[
            StaticRegistryEntry {
                name: "arrow",
                data: b"\
                    \x0a\x06\0\x0aexhaustion?\xb9\x99\x99\x99\x99\x99\x9a\x08\0\x0am\
                    essage_id\0\x05arrow\x08\0\x07scaling\0 when_caused_by_living_non_p\
                    layer\0",
            },
            StaticRegistryEntry {
                name: "bad_respawn_point",
                data: b"\
                    \x0a\x08\0\x12death_message_type\0\x17intentional_game_design\x06\0\x0ae\
                    xhaustion?\xb9\x99\x99\x99\x99\x99\x9a\x08\0\x0amessage_id\0\x0fba\
                    dRespawnPoint\x08\0\x07scaling\0\x06always\0",
            },
            StaticRegistryEntry {
                name: "cactus",
                data: b"\
                    \x0a\x06\0\x0aexhaustion?\xb9\x99\x99\x99\x99\x99\x9a\x08\0\x0am\
                    essage_id\0\x06cactus\x08\0\x07scaling\0 when_caused_by_living_n\
                    on_player\0",
            },
            StaticRegistryEntry {
                name: "campfire",
                data: b"\
                    \x0a\x08\0\x07effects\0\x07burning\x06\0\x0aexhaustion?\xb9\x99\x99\x99\
                    \x99\x99\x9a\x08\0\x0amessage_id\0\x06inFire\x08\0\x07scaling\0 w\
                    hen_caused_by_living_non_player\0",
            },
            StaticRegistryEntry {
                name: "cramming",
                data: b"\
                    \x0a\x06\0\x0aexhaustion\0\0\0\0\0\0\0\0\x08\0\x0amessage_id\0\x08cramming\x08\0\x07s\
                    caling\0 when_caused_by_living_non_player\0",
            },
            StaticRegistryEntry {
                name: "dragon_breath",
                data: b"\
                    \x0a\x06\0\x0aexhaustion\0\0\0\0\0\0\0\0\x08\0\x0amessage_id\0\x0cdrag\
                    onBreath\x08\0\x07scaling\0 when_caused_by_living_non_player\0",
            },
            StaticRegistryEntry {
                name: "drown",
                data: b"\
                    \x0a\x08\0\x07effects\0\x08drowning\x06\0\x0aexhaustion\0\0\0\0\0\0\0\0\x08\
                    \0\x0amessage_id\0\x05drown\x08\0\x07scaling\0 when_caused_by_livi\
                    ng_non_player\0",
            },
            StaticRegistryEntry {
                name: "dry_out",
                data: b"\
                    \x0a\x06\0\x0aexhaustion?\xb9\x99\x99\x99\x99\x99\x9a\x08\0\x0am\
                    essage_id\0\x06dryout\x08\0\x07scaling\0 when_caused_by_living_n\
                    on_player\0",
            },
            StaticRegistryEntry {
                name: "ender_pearl",
                data: b"\
                    \x0a\x08\0\x12death_message_type\0\x0dfall_variants\x06\0\x0aexhaust\
                    ion\0\0\0\0\0\0\0\0\x08\0\x0amessage_id\0\x04fall\x08\0\x07scaling\0 w\
                    hen_caused_by_living_non_player\0",
            },
            StaticRegistryEntry {
                name: "explosion",
                data: b"\
                    \x0a\x06\0\x0aexhaustion?\xb9\x99\x99\x99\x99\x99\x9a\x08\0\x0am\
                    essage_id\0\x09explosion\x08\0\x07scaling\0\x06always\0",
            },
            StaticRegistryEntry {
                name: "fall",
                data: b"\
                    \x0a\x08\0\x12death_message_type\0\x0dfall_variants\x06\0\x0aexhaust\
                    ion\0\0\0\0\0\0\0\0\x08\0\x0amessage_id\0\x04fall\x08\0\x07scaling\0 w\
                    hen_caused_by_living_non_player\0",
            },
            StaticRegistryEntry {
                name: "falling_anvil",
                data: b"\
                    \x0a\x06\0\x0aexhaustion?\xb9\x99\x99\x99\x99\x99\x9a\x08\0\x0am\
                    essage_id\0\x05anvil\x08\0\x07scaling\0 when_caused_by_living_non_p\
                    layer\0",
            },
            StaticRegistryEntry {
                name: "falling_block",
                data: b"\
                    \x0a\x06\0\x0aexhaustion?\xb9\x99\x99\x99\x99\x99\x9a\x08\0\x0am\
                    essage_id\0\x0cfallingBlock\x08\0\x07scaling\0 when_caused_by_livi\
                    ng_non_player\0",
            },
            StaticRegistryEntry {
                name: "falling_stalactite",
                data: b"\
                    \x0a\x06\0\x0aexhaustion?\xb9\x99\x99\x99\x99\x99\x9a\x08\0\x0am\
                    essage_id\0\x11fallingStalactite\x08\0\x07scaling\0 when_caused_by_l\
                    iving_non_player\0",
            },
            StaticRegistryEntry {
                name: "fireball",
                data: b"\
                    \x0a\x08\0\x07effects\0\x07burning\x06\0\x0aexhaustion?\xb9\x99\x99\x99\
                    \x99\x99\x9a\x08\0\x0amessage_id\0\x08fireball\x08\0\x07scaling\0 w\
                    hen_caused_by_living_non_player\0",
            },
            StaticRegistryEntry {
                name: "fireworks",
                data: b"\
                    \x0a\x06\0\x0aexhaustion?\xb9\x99\x99\x99\x99\x99\x9a\x08\0\x0am\
                    essage_id\0\x09fireworks\x08\0\x07scaling\0 when_caused_by_living\
                    _non_player\0",
            },
            StaticRegistryEntry {
                name: "fly_into_wall",
                data: b"\
                    \x0a\x06\0\x0aexhaustion\0\0\0\0\0\0\0\0\x08\0\x0amessage_id\0\x0bflyI\
                    ntoWall\x08\0\x07scaling\0 when_caused_by_living_non_player\0",
            },
            StaticRegistryEntry {
                name: "freeze",
                data: b"\
                    \x0a\x08\0\x07effects\0\x08freezing\x06\0\x0aexhaustion\0\0\0\0\0\0\0\0\x08\
                    \0\x0amessage_id\0\x06freeze\x08\0\x07scaling\0 when_caused_by_l\
                    iving_non_player\0",
            },
            StaticRegistryEntry {
                name: "generic",
                data: b"\
                    \x0a\x06\0\x0aexhaustion\0\0\0\0\0\0\0\0\x08\0\x0amessage_id\0\x07g\
                    eneric\x08\0\x07scaling\0 when_caused_by_living_non_player\0",
            },
            StaticRegistryEntry {
                name: "generic_kill",
                data: b"\
                    \x0a\x06\0\x0aexhaustion\0\0\0\0\0\0\0\0\x08\0\x0amessage_id\0\x0bge\
                    nericKill\x08\0\x07scaling\0 when_caused_by_living_non_player\0",
            },
            StaticRegistryEntry {
                name: "hot_floor",
                data: b"\
                    \x0a\x08\0\x07effects\0\x07burning\x06\0\x0aexhaustion?\xb9\x99\x99\x99\
                    \x99\x99\x9a\x08\0\x0amessage_id\0\x08hotFloor\x08\0\x07scaling\0 w\
                    hen_caused_by_living_non_player\0",
            },
            StaticRegistryEntry {
                name: "in_fire",
                data: b"\
                    \x0a\x08\0\x07effects\0\x07burning\x06\0\x0aexhaustion?\xb9\x99\x99\x99\
                    \x99\x99\x9a\x08\0\x0amessage_id\0\x06inFire\x08\0\x07scaling\0 w\
                    hen_caused_by_living_non_player\0",
            },
            StaticRegistryEntry {
                name: "in_wall",
                data: b"\
                    \x0a\x06\0\x0aexhaustion\0\0\0\0\0\0\0\0\x08\0\x0amessage_id\0\x06i\
                    nWall\x08\0\x07scaling\0 when_caused_by_living_non_player\0",
            },
            StaticRegistryEntry {
                name: "indirect_magic",
                data: b"\
                    \x0a\x06\0\x0aexhaustion\0\0\0\0\0\0\0\0\x08\0\x0amessage_id\0\x0di\
                    ndirectMagic\x08\0\x07scaling\0 when_caused_by_living_non_player\0",
            },
            StaticRegistryEntry {
                name: "lava",
                data: b"\
                    \x0a\x08\0\x07effects\0\x07burning\x06\0\x0aexhaustion?\xb9\x99\x99\x99\
                    \x99\x99\x9a\x08\0\x0amessage_id\0\x04lava\x08\0\x07scaling\0 wh\
                    en_caused_by_living_non_player\0",
            },
            StaticRegistryEntry {
                name: "lightning_bolt",
                data: b"\
                    \x0a\x06\0\x0aexhaustion?\xb9\x99\x99\x99\x99\x99\x9a\x08\0\x0am\
                    essage_id\0\x0dlightningBolt\x08\0\x07scaling\0 when_caused_by_l\
                    iving_non_player\0",
            },
            StaticRegistryEntry {
                name: "mace_smash",
                data: b"\
                    \x0a\x06\0\x0aexhaustion?\xb9\x99\x99\x99\x99\x99\x9a\x08\0\x0am\
                    essage_id\0\x0amace_smash\x08\0\x07scaling\0 when_caused_by_livi\
                    ng_non_player\0",
            },
            StaticRegistryEntry {
                name: "magic",
                data: b"\
                    \x0a\x06\0\x0aexhaustion\0\0\0\0\0\0\0\0\x08\0\x0amessage_id\0\x05mag\
                    ic\x08\0\x07scaling\0 when_caused_by_living_non_player\0",
            },
            StaticRegistryEntry {
                name: "mob_attack",
                data: b"\
                    \x0a\x06\0\x0aexhaustion?\xb9\x99\x99\x99\x99\x99\x9a\x08\0\x0am\
                    essage_id\0\x03mob\x08\0\x07scaling\0 when_caused_by_living_non_p\
                    layer\0",
            },
            StaticRegistryEntry {
                name: "mob_attack_no_aggro",
                data: b"\
                    \x0a\x06\0\x0aexhaustion?\xb9\x99\x99\x99\x99\x99\x9a\x08\0\x0am\
                    essage_id\0\x03mob\x08\0\x07scaling\0 when_caused_by_living_non_p\
                    layer\0",
            },
            StaticRegistryEntry {
                name: "mob_projectile",
                data: b"\
                    \x0a\x06\0\x0aexhaustion?\xb9\x99\x99\x99\x99\x99\x9a\x08\0\x0am\
                    essage_id\0\x03mob\x08\0\x07scaling\0 when_caused_by_living_non_p\
                    layer\0",
            },
            StaticRegistryEntry {
                name: "on_fire",
                data: b"\
                    \x0a\x08\0\x07effects\0\x07burning\x06\0\x0aexhaustion\0\0\0\0\0\0\0\0\x08\
                    \0\x0amessage_id\0\x06onFire\x08\0\x07scaling\0 when_caused_by_l\
                    iving_non_player\0",
            },
            StaticRegistryEntry {
                name: "out_of_world",
                data: b"\
                    \x0a\x06\0\x0aexhaustion\0\0\0\0\0\0\0\0\x08\0\x0amessage_id\0\x0ao\
                    utOfWorld\x08\0\x07scaling\0 when_caused_by_living_non_player\0",
            },
            StaticRegistryEntry {
                name: "outside_border",
                data: b"\
                    \x0a\x06\0\x0aexhaustion\0\0\0\0\0\0\0\0\x08\0\x0amessage_id\0\x0do\
                    utsideBorder\x08\0\x07scaling\0 when_caused_by_living_non_player\0",
            },
            StaticRegistryEntry {
                name: "player_attack",
                data: b"\
                    \x0a\x06\0\x0aexhaustion?\xb9\x99\x99\x99\x99\x99\x9a\x08\0\x0am\
                    essage_id\0\x06player\x08\0\x07scaling\0 when_caused_by_living_n\
                    on_player\0",
            },
            StaticRegistryEntry {
                name: "player_explosion",
                data: b"\
                    \x0a\x06\0\x0aexhaustion?\xb9\x99\x99\x99\x99\x99\x9a\x08\0\x0am\
                    essage_id\0\x10explosion.player\x08\0\x07scaling\0\x06always\0",
            },
            StaticRegistryEntry {
                name: "sonic_boom",
                data: b"\
                    \x0a\x06\0\x0aexhaustion\0\0\0\0\0\0\0\0\x08\0\x0amessage_id\0\x0as\
                    onic_boom\x08\0\x07scaling\0\x06always\0",
            },
            StaticRegistryEntry {
                name: "spear",
                data: b"\
                    \x0a\x06\0\x0aexhaustion?\xb9\x99\x99\x99\x99\x99\x9a\x08\0\x0am\
                    essage_id\0\x05spear\x08\0\x07scaling\0 when_caused_by_living_non_p\
                    layer\0",
            },
            StaticRegistryEntry {
                name: "spit",
                data: b"\
                    \x0a\x06\0\x0aexhaustion?\xb9\x99\x99\x99\x99\x99\x9a\x08\0\x0am\
                    essage_id\0\x03mob\x08\0\x07scaling\0 when_caused_by_living_non_p\
                    layer\0",
            },
            StaticRegistryEntry {
                name: "stalagmite",
                data: b"\
                    \x0a\x06\0\x0aexhaustion\0\0\0\0\0\0\0\0\x08\0\x0amessage_id\0\x0as\
                    talagmite\x08\0\x07scaling\0 when_caused_by_living_non_player\0",
            },
            StaticRegistryEntry {
                name: "starve",
                data: b"\
                    \x0a\x06\0\x0aexhaustion\0\0\0\0\0\0\0\0\x08\0\x0amessage_id\0\x06s\
                    tarve\x08\0\x07scaling\0 when_caused_by_living_non_player\0",
            },
            StaticRegistryEntry {
                name: "sting",
                data: b"\
                    \x0a\x06\0\x0aexhaustion?\xb9\x99\x99\x99\x99\x99\x9a\x08\0\x0am\
                    essage_id\0\x05sting\x08\0\x07scaling\0 when_caused_by_living_non_p\
                    layer\0",
            },
            StaticRegistryEntry {
                name: "sulfur_cube_hot",
                data: b"\
                    \x0a\x08\0\x07effects\0\x07burning\x06\0\x0aexhaustion?\xb9\x99\x99\x99\
                    \x99\x99\x9a\x08\0\x0amessage_id\0\x0dsulfurCubeHot\x08\0\x07scal\
                    ing\0 when_caused_by_living_non_player\0",
            },
            StaticRegistryEntry {
                name: "sweet_berry_bush",
                data: b"\
                    \x0a\x08\0\x07effects\0\x06poking\x06\0\x0aexhaustion?\xb9\x99\x99\x99\
                    \x99\x99\x9a\x08\0\x0amessage_id\0\x0esweetBerryBush\x08\0\x07sc\
                    aling\0 when_caused_by_living_non_player\0",
            },
            StaticRegistryEntry {
                name: "thorns",
                data: b"\
                    \x0a\x08\0\x07effects\0\x06thorns\x06\0\x0aexhaustion?\xb9\x99\x99\x99\
                    \x99\x99\x9a\x08\0\x0amessage_id\0\x06thorns\x08\0\x07scaling\0 w\
                    hen_caused_by_living_non_player\0",
            },
            StaticRegistryEntry {
                name: "thrown",
                data: b"\
                    \x0a\x06\0\x0aexhaustion?\xb9\x99\x99\x99\x99\x99\x9a\x08\0\x0am\
                    essage_id\0\x06thrown\x08\0\x07scaling\0 when_caused_by_living_n\
                    on_player\0",
            },
            StaticRegistryEntry {
                name: "trident",
                data: b"\
                    \x0a\x06\0\x0aexhaustion?\xb9\x99\x99\x99\x99\x99\x9a\x08\0\x0am\
                    essage_id\0\x07trident\x08\0\x07scaling\0 when_caused_by_living_n\
                    on_player\0",
            },
            StaticRegistryEntry {
                name: "unattributed_fireball",
                data: b"\
                    \x0a\x08\0\x07effects\0\x07burning\x06\0\x0aexhaustion?\xb9\x99\x99\x99\
                    \x99\x99\x9a\x08\0\x0amessage_id\0\x06onFire\x08\0\x07scaling\0 w\
                    hen_caused_by_living_non_player\0",
            },
            StaticRegistryEntry {
                name: "wind_charge",
                data: b"\
                    \x0a\x06\0\x0aexhaustion?\xb9\x99\x99\x99\x99\x99\x9a\x08\0\x0am\
                    essage_id\0\x03mob\x08\0\x07scaling\0 when_caused_by_living_non_p\
                    layer\0",
            },
            StaticRegistryEntry {
                name: "wither",
                data: b"\
                    \x0a\x06\0\x0aexhaustion\0\0\0\0\0\0\0\0\x08\0\x0amessage_id\0\x06w\
                    ither\x08\0\x07scaling\0 when_caused_by_living_non_player\0",
            },
            StaticRegistryEntry {
                name: "wither_skull",
                data: b"\
                    \x0a\x06\0\x0aexhaustion?\xb9\x99\x99\x99\x99\x99\x9a\x08\0\x0am\
                    essage_id\0\x0bwitherSkull\x08\0\x07scaling\0 when_caused_by_livi\
                    ng_non_player\0",
            },
        ],
    },
    StaticRegistry {
        registry_id: "jukebox_song",
        entries: &[
            StaticRegistryEntry {
                name: "11",
                data: b"\
                    \x0a\x03\0\x11comparator_output\0\0\0\x0b\x0a\0\x0bdescription\x08\
                    \0\x09translate\0\x19jukebox_song.minecraft.11\0\x06\0\x11length_in_s\
                    econds@Q\xc0\0\0\0\0\0\x08\0\x0bsound_event\0\x17minecraft:music_disc\
                    .11\0",
            },
            StaticRegistryEntry {
                name: "13",
                data: b"\
                    \x0a\x03\0\x11comparator_output\0\0\0\x01\x0a\0\x0bdescription\x08\
                    \0\x09translate\0\x19jukebox_song.minecraft.13\0\x06\0\x11length_in_s\
                    econds@f@\0\0\0\0\0\x08\0\x0bsound_event\0\x17minecraft:music_disc\
                    .13\0",
            },
            StaticRegistryEntry {
                name: "5",
                data: b"\
                    \x0a\x03\0\x11comparator_output\0\0\0\x0f\x0a\0\x0bdescription\x08\
                    \0\x09translate\0\x18jukebox_song.minecraft.5\0\x06\0\x11length_in_s\
                    econds@f@\0\0\0\0\0\x08\0\x0bsound_event\0\x16minecraft:music_disc\
                    .5\0",
            },
            StaticRegistryEntry {
                name: "blocks",
                data: b"\
                    \x0a\x03\0\x11comparator_output\0\0\0\x03\x0a\0\x0bdescription\x08\
                    \0\x09translate\0\x1djukebox_song.minecraft.blocks\0\x06\0\x11length_in_s\
                    econds@u\x90\0\0\0\0\0\x08\0\x0bsound_event\0\x1bminecraft:music_disc\
                    .blocks\0",
            },
            StaticRegistryEntry {
                name: "bounce",
                data: b"\
                    \x0a\x03\0\x11comparator_output\0\0\0\x08\x0a\0\x0bdescription\x08\
                    \0\x09translate\0\x1djukebox_song.minecraft.bounce\0\x06\0\x11length_in_s\
                    econds@m@\0\0\0\0\0\x08\0\x0bsound_event\0\x1bminecraft:music_disc\
                    .bounce\0",
            },
            StaticRegistryEntry {
                name: "cat",
                data: b"\
                    \x0a\x03\0\x11comparator_output\0\0\0\x02\x0a\0\x0bdescription\x08\
                    \0\x09translate\0\x1ajukebox_song.minecraft.cat\0\x06\0\x11length_in_s\
                    econds@g \0\0\0\0\0\x08\0\x0bsound_event\0\x18minecraft:music_disc\
                    .cat\0",
            },
            StaticRegistryEntry {
                name: "chirp",
                data: b"\
                    \x0a\x03\0\x11comparator_output\0\0\0\x04\x0a\0\x0bdescription\x08\
                    \0\x09translate\0\x1cjukebox_song.minecraft.chirp\0\x06\0\x11length_in_s\
                    econds@g \0\0\0\0\0\x08\0\x0bsound_event\0\x1aminecraft:music_disc\
                    .chirp\0",
            },
            StaticRegistryEntry {
                name: "creator",
                data: b"\
                    \x0a\x03\0\x11comparator_output\0\0\0\x0c\x0a\0\x0bdescription\x08\
                    \0\x09translate\0\x1ejukebox_song.minecraft.creator\0\x06\0\x11length_in_s\
                    econds@f\0\0\0\0\0\0\x08\0\x0bsound_event\0\x1cminecraft:music_disc\
                    .creator\0",
            },
            StaticRegistryEntry {
                name: "creator_music_box",
                data: b"\
                    \x0a\x03\0\x11comparator_output\0\0\0\x0b\x0a\0\x0bdescription\x08\
                    \0\x09translate\0(jukebox_song.minecraft.creator_music_box\0\x06\0\x11length_in_s\
                    econds@R@\0\0\0\0\0\x08\0\x0bsound_event\0&minecraft:music_disc.c\
                    reator_music_box\0",
            },
            StaticRegistryEntry {
                name: "far",
                data: b"\
                    \x0a\x03\0\x11comparator_output\0\0\0\x05\x0a\0\x0bdescription\x08\
                    \0\x09translate\0\x1ajukebox_song.minecraft.far\0\x06\0\x11length_in_s\
                    econds@e\xc0\0\0\0\0\0\x08\0\x0bsound_event\0\x18minecraft:music_disc\
                    .far\0",
            },
            StaticRegistryEntry {
                name: "flurry",
                data: b"\
                    \x0a\x03\0\x11comparator_output\0\0\0\x07\x0a\0\x0bdescription\x08\
                    \0\x09translate\0\x1djukebox_song.minecraft.flurry\0\x06\0\x11length_in_s\
                    econds@c@\0\0\0\0\0\x08\0\x0bsound_event\0\x1bminecraft:music_disc\
                    .flurry\0",
            },
            StaticRegistryEntry {
                name: "lava_chicken",
                data: b"\
                    \x0a\x03\0\x11comparator_output\0\0\0\x09\x0a\0\x0bdescription\x08\
                    \0\x09translate\0#jukebox_song.minecraft.lava_chicken\0\x06\0\x11length_in_s\
                    econds@`\xc0\0\0\0\0\0\x08\0\x0bsound_event\0!minecraft:music_disc\
                    .lava_chicken\0",
            },
            StaticRegistryEntry {
                name: "mall",
                data: b"\
                    \x0a\x03\0\x11comparator_output\0\0\0\x06\x0a\0\x0bdescription\x08\
                    \0\x09translate\0\x1bjukebox_song.minecraft.mall\0\x06\0\x11length_in_s\
                    econds@h\xa0\0\0\0\0\0\x08\0\x0bsound_event\0\x19minecraft:music_disc\
                    .mall\0",
            },
            StaticRegistryEntry {
                name: "mellohi",
                data: b"\
                    \x0a\x03\0\x11comparator_output\0\0\0\x07\x0a\0\x0bdescription\x08\
                    \0\x09translate\0\x1ejukebox_song.minecraft.mellohi\0\x06\0\x11length_in_s\
                    econds@X\0\0\0\0\0\0\x08\0\x0bsound_event\0\x1cminecraft:music_disc\
                    .mellohi\0",
            },
            StaticRegistryEntry {
                name: "otherside",
                data: b"\
                    \x0a\x03\0\x11comparator_output\0\0\0\x0e\x0a\0\x0bdescription\x08\
                    \0\x09translate\0 jukebox_song.minecraft.otherside\0\x06\0\x11length_in_s\
                    econds@h`\0\0\0\0\0\x08\0\x0bsound_event\0\x1eminecraft:music_disc\
                    .otherside\0",
            },
            StaticRegistryEntry {
                name: "pigstep",
                data: b"\
                    \x0a\x03\0\x11comparator_output\0\0\0\x0d\x0a\0\x0bdescription\x08\
                    \0\x09translate\0\x1ejukebox_song.minecraft.pigstep\0\x06\0\x11length_in_s\
                    econds@b\xa0\0\0\0\0\0\x08\0\x0bsound_event\0\x1cminecraft:music_disc\
                    .pigstep\0",
            },
            StaticRegistryEntry {
                name: "precipice",
                data: b"\
                    \x0a\x03\0\x11comparator_output\0\0\0\x0d\x0a\0\x0bdescription\x08\
                    \0\x09translate\0 jukebox_song.minecraft.precipice\0\x06\0\x11length_in_s\
                    econds@r\xb0\0\0\0\0\0\x08\0\x0bsound_event\0\x1eminecraft:music_disc\
                    .precipice\0",
            },
            StaticRegistryEntry {
                name: "relic",
                data: b"\
                    \x0a\x03\0\x11comparator_output\0\0\0\x0e\x0a\0\x0bdescription\x08\
                    \0\x09translate\0\x1cjukebox_song.minecraft.relic\0\x06\0\x11length_in_s\
                    econds@k@\0\0\0\0\0\x08\0\x0bsound_event\0\x1aminecraft:music_disc\
                    .relic\0",
            },
            StaticRegistryEntry {
                name: "stal",
                data: b"\
                    \x0a\x03\0\x11comparator_output\0\0\0\x08\x0a\0\x0bdescription\x08\
                    \0\x09translate\0\x1bjukebox_song.minecraft.stal\0\x06\0\x11length_in_s\
                    econds@b\xc0\0\0\0\0\0\x08\0\x0bsound_event\0\x19minecraft:music_disc\
                    .stal\0",
            },
            StaticRegistryEntry {
                name: "strad",
                data: b"\
                    \x0a\x03\0\x11comparator_output\0\0\0\x09\x0a\0\x0bdescription\x08\
                    \0\x09translate\0\x1cjukebox_song.minecraft.strad\0\x06\0\x11length_in_s\
                    econds@g\x80\0\0\0\0\0\x08\0\x0bsound_event\0\x1aminecraft:music_disc\
                    .strad\0",
            },
            StaticRegistryEntry {
                name: "tears",
                data: b"\
                    \x0a\x03\0\x11comparator_output\0\0\0\x0a\x0a\0\x0bdescription\x08\
                    \0\x09translate\0\x1cjukebox_song.minecraft.tears\0\x06\0\x11length_in_s\
                    econds@e\xe0\0\0\0\0\0\x08\0\x0bsound_event\0\x1aminecraft:music_disc\
                    .tears\0",
            },
            StaticRegistryEntry {
                name: "wait",
                data: b"\
                    \x0a\x03\0\x11comparator_output\0\0\0\x0c\x0a\0\x0bdescription\x08\
                    \0\x09translate\0\x1bjukebox_song.minecraft.wait\0\x06\0\x11length_in_s\
                    econds@m\xc0\0\0\0\0\0\x08\0\x0bsound_event\0\x19minecraft:music_disc\
                    .wait\0",
            },
            StaticRegistryEntry {
                name: "ward",
                data: b"\
                    \x0a\x03\0\x11comparator_output\0\0\0\x0a\x0a\0\x0bdescription\x08\
                    \0\x09translate\0\x1bjukebox_song.minecraft.ward\0\x06\0\x11length_in_s\
                    econds@o`\0\0\0\0\0\x08\0\x0bsound_event\0\x19minecraft:music_disc\
                    .ward\0",
            },
        ],
    },
    StaticRegistry {
        registry_id: "banner_pattern",
        entries: &[
            StaticRegistryEntry {
                name: "base",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0eminecraft:base\x08\0\x0ftranslation_k\
                    ey\0\x1bblock.minecraft.banner.base\0",
            },
            StaticRegistryEntry {
                name: "border",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x10minecraft:border\x08\0\x0ftranslation\
                    _key\0\x1dblock.minecraft.banner.border\0",
            },
            StaticRegistryEntry {
                name: "bricks",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x10minecraft:bricks\x08\0\x0ftranslation\
                    _key\0\x1dblock.minecraft.banner.bricks\0",
            },
            StaticRegistryEntry {
                name: "circle",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x10minecraft:circle\x08\0\x0ftranslation\
                    _key\0\x1dblock.minecraft.banner.circle\0",
            },
            StaticRegistryEntry {
                name: "creeper",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x11minecraft:creeper\x08\0\x0ftranslation\
                    _key\0\x1eblock.minecraft.banner.creeper\0",
            },
            StaticRegistryEntry {
                name: "cross",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0fminecraft:cross\x08\0\x0ftranslation\
                    _key\0\x1cblock.minecraft.banner.cross\0",
            },
            StaticRegistryEntry {
                name: "curly_border",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x16minecraft:curly_border\x08\0\x0ftran\
                    slation_key\0#block.minecraft.banner.curly_border\0",
            },
            StaticRegistryEntry {
                name: "diagonal_left",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x17minecraft:diagonal_left\x08\0\x0ftran\
                    slation_key\0$block.minecraft.banner.diagonal_left\0",
            },
            StaticRegistryEntry {
                name: "diagonal_right",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x18minecraft:diagonal_right\x08\0\x0ftran\
                    slation_key\0%block.minecraft.banner.diagonal_right\0",
            },
            StaticRegistryEntry {
                name: "diagonal_up_left",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x1aminecraft:diagonal_up_left\x08\0\x0ftran\
                    slation_key\0'block.minecraft.banner.diagonal_up_left\0",
            },
            StaticRegistryEntry {
                name: "diagonal_up_right",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x1bminecraft:diagonal_up_right\x08\0\x0ftran\
                    slation_key\0(block.minecraft.banner.diagonal_up_right\0",
            },
            StaticRegistryEntry {
                name: "flow",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0eminecraft:flow\x08\0\x0ftranslation_k\
                    ey\0\x1bblock.minecraft.banner.flow\0",
            },
            StaticRegistryEntry {
                name: "flower",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x10minecraft:flower\x08\0\x0ftranslation\
                    _key\0\x1dblock.minecraft.banner.flower\0",
            },
            StaticRegistryEntry {
                name: "globe",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0fminecraft:globe\x08\0\x0ftranslation\
                    _key\0\x1cblock.minecraft.banner.globe\0",
            },
            StaticRegistryEntry {
                name: "gradient",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x12minecraft:gradient\x08\0\x0ftranslat\
                    ion_key\0\x1fblock.minecraft.banner.gradient\0",
            },
            StaticRegistryEntry {
                name: "gradient_up",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x15minecraft:gradient_up\x08\0\x0ftranslat\
                    ion_key\0\"block.minecraft.banner.gradient_up\0",
            },
            StaticRegistryEntry {
                name: "guster",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x10minecraft:guster\x08\0\x0ftranslation\
                    _key\0\x1dblock.minecraft.banner.guster\0",
            },
            StaticRegistryEntry {
                name: "half_horizontal",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x19minecraft:half_horizontal\x08\0\x0ftran\
                    slation_key\0&block.minecraft.banner.half_horizontal\0",
            },
            StaticRegistryEntry {
                name: "half_horizontal_bottom",
                data: b"\
                    \x0a\x08\0\x08asset_id\0 minecraft:half_horizontal_bottom\x08\0\x0ftran\
                    slation_key\0-block.minecraft.banner.half_horizontal_bottom\0",
            },
            StaticRegistryEntry {
                name: "half_vertical",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x17minecraft:half_vertical\x08\0\x0ftran\
                    slation_key\0$block.minecraft.banner.half_vertical\0",
            },
            StaticRegistryEntry {
                name: "half_vertical_right",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x1dminecraft:half_vertical_right\x08\0\x0ftran\
                    slation_key\0*block.minecraft.banner.half_vertical_right\0",
            },
            StaticRegistryEntry {
                name: "mojang",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x10minecraft:mojang\x08\0\x0ftranslation\
                    _key\0\x1dblock.minecraft.banner.mojang\0",
            },
            StaticRegistryEntry {
                name: "piglin",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x10minecraft:piglin\x08\0\x0ftranslation\
                    _key\0\x1dblock.minecraft.banner.piglin\0",
            },
            StaticRegistryEntry {
                name: "rhombus",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x11minecraft:rhombus\x08\0\x0ftranslation\
                    _key\0\x1eblock.minecraft.banner.rhombus\0",
            },
            StaticRegistryEntry {
                name: "skull",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x0fminecraft:skull\x08\0\x0ftranslation\
                    _key\0\x1cblock.minecraft.banner.skull\0",
            },
            StaticRegistryEntry {
                name: "small_stripes",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x17minecraft:small_stripes\x08\0\x0ftran\
                    slation_key\0$block.minecraft.banner.small_stripes\0",
            },
            StaticRegistryEntry {
                name: "square_bottom_left",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x1cminecraft:square_bottom_left\x08\0\x0ftran\
                    slation_key\0)block.minecraft.banner.square_bottom_left\0",
            },
            StaticRegistryEntry {
                name: "square_bottom_right",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x1dminecraft:square_bottom_right\x08\0\x0ftran\
                    slation_key\0*block.minecraft.banner.square_bottom_right\0",
            },
            StaticRegistryEntry {
                name: "square_top_left",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x19minecraft:square_top_left\x08\0\x0ftran\
                    slation_key\0&block.minecraft.banner.square_top_left\0",
            },
            StaticRegistryEntry {
                name: "square_top_right",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x1aminecraft:square_top_right\x08\0\x0ftran\
                    slation_key\0'block.minecraft.banner.square_top_right\0",
            },
            StaticRegistryEntry {
                name: "straight_cross",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x18minecraft:straight_cross\x08\0\x0ftran\
                    slation_key\0%block.minecraft.banner.straight_cross\0",
            },
            StaticRegistryEntry {
                name: "stripe_bottom",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x17minecraft:stripe_bottom\x08\0\x0ftran\
                    slation_key\0$block.minecraft.banner.stripe_bottom\0",
            },
            StaticRegistryEntry {
                name: "stripe_center",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x17minecraft:stripe_center\x08\0\x0ftran\
                    slation_key\0$block.minecraft.banner.stripe_center\0",
            },
            StaticRegistryEntry {
                name: "stripe_downleft",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x19minecraft:stripe_downleft\x08\0\x0ftran\
                    slation_key\0&block.minecraft.banner.stripe_downleft\0",
            },
            StaticRegistryEntry {
                name: "stripe_downright",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x1aminecraft:stripe_downright\x08\0\x0ftran\
                    slation_key\0'block.minecraft.banner.stripe_downright\0",
            },
            StaticRegistryEntry {
                name: "stripe_left",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x15minecraft:stripe_left\x08\0\x0ftranslat\
                    ion_key\0\"block.minecraft.banner.stripe_left\0",
            },
            StaticRegistryEntry {
                name: "stripe_middle",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x17minecraft:stripe_middle\x08\0\x0ftran\
                    slation_key\0$block.minecraft.banner.stripe_middle\0",
            },
            StaticRegistryEntry {
                name: "stripe_right",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x16minecraft:stripe_right\x08\0\x0ftran\
                    slation_key\0#block.minecraft.banner.stripe_right\0",
            },
            StaticRegistryEntry {
                name: "stripe_top",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x14minecraft:stripe_top\x08\0\x0ftranslat\
                    ion_key\0!block.minecraft.banner.stripe_top\0",
            },
            StaticRegistryEntry {
                name: "triangle_bottom",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x19minecraft:triangle_bottom\x08\0\x0ftran\
                    slation_key\0&block.minecraft.banner.triangle_bottom\0",
            },
            StaticRegistryEntry {
                name: "triangle_top",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x16minecraft:triangle_top\x08\0\x0ftran\
                    slation_key\0#block.minecraft.banner.triangle_top\0",
            },
            StaticRegistryEntry {
                name: "triangles_bottom",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x1aminecraft:triangles_bottom\x08\0\x0ftran\
                    slation_key\0'block.minecraft.banner.triangles_bottom\0",
            },
            StaticRegistryEntry {
                name: "triangles_top",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x17minecraft:triangles_top\x08\0\x0ftran\
                    slation_key\0$block.minecraft.banner.triangles_top\0",
            },
        ],
    },
    StaticRegistry {
        registry_id: "instrument",
        entries: &[
            StaticRegistryEntry {
                name: "admire_goat_horn",
                data: b"\
                    \x0a\x0a\0\x0bdescription\x08\0\x09translate\0%instrument.minecraf\
                    t.admire_goat_horn\0\x06\0\x05range@p\0\0\0\0\0\0\x08\0\x0bsound_event\0 m\
                    inecraft:item.goat_horn.sound.4\x06\0\x0cuse_duration@\x1c\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "call_goat_horn",
                data: b"\
                    \x0a\x0a\0\x0bdescription\x08\0\x09translate\0#instrument.minecraf\
                    t.call_goat_horn\0\x06\0\x05range@p\0\0\0\0\0\0\x08\0\x0bsound_event\0 m\
                    inecraft:item.goat_horn.sound.5\x06\0\x0cuse_duration@\x1c\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "dream_goat_horn",
                data: b"\
                    \x0a\x0a\0\x0bdescription\x08\0\x09translate\0$instrument.minecraf\
                    t.dream_goat_horn\0\x06\0\x05range@p\0\0\0\0\0\0\x08\0\x0bsound_event\0 m\
                    inecraft:item.goat_horn.sound.7\x06\0\x0cuse_duration@\x1c\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "feel_goat_horn",
                data: b"\
                    \x0a\x0a\0\x0bdescription\x08\0\x09translate\0#instrument.minecraf\
                    t.feel_goat_horn\0\x06\0\x05range@p\0\0\0\0\0\0\x08\0\x0bsound_event\0 m\
                    inecraft:item.goat_horn.sound.3\x06\0\x0cuse_duration@\x1c\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "ponder_goat_horn",
                data: b"\
                    \x0a\x0a\0\x0bdescription\x08\0\x09translate\0%instrument.minecraf\
                    t.ponder_goat_horn\0\x06\0\x05range@p\0\0\0\0\0\0\x08\0\x0bsound_event\0 m\
                    inecraft:item.goat_horn.sound.0\x06\0\x0cuse_duration@\x1c\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "seek_goat_horn",
                data: b"\
                    \x0a\x0a\0\x0bdescription\x08\0\x09translate\0#instrument.minecraf\
                    t.seek_goat_horn\0\x06\0\x05range@p\0\0\0\0\0\0\x08\0\x0bsound_event\0 m\
                    inecraft:item.goat_horn.sound.2\x06\0\x0cuse_duration@\x1c\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "sing_goat_horn",
                data: b"\
                    \x0a\x0a\0\x0bdescription\x08\0\x09translate\0#instrument.minecraf\
                    t.sing_goat_horn\0\x06\0\x05range@p\0\0\0\0\0\0\x08\0\x0bsound_event\0 m\
                    inecraft:item.goat_horn.sound.1\x06\0\x0cuse_duration@\x1c\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "yearn_goat_horn",
                data: b"\
                    \x0a\x0a\0\x0bdescription\x08\0\x09translate\0$instrument.minecraf\
                    t.yearn_goat_horn\0\x06\0\x05range@p\0\0\0\0\0\0\x08\0\x0bsound_event\0 m\
                    inecraft:item.goat_horn.sound.6\x06\0\x0cuse_duration@\x1c\0\0\0\0\0\0\0",
            },
        ],
    },
    StaticRegistry {
        registry_id: "enchantment",
        entries: &[
            StaticRegistryEntry {
                name: "aqua_affinity",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x04\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0#enchantment.minecraft.aqua_affinity\0\x0a\0\x07effects\x09\
                    \0\x14minecraft:attributes\x0a\0\0\0\x01\x0a\0\x06amount\x06\0\x04\
                    base@\x10\0\0\0\0\0\0\x06\0\x15per_level_above_first@\x10\0\0\0\0\0\0\x08\
                    \0\x04type\0\x10minecraft:linear\0\x08\0\x09attribute\0 minecraf\
                    t:submerged_mining_speed\x08\0\x02id\0#minecraft:enchantment.aqua_aff\
                    inity\x08\0\x09operation\0\x14add_multiplied_total\0\0\x0a\0\x08m\
                    ax_cost\x03\0\x04base\0\0\0)\x03\0\x15per_level_above_first\0\0\0\0\0\x03\0\
                    \x09max_level\0\0\0\x01\x0a\0\x08min_cost\x03\0\x04base\0\0\0\x01\x03\0\x15per_leve\
                    l_above_first\0\0\0\0\0\x09\0\x05slots\x08\0\0\0\x01\0\x04head\x08\
                    \0\x0fsupported_items\0!#minecraft:enchantable/head_armor\x03\0\x06weig\
                    ht\0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "bane_of_arthropods",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x02\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0(enchantment.minecraft.bane_of_arthropods\0\x0a\0\x07effe\
                    cts\x09\0\x10minecraft:damage\x0a\0\0\0\x01\x0a\0\x06effect\x08\0\x04type\0\x0dminec\
                    raft:add\x0a\0\x05value\x06\0\x04base@\x04\0\0\0\0\0\0\x06\0\x15per_leve\
                    l_above_first@\x04\0\0\0\0\0\0\x08\0\x04type\0\x10minecraft:linea\
                    r\0\0\x0a\0\x0crequirements\x08\0\x06entity\0\x04this\x0a\0\x09p\
                    redicate\x08\0\x15minecraft:entity_type\0*#minecraft:sensitive_t\
                    o_bane_of_arthropods\0\x08\0\x04type\0\x1bminecraft:entity_propert\
                    ies\0\0\x09\0\x15minecraft:post_attack\x0a\0\0\0\x01\x08\0\x08aff\
                    ected\0\x06victim\x0a\0\x06effect\x06\0\x0dmax_amplifier@\x08\0\0\0\0\0\0\x0a\0\x0cmax\
                    _duration\x06\0\x04base?\xf8\0\0\0\0\0\0\x06\0\x15per_level_abov\
                    e_first?\xe0\0\0\0\0\0\0\x08\0\x04type\0\x10minecraft:linear\0\x06\0\x0dmin_a\
                    mplifier@\x08\0\0\0\0\0\0\x06\0\x0cmin_duration?\xf8\0\0\0\0\0\0\x08\
                    \0\x08to_apply\0\x12minecraft:slowness\x08\0\x04type\0\x1aminecraf\
                    t:apply_mob_effect\0\x08\0\x09enchanted\0\x08attacker\x0a\0\x0creq\
                    uirements\x09\0\x05terms\x0a\0\0\0\x02\x08\0\x06entity\0\x04this\x0a\
                    \0\x09predicate\x08\0\x15minecraft:entity_type\0*#minecraft:sensit\
                    ive_to_bane_of_arthropods\0\x08\0\x04type\0\x1bminecraft:entity_\
                    properties\0\x0a\0\x09predicate\x01\0\x09is_direct\x01\0\x08\0\x04\
                    type\0\"minecraft:damage_source_properties\0\x08\0\x04type\0\x10mi\
                    necraft:all_of\0\0\0\x08\0\x0dexclusive_set\0\x1f#minecraft:exclu\
                    sive_set/damage\x0a\0\x08max_cost\x03\0\x04base\0\0\0\x19\x03\0\x15per_leve\
                    l_above_first\0\0\0\x08\0\x03\0\x09max_level\0\0\0\x05\x0a\0\x08m\
                    in_cost\x03\0\x04base\0\0\0\x05\x03\0\x15per_level_above_first\0\0\0\x08\
                    \0\x08\0\x0dprimary_items\0##minecraft:enchantable/melee_weapon\x09\0\x05\
                    slots\x08\0\0\0\x01\0\x08mainhand\x08\0\x0fsupported_items\0\x1d#\
                    minecraft:enchantable/weapon\x03\0\x06weight\0\0\0\x05\0",
            },
            StaticRegistryEntry {
                name: "binding_curse",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x08\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0#enchantment.minecraft.binding_curse\0\x0a\0\x07effects\x0a\
                    \0\x1eminecraft:prevent_armor_change\0\0\x0a\0\x08max_cost\x03\0\x04b\
                    ase\0\0\02\x03\0\x15per_level_above_first\0\0\0\0\0\x03\0\x09max_l\
                    evel\0\0\0\x01\x0a\0\x08min_cost\x03\0\x04base\0\0\0\x19\x03\0\x15per_leve\
                    l_above_first\0\0\0\0\0\x09\0\x05slots\x08\0\0\0\x01\0\x05armor\x08\0\x0f\
                    supported_items\0!#minecraft:enchantable/equippable\x03\0\x06weig\
                    ht\0\0\0\x01\0",
            },
            StaticRegistryEntry {
                name: "blast_protection",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x04\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0&enchantment.minecraft.blast_protection\0\x0a\0\x07effe\
                    cts\x09\0\x14minecraft:attributes\x0a\0\0\0\x01\x0a\0\x06amount\x06\0\x04\
                    base?\xc3333333\x06\0\x15per_level_above_first?\xc3333333\x08\0\x04type\0\x10mi\
                    necraft:linear\0\x08\0\x09attribute\0(minecraft:explosion_knockback\
                    _resistance\x08\0\x02id\0&minecraft:enchantment.blast_protection\
                    \x08\0\x09operation\0\x09add_value\0\x09\0\x1bminecraft:damage_p\
                    rotection\x0a\0\0\0\x01\x0a\0\x06effect\x08\0\x04type\0\x0dminec\
                    raft:add\x0a\0\x05value\x06\0\x04base@\0\0\0\0\0\0\0\x06\0\x15per_leve\
                    l_above_first@\0\0\0\0\0\0\0\x08\0\x04type\0\x10minecraft:linear\0\0\x0a\
                    \0\x0crequirements\x0a\0\x09predicate\x09\0\x04tags\x0a\0\0\0\x02\x01\0\
                    \x08expected\x01\x08\0\x02id\0\x17#minecraft:is_explosion\0\x01\0\x08e\
                    xpected\0\x08\0\x02id\0##minecraft:bypasses_invulnerability\0\0\x08\0\
                    \x04type\0\"minecraft:damage_source_properties\0\0\0\x08\0\x0dexclu\
                    sive_set\0\x1e#minecraft:exclusive_set/armor\x0a\0\x08max_cost\x03\0\x04b\
                    ase\0\0\0\x0d\x03\0\x15per_level_above_first\0\0\0\x08\0\x03\0\x09max_l\
                    evel\0\0\0\x04\x0a\0\x08min_cost\x03\0\x04base\0\0\0\x05\x03\0\x15per_leve\
                    l_above_first\0\0\0\x08\0\x09\0\x05slots\x08\0\0\0\x01\0\x05armor\
                    \x08\0\x0fsupported_items\0\x1c#minecraft:enchantable/armor\x03\0\x06weig\
                    ht\0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "breach",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x04\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0\x1cenchantment.minecraft.breach\0\x0a\0\x07effects\x09\
                    \0\x1dminecraft:armor_effectiveness\x0a\0\0\0\x01\x0a\0\x06effect\x08\0\x04type\0\x0dminec\
                    raft:add\x0a\0\x05value\x06\0\x04base\xbf\xc3333333\x06\0\x15per_leve\
                    l_above_first\xbf\xc3333333\x08\0\x04type\0\x10minecraft:linear\0\0\0\0\x08\
                    \0\x0dexclusive_set\0\x1f#minecraft:exclusive_set/damage\x0a\0\x08m\
                    ax_cost\x03\0\x04base\0\0\0A\x03\0\x15per_level_above_first\0\0\0\x09\
                    \0\x03\0\x09max_level\0\0\0\x04\x0a\0\x08min_cost\x03\0\x04base\0\0\0\x0f\x03\0\x15per_leve\
                    l_above_first\0\0\0\x09\0\x09\0\x05slots\x08\0\0\0\x01\0\x08mainh\
                    and\x08\0\x0fsupported_items\0\x1b#minecraft:enchantable/mace\x03\0\x06weig\
                    ht\0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "channeling",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x08\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0 enchantment.minecraft.channeling\0\x0a\0\x07effects\x09\
                    \0\x13minecraft:hit_block\x0a\0\0\0\x01\x0a\0\x06effect\x09\0\x07effe\
                    cts\x0a\0\0\0\x02\x08\0\x06entity\0\x18minecraft:lightning_bolt\x08\0\
                    \x04type\0\x17minecraft:summon_entity\0\x06\0\x05pitch?\xf0\0\0\0\
                    \0\0\0\x08\0\x05sound\0\x1eminecraft:item.trident.thunder\x08\0\x04\
                    type\0\x14minecraft:play_sound\x06\0\x06volume@\x14\0\0\0\0\0\0\0\x08\
                    \0\x04type\0\x10minecraft:all_of\0\x0a\0\x0crequirements\x09\0\x05term\
                    s\x0a\0\0\0\x03\x01\0\x0athundering\x01\x08\0\x04type\0\x17minec\
                    raft:weather_check\0\x08\0\x06entity\0\x04this\x0a\0\x09predicate\x08\0\x15minec\
                    raft:entity_type\0\x11minecraft:trident\0\x08\0\x04type\0\x1bminec\
                    raft:entity_properties\0\x0a\0\x09predicate\x0a\0\x05block\x08\0\x06b\
                    locks\0\x19#minecraft:lightning_rods\0\x01\0\x0bcan_see_sky\x01\0\x08\
                    \0\x04type\0\x18minecraft:location_check\0\x08\0\x04type\0\x10mi\
                    necraft:all_of\0\0\x09\0\x15minecraft:post_attack\x0a\0\0\0\x01\x08\0\x08\
                    affected\0\x06victim\x0a\0\x06effect\x09\0\x07effects\x0a\0\0\0\x02\x08\0\
                    \x06entity\0\x18minecraft:lightning_bolt\x08\0\x04type\0\x17minec\
                    raft:summon_entity\0\x06\0\x05pitch?\xf0\0\0\0\0\0\0\x08\0\x05sound\0\
                    \x1eminecraft:item.trident.thunder\x08\0\x04type\0\x14minecraft:pla\
                    y_sound\x06\0\x06volume@\x14\0\0\0\0\0\0\0\x08\0\x04type\0\x10mi\
                    necraft:all_of\0\x08\0\x09enchanted\0\x08attacker\x0a\0\x0crequire\
                    ments\x09\0\x05terms\x0a\0\0\0\x03\x01\0\x0athundering\x01\x08\0\x04\
                    type\0\x17minecraft:weather_check\0\x08\0\x06entity\0\x04this\x0a\
                    \0\x09predicate\x0a\0\x12minecraft:location\x01\0\x0bcan_see_sky\x01\
                    \0\0\x08\0\x04type\0\x1bminecraft:entity_properties\0\x08\0\x06e\
                    ntity\0\x0fdirect_attacker\x0a\0\x09predicate\x08\0\x15minecraft:ent\
                    ity_type\0\x11minecraft:trident\0\x08\0\x04type\0\x1bminecraft:ent\
                    ity_properties\0\x08\0\x04type\0\x10minecraft:all_of\0\0\0\x0a\0\x08m\
                    ax_cost\x03\0\x04base\0\0\02\x03\0\x15per_level_above_first\0\0\0\0\0\x03\0\
                    \x09max_level\0\0\0\x01\x0a\0\x08min_cost\x03\0\x04base\0\0\0\x19\x03\0\x15per_leve\
                    l_above_first\0\0\0\0\0\x09\0\x05slots\x08\0\0\0\x01\0\x08mainhand\
                    \x08\0\x0fsupported_items\0\x1e#minecraft:enchantable/trident\x03\0\
                    \x06weight\0\0\0\x01\0",
            },
            StaticRegistryEntry {
                name: "density",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x02\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0\x1denchantment.minecraft.density\0\x0a\0\x07effects\x09\
                    \0'minecraft:smash_damage_per_fallen_block\x0a\0\0\0\x01\x0a\0\x06ef\
                    fect\x08\0\x04type\0\x0dminecraft:add\x0a\0\x05value\x06\0\x04base?\xe0\0\0\0\0\0\0\x06\0\x15\
                    per_level_above_first?\xe0\0\0\0\0\0\0\x08\0\x04type\0\x10minecraf\
                    t:linear\0\0\0\0\x08\0\x0dexclusive_set\0\x1f#minecraft:exclusive_s\
                    et/damage\x0a\0\x08max_cost\x03\0\x04base\0\0\0\x19\x03\0\x15per_leve\
                    l_above_first\0\0\0\x08\0\x03\0\x09max_level\0\0\0\x05\x0a\0\x08m\
                    in_cost\x03\0\x04base\0\0\0\x05\x03\0\x15per_level_above_first\0\0\0\x08\
                    \0\x09\0\x05slots\x08\0\0\0\x01\0\x08mainhand\x08\0\x0fsupported_it\
                    ems\0\x1b#minecraft:enchantable/mace\x03\0\x06weight\0\0\0\x05\0",
            },
            StaticRegistryEntry {
                name: "depth_strider",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x04\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0#enchantment.minecraft.depth_strider\0\x0a\0\x07effects\x09\
                    \0\x14minecraft:attributes\x0a\0\0\0\x01\x0a\0\x06amount\x06\0\x04\
                    base?\xd5UU\\}\xdaK\x06\0\x15per_level_above_first?\xd5UU\\}\xdaK\
                    \x08\0\x04type\0\x10minecraft:linear\0\x08\0\x09attribute\0#minec\
                    raft:water_movement_efficiency\x08\0\x02id\0#minecraft:enchantment.d\
                    epth_strider\x08\0\x09operation\0\x09add_value\0\0\x08\0\x0dexclu\
                    sive_set\0\x1e#minecraft:exclusive_set/boots\x0a\0\x08max_cost\x03\0\x04b\
                    ase\0\0\0\x19\x03\0\x15per_level_above_first\0\0\0\x0a\0\x03\0\x09max_l\
                    evel\0\0\0\x03\x0a\0\x08min_cost\x03\0\x04base\0\0\0\x0a\x03\0\x15per_leve\
                    l_above_first\0\0\0\x0a\0\x09\0\x05slots\x08\0\0\0\x01\0\x04feet\x08\
                    \0\x0fsupported_items\0!#minecraft:enchantable/foot_armor\x03\0\x06weig\
                    ht\0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "efficiency",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x01\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0 enchantment.minecraft.efficiency\0\x0a\0\x07effects\x09\
                    \0\x14minecraft:attributes\x0a\0\0\0\x01\x0a\0\x06amount\x06\0\x05\
                    added?\xf0\0\0\0\0\0\0\x08\0\x04type\0\x18minecraft:levels_squared\0\x08\
                    \0\x09attribute\0\x1bminecraft:mining_efficiency\x08\0\x02id\0 minec\
                    raft:enchantment.efficiency\x08\0\x09operation\0\x09add_value\0\0\x0a\0\x08m\
                    ax_cost\x03\0\x04base\0\0\03\x03\0\x15per_level_above_first\0\0\0\x0a\0\x03\0\x09max_l\
                    evel\0\0\0\x05\x0a\0\x08min_cost\x03\0\x04base\0\0\0\x01\x03\0\x15per_leve\
                    l_above_first\0\0\0\x0a\0\x09\0\x05slots\x08\0\0\0\x01\0\x08mainh\
                    and\x08\0\x0fsupported_items\0\x1d#minecraft:enchantable/mining\x03\0\x06weig\
                    ht\0\0\0\x0a\0",
            },
            StaticRegistryEntry {
                name: "feather_falling",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x02\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0%enchantment.minecraft.feather_falling\0\x0a\0\x07effects\x09\
                    \0\x1bminecraft:damage_protection\x0a\0\0\0\x01\x0a\0\x06effect\x08\0\x04type\0\x0dminec\
                    raft:add\x0a\0\x05value\x06\0\x04base@\x08\0\0\0\0\0\0\x06\0\x15per_leve\
                    l_above_first@\x08\0\0\0\0\0\0\x08\0\x04type\0\x10minecraft:linea\
                    r\0\0\x0a\0\x0crequirements\x0a\0\x09predicate\x09\0\x04tags\x0a\
                    \0\0\0\x02\x01\0\x08expected\x01\x08\0\x02id\0\x12#minecraft:is_fall\
                    \0\x01\0\x08expected\0\x08\0\x02id\0##minecraft:bypasses_invulnera\
                    bility\0\0\x08\0\x04type\0\"minecraft:damage_source_properties\0\
                    \0\0\x0a\0\x08max_cost\x03\0\x04base\0\0\0\x0b\x03\0\x15per_leve\
                    l_above_first\0\0\0\x06\0\x03\0\x09max_level\0\0\0\x04\x0a\0\x08m\
                    in_cost\x03\0\x04base\0\0\0\x05\x03\0\x15per_level_above_first\0\0\0\x06\0\x09\0\x05slots\x08\
                    \0\0\0\x01\0\x05armor\x08\0\x0fsupported_items\0!#minecraft:encha\
                    ntable/foot_armor\x03\0\x06weight\0\0\0\x05\0",
            },
            StaticRegistryEntry {
                name: "fire_aspect",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x04\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0!enchantment.minecraft.fire_aspect\0\x0a\0\x07effects\x09\
                    \0\x15minecraft:post_attack\x0a\0\0\0\x01\x08\0\x08affected\0\x06\
                    victim\x0a\0\x06effect\x0a\0\x08duration\x06\0\x04base@\x10\0\0\0\0\0\0\x06\0\x15per_leve\
                    l_above_first@\x10\0\0\0\0\0\0\x08\0\x04type\0\x10minecraft:linea\
                    r\0\x08\0\x04type\0\x10minecraft:ignite\0\x08\0\x09enchanted\0\x08\
                    attacker\x0a\0\x0crequirements\x0a\0\x09predicate\x01\0\x09is_di\
                    rect\x01\0\x08\0\x04type\0\"minecraft:damage_source_properties\0\
                    \0\0\x0a\0\x08max_cost\x03\0\x04base\0\0\0<\x03\0\x15per_level_abov\
                    e_first\0\0\0\x14\0\x03\0\x09max_level\0\0\0\x02\x0a\0\x08min_co\
                    st\x03\0\x04base\0\0\0\x0a\x03\0\x15per_level_above_first\0\0\0\x14\0\x08\0\x0d\
                    primary_items\0##minecraft:enchantable/melee_weapon\x09\0\x05slots\x08\0\
                    \0\0\x01\0\x08mainhand\x08\0\x0fsupported_items\0\"#minecraft:enc\
                    hantable/fire_aspect\x03\0\x06weight\0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "fire_protection",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x02\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0%enchantment.minecraft.fire_protection\0\x0a\0\x07effects\x09\
                    \0\x14minecraft:attributes\x0a\0\0\0\x01\x0a\0\x06amount\x06\0\x04\
                    base\xbf\xc3333333\x06\0\x15per_level_above_first\xbf\xc3333333\x08\0\x04type\0\x10mi\
                    necraft:linear\0\x08\0\x09attribute\0\x16minecraft:burning_time\x08\
                    \0\x02id\0%minecraft:enchantment.fire_protection\x08\0\x09operation\
                    \0\x13add_multiplied_base\0\x09\0\x1bminecraft:damage_protection\
                    \x0a\0\0\0\x01\x0a\0\x06effect\x08\0\x04type\0\x0dminecraft:add\x0a\
                    \0\x05value\x06\0\x04base@\0\0\0\0\0\0\0\x06\0\x15per_level_abov\
                    e_first@\0\0\0\0\0\0\0\x08\0\x04type\0\x10minecraft:linear\0\0\x0a\
                    \0\x0crequirements\x0a\0\x09predicate\x09\0\x04tags\x0a\0\0\0\x02\x01\0\
                    \x08expected\x01\x08\0\x02id\0\x12#minecraft:is_fire\0\x01\0\x08e\
                    xpected\0\x08\0\x02id\0##minecraft:bypasses_invulnerability\0\0\x08\0\
                    \x04type\0\"minecraft:damage_source_properties\0\0\0\x08\0\x0dexclu\
                    sive_set\0\x1e#minecraft:exclusive_set/armor\x0a\0\x08max_cost\x03\0\x04b\
                    ase\0\0\0\x12\x03\0\x15per_level_above_first\0\0\0\x08\0\x03\0\x09max_l\
                    evel\0\0\0\x04\x0a\0\x08min_cost\x03\0\x04base\0\0\0\x0a\x03\0\x15per_leve\
                    l_above_first\0\0\0\x08\0\x09\0\x05slots\x08\0\0\0\x01\0\x05armor\
                    \x08\0\x0fsupported_items\0\x1c#minecraft:enchantable/armor\x03\0\x06weig\
                    ht\0\0\0\x05\0",
            },
            StaticRegistryEntry {
                name: "flame",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x04\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0\x1benchantment.minecraft.flame\0\x0a\0\x07effects\x09\0\x1cm\
                    inecraft:projectile_spawned\x0a\0\0\0\x01\x0a\0\x06effect\x06\0\x08\
                    duration@Y\0\0\0\0\0\0\x08\0\x04type\0\x10minecraft:ignite\0\0\0\x0a\0\x08m\
                    ax_cost\x03\0\x04base\0\0\02\x03\0\x15per_level_above_first\0\0\0\0\0\x03\0\
                    \x09max_level\0\0\0\x01\x0a\0\x08min_cost\x03\0\x04base\0\0\0\x14\x03\0\
                    \x15per_level_above_first\0\0\0\0\0\x09\0\x05slots\x08\0\0\0\x01\0\x08m\
                    ainhand\x08\0\x0fsupported_items\0\x1a#minecraft:enchantable/bow\x03\
                    \0\x06weight\0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "fortune",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x04\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0\x1denchantment.minecraft.fortune\0\x08\0\x0dexclusive_s\
                    et\0\x1f#minecraft:exclusive_set/mining\x0a\0\x08max_cost\x03\0\x04b\
                    ase\0\0\0A\x03\0\x15per_level_above_first\0\0\0\x09\0\x03\0\x09max_l\
                    evel\0\0\0\x03\x0a\0\x08min_cost\x03\0\x04base\0\0\0\x0f\x03\0\x15per_leve\
                    l_above_first\0\0\0\x09\0\x09\0\x05slots\x08\0\0\0\x01\0\x08mainh\
                    and\x08\0\x0fsupported_items\0\"#minecraft:enchantable/mining_loot\x03\0\
                    \x06weight\0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "frost_walker",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x04\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0\"enchantment.minecraft.frost_walker\0\x0a\0\x07effects\x09\
                    \0\x19minecraft:damage_immunity\x0a\0\0\0\x01\x0a\0\x06effect\0\x0a\0\
                    \x0crequirements\x0a\0\x09predicate\x09\0\x04tags\x0a\0\0\0\x02\x01\0\
                    \x08expected\x01\x08\0\x02id\0\x1d#minecraft:burn_from_stepping\0\x01\0\x08e\
                    xpected\0\x08\0\x02id\0##minecraft:bypasses_invulnerability\0\0\x08\0\
                    \x04type\0\"minecraft:damage_source_properties\0\0\x09\0\x1aminec\
                    raft:location_changed\x0a\0\0\0\x01\x0a\0\x06effect\x0a\0\x0bblock_state\
                    \x08\0\x02id\0\x15minecraft:frosted_ice\x0a\0\x0aproperties\x08\0\x03ag\
                    e\0\x010\0\0\x06\0\x06height?\xf0\0\0\0\0\0\0\x09\0\x06offset\x03\
                    \0\0\0\x03\0\0\0\0\xff\xff\xff\xff\0\0\0\0\x0a\0\x09predicate\x09\0\x0apr\
                    edicates\x0a\0\0\0\x04\x09\0\x06offset\x03\0\0\0\x03\0\0\0\0\0\0\0\x01\0\0\0\0\x08\
                    \0\x03tag\0\x0dminecraft:air\x08\0\x04type\0\x1cminecraft:matchin\
                    g_block_tag\0\x08\0\x06blocks\0\x0fminecraft:water\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x08\0\x06fluids\0\x0fminecraft:water\x0a\
                    \0\x05state\x08\0\x06source\0\x04true\0\x08\0\x04type\0\x19minec\
                    raft:matching_fluids\0\x08\0\x04type\0\x16minecraft:unobstructed\0\x08\
                    \0\x04type\0\x10minecraft:all_of\0\x0a\0\x06radius\x06\0\x03max@0\
                    \0\0\0\0\0\0\x06\0\x03min\0\0\0\0\0\0\0\0\x08\0\x04type\0\x11minec\
                    raft:clamped\x0a\0\x05value\x06\0\x04base@\x08\0\0\0\0\0\0\x06\0\x15per_leve\
                    l_above_first?\xf0\0\0\0\0\0\0\x08\0\x04type\0\x10minecraft:linea\
                    r\0\0\x08\0\x12trigger_game_event\0\x15minecraft:block_place\x08\0\x04\
                    type\0\x16minecraft:replace_disk\0\x0a\0\x0crequirements\x09\0\x05term\
                    s\x0a\0\0\0\x02\x08\0\x06entity\0\x04this\x0a\0\x09predicate\x0a\0\
                    \x0fminecraft:flags\x01\0\x0cis_on_ground\x01\0\0\x08\0\x04type\0\x1bminec\
                    raft:entity_properties\0\x0a\0\x04term\x08\0\x06entity\0\x04this\x0a\
                    \0\x09predicate\x0a\0\x11minecraft:vehicle\0\0\x08\0\x04type\0\x1bminec\
                    raft:entity_properties\0\x08\0\x04type\0\x12minecraft:inverted\0\x08\
                    \0\x04type\0\x10minecraft:all_of\0\0\0\x08\0\x0dexclusive_set\0\x1e#minec\
                    raft:exclusive_set/boots\x0a\0\x08max_cost\x03\0\x04base\0\0\0\x19\x03\0\x15per_leve\
                    l_above_first\0\0\0\x0a\0\x03\0\x09max_level\0\0\0\x02\x0a\0\x08m\
                    in_cost\x03\0\x04base\0\0\0\x0a\x03\0\x15per_level_above_first\0\0\0\x0a\0\x09\0\x05slots\x08\
                    \0\0\0\x01\0\x04feet\x08\0\x0fsupported_items\0!#minecraft:encha\
                    ntable/foot_armor\x03\0\x06weight\0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "impaling",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x04\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0\x1eenchantment.minecraft.impaling\0\x0a\0\x07effects\x09\
                    \0\x10minecraft:damage\x0a\0\0\0\x01\x0a\0\x06effect\x08\0\x04type\0\x0dminec\
                    raft:add\x0a\0\x05value\x06\0\x04base@\x04\0\0\0\0\0\0\x06\0\x15per_leve\
                    l_above_first@\x04\0\0\0\0\0\0\x08\0\x04type\0\x10minecraft:linea\
                    r\0\0\x0a\0\x0crequirements\x08\0\x06entity\0\x04this\x0a\0\x09p\
                    redicate\x08\0\x15minecraft:entity_type\0 #minecraft:sensitive_t\
                    o_impaling\0\x08\0\x04type\0\x1bminecraft:entity_properties\0\0\0\
                    \x08\0\x0dexclusive_set\0\x1f#minecraft:exclusive_set/damage\x0a\0\x08m\
                    ax_cost\x03\0\x04base\0\0\0\x15\x03\0\x15per_level_above_first\0\0\0\x08\
                    \0\x03\0\x09max_level\0\0\0\x05\x0a\0\x08min_cost\x03\0\x04base\0\0\0\x01\x03\0\x15per_leve\
                    l_above_first\0\0\0\x08\0\x09\0\x05slots\x08\0\0\0\x01\0\x08mainh\
                    and\x08\0\x0fsupported_items\0\x1e#minecraft:enchantable/trident\
                    \x03\0\x06weight\0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "infinity",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x08\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0\x1eenchantment.minecraft.infinity\0\x0a\0\x07effects\x09\
                    \0\x12minecraft:ammo_use\x0a\0\0\0\x01\x0a\0\x06effect\x08\0\x04type\0\x0dminec\
                    raft:set\x06\0\x05value\0\0\0\0\0\0\0\0\0\x0a\0\x0crequirements\x0a\
                    \0\x09predicate\x08\0\x05items\0\x0fminecraft:arrow\0\x08\0\x04type\0\x14m\
                    inecraft:match_tool\0\0\0\x08\0\x0dexclusive_set\0\x1c#minecraft:exc\
                    lusive_set/bow\x0a\0\x08max_cost\x03\0\x04base\0\0\02\x03\0\x15per_leve\
                    l_above_first\0\0\0\0\0\x03\0\x09max_level\0\0\0\x01\x0a\0\x08min\
                    _cost\x03\0\x04base\0\0\0\x14\x03\0\x15per_level_above_first\0\0\0\0\0\x09\
                    \0\x05slots\x08\0\0\0\x01\0\x08mainhand\x08\0\x0fsupported_items\0\x1a#minec\
                    raft:enchantable/bow\x03\0\x06weight\0\0\0\x01\0",
            },
            StaticRegistryEntry {
                name: "knockback",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x02\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0\x1fenchantment.minecraft.knockback\0\x0a\0\x07effects\x09\
                    \0\x13minecraft:knockback\x0a\0\0\0\x01\x0a\0\x06effect\x08\0\x04type\0\x0dminec\
                    raft:add\x0a\0\x05value\x06\0\x04base?\xf0\0\0\0\0\0\0\x06\0\x15per_leve\
                    l_above_first?\xf0\0\0\0\0\0\0\x08\0\x04type\0\x10minecraft:linea\
                    r\0\0\0\0\x0a\0\x08max_cost\x03\0\x04base\0\0\07\x03\0\x15per_leve\
                    l_above_first\0\0\0\x14\0\x03\0\x09max_level\0\0\0\x02\x0a\0\x08m\
                    in_cost\x03\0\x04base\0\0\0\x05\x03\0\x15per_level_above_first\0\0\0\x14\0\x09\0\x05slots\x08\
                    \0\0\0\x01\0\x08mainhand\x08\0\x0fsupported_items\0##minecraft:enc\
                    hantable/melee_weapon\x03\0\x06weight\0\0\0\x05\0",
            },
            StaticRegistryEntry {
                name: "looting",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x04\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0\x1denchantment.minecraft.looting\0\x0a\0\x07effects\x09\
                    \0\x19minecraft:equipment_drops\x0a\0\0\0\x01\x0a\0\x06effect\x08\0\x04type\0\x0dminec\
                    raft:add\x0a\0\x05value\x06\0\x04base?\x84z\xe1G\xae\x14{\x06\0\x15per_leve\
                    l_above_first?\x84z\xe1G\xae\x14{\x08\0\x04type\0\x10minecraft:lin\
                    ear\0\0\x08\0\x09enchanted\0\x08attacker\x0a\0\x0crequirements\x08\
                    \0\x06entity\0\x08attacker\x0a\0\x09predicate\x08\0\x15minecraft:ent\
                    ity_type\0\x10minecraft:player\0\x08\0\x04type\0\x1bminecraft:ent\
                    ity_properties\0\0\0\x0a\0\x08max_cost\x03\0\x04base\0\0\0A\x03\0\x15\
                    per_level_above_first\0\0\0\x09\0\x03\0\x09max_level\0\0\0\x03\x0a\
                    \0\x08min_cost\x03\0\x04base\0\0\0\x0f\x03\0\x15per_level_above_f\
                    irst\0\0\0\x09\0\x09\0\x05slots\x08\0\0\0\x01\0\x08mainhand\x08\0\x0fsup\
                    ported_items\0##minecraft:enchantable/melee_weapon\x03\0\x06weig\
                    ht\0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "loyalty",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x02\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0\x1denchantment.minecraft.loyalty\0\x0a\0\x07effects\x09\
                    \0%minecraft:trident_return_acceleration\x0a\0\0\0\x01\x0a\0\x06ef\
                    fect\x08\0\x04type\0\x0dminecraft:add\x0a\0\x05value\x06\0\x04base?\xf0\
                    \0\0\0\0\0\0\x06\0\x15per_level_above_first?\xf0\0\0\0\0\0\0\x08\
                    \0\x04type\0\x10minecraft:linear\0\0\0\0\x0a\0\x08max_cost\x03\0\x04b\
                    ase\0\0\02\x03\0\x15per_level_above_first\0\0\0\0\0\x03\0\x09max_l\
                    evel\0\0\0\x03\x0a\0\x08min_cost\x03\0\x04base\0\0\0\x0c\x03\0\x15per_leve\
                    l_above_first\0\0\0\x07\0\x09\0\x05slots\x08\0\0\0\x01\0\x08mainh\
                    and\x08\0\x0fsupported_items\0\x1e#minecraft:enchantable/trident\
                    \x03\0\x06weight\0\0\0\x05\0",
            },
            StaticRegistryEntry {
                name: "luck_of_the_sea",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x04\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0%enchantment.minecraft.luck_of_the_sea\0\x0a\0\x07effects\x09\
                    \0\x1cminecraft:fishing_luck_bonus\x0a\0\0\0\x01\x0a\0\x06effect\x08\0\x04type\0\x0dminec\
                    raft:add\x0a\0\x05value\x06\0\x04base?\xf0\0\0\0\0\0\0\x06\0\x15per_leve\
                    l_above_first?\xf0\0\0\0\0\0\0\x08\0\x04type\0\x10minecraft:linea\
                    r\0\0\0\0\x0a\0\x08max_cost\x03\0\x04base\0\0\0A\x03\0\x15per_leve\
                    l_above_first\0\0\0\x09\0\x03\0\x09max_level\0\0\0\x03\x0a\0\x08\
                    min_cost\x03\0\x04base\0\0\0\x0f\x03\0\x15per_level_above_first\0\0\0\x09\
                    \0\x09\0\x05slots\x08\0\0\0\x01\0\x08mainhand\x08\0\x0fsupported_it\
                    ems\0\x1e#minecraft:enchantable/fishing\x03\0\x06weight\0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "lunge",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x02\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0\x1benchantment.minecraft.lunge\0\x0a\0\x07effects\x09\0\x1eminec\
                    raft:post_piercing_attack\x0a\0\0\0\x01\x0a\0\x06effect\x09\0\x07effe\
                    cts\x0a\0\0\0\x04\x06\0\x06amount?\xf0\0\0\0\0\0\0\x08\0\x04type\0\x1cminec\
                    raft:change_item_damage\0\x0a\0\x06amount\x06\0\x04base@\x10\0\0\0\0\0\0\x06\0\x15per_leve\
                    l_above_first@\x10\0\0\0\0\0\0\x08\0\x04type\0\x10minecraft:linea\
                    r\0\x08\0\x04type\0\x1aminecraft:apply_exhaustion\0\x09\0\x10coor\
                    dinate_scale\x06\0\0\0\x03?\xf0\0\0\0\0\0\0\0\0\0\0\0\0\0\0?\xf0\
                    \0\0\0\0\0\0\x09\0\x09direction\x06\0\0\0\x03\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0?\xf0\
                    \0\0\0\0\0\0\x0a\0\x09magnitude\x06\0\x04base?\xddO\xdf;dZ\x1d\x06\0\x15per_leve\
                    l_above_first?\xddO\xdf;dZ\x1d\x08\0\x04type\0\x10minecraft:linea\
                    r\0\x08\0\x04type\0\x17minecraft:apply_impulse\0\x06\0\x05pitch?\xf0\0\
                    \0\0\0\0\0\x09\0\x05sound\x08\0\0\0\x03\0\x1cminecraft:item.spear.lu\
                    nge_1\0\x1cminecraft:item.spear.lunge_2\0\x1cminecraft:item.spear.lu\
                    nge_3\x08\0\x04type\0\x14minecraft:play_sound\x06\0\x06volume?\xf0\0\0\0\
                    \0\0\0\0\x08\0\x04type\0\x10minecraft:all_of\0\x0a\0\x0crequiremen\
                    ts\x09\0\x05terms\x0a\0\0\0\x04\x0a\0\x04term\x08\0\x06entity\0\x04this\x0a\
                    \0\x09predicate\x0a\0\x11minecraft:vehicle\0\0\x08\0\x04type\0\x1bminec\
                    raft:entity_properties\0\x08\0\x04type\0\x12minecraft:inverted\0\x08\
                    \0\x06entity\0\x04this\x0a\0\x09predicate\x0a\0\x0fminecraft:flags\x01\
                    \0\x0eis_fall_flying\0\0\0\x08\0\x04type\0\x1bminecraft:entity_prop\
                    erties\0\x08\0\x06entity\0\x04this\x0a\0\x09predicate\x0a\0\x0fmi\
                    necraft:flags\x01\0\x0bis_in_water\0\0\0\x08\0\x04type\0\x1bminec\
                    raft:entity_properties\0\x09\0\x05terms\x0a\0\0\0\x03\x0a\0\x04t\
                    erm\x08\0\x06entity\0\x04this\x0a\0\x09predicate\x0a\0\x1eminecraf\
                    t:type_specific/player\0\0\x08\0\x04type\0\x1bminecraft:entity_prop\
                    erties\0\x08\0\x04type\0\x12minecraft:inverted\0\x08\0\x06entity\0\
                    \x04this\x0a\0\x09predicate\x0a\0\x1eminecraft:type_specific/player\x09\0\x08g\
                    amemode\x08\0\0\0\x01\0\x08creative\0\0\x08\0\x04type\0\x1bminec\
                    raft:entity_properties\0\x08\0\x06entity\0\x04this\x0a\0\x09predicate\x0a\0\
                    \x1eminecraft:type_specific/player\x0a\0\x04food\x0a\0\x05level\x03\0\x03min\0\
                    \0\0\x07\0\0\0\0\x08\0\x04type\0\x1bminecraft:entity_properties\0\
                    \x08\0\x04type\0\x10minecraft:any_of\0\x08\0\x04type\0\x10minecraf\
                    t:all_of\0\0\0\x0a\0\x08max_cost\x03\0\x04base\0\0\0\x19\x03\0\x15per_leve\
                    l_above_first\0\0\0\x08\0\x03\0\x09max_level\0\0\0\x03\x0a\0\x08\
                    min_cost\x03\0\x04base\0\0\0\x05\x03\0\x15per_level_above_first\0\0\0\x08\
                    \0\x09\0\x05slots\x08\0\0\0\x01\0\x04hand\x08\0\x0fsupported_ite\
                    ms\0\x1c#minecraft:enchantable/lunge\x03\0\x06weight\0\0\0\x05\0",
            },
            StaticRegistryEntry {
                name: "lure",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x04\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0\x1aenchantment.minecraft.lure\0\x0a\0\x07effects\x09\0 minec\
                    raft:fishing_time_reduction\x0a\0\0\0\x01\x0a\0\x06effect\x08\0\x04type\0\x0dminec\
                    raft:add\x0a\0\x05value\x06\0\x04base@\x14\0\0\0\0\0\0\x06\0\x15per_leve\
                    l_above_first@\x14\0\0\0\0\0\0\x08\0\x04type\0\x10minecraft:linea\
                    r\0\0\0\0\x0a\0\x08max_cost\x03\0\x04base\0\0\0A\x03\0\x15per_leve\
                    l_above_first\0\0\0\x09\0\x03\0\x09max_level\0\0\0\x03\x0a\0\x08\
                    min_cost\x03\0\x04base\0\0\0\x0f\x03\0\x15per_level_above_first\0\0\0\x09\
                    \0\x09\0\x05slots\x08\0\0\0\x01\0\x08mainhand\x08\0\x0fsupported_it\
                    ems\0\x1e#minecraft:enchantable/fishing\x03\0\x06weight\0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "mending",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x04\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0\x1denchantment.minecraft.mending\0\x0a\0\x07effects\x09\
                    \0\x18minecraft:repair_with_xp\x0a\0\0\0\x01\x0a\0\x06effect\x06\0\
                    \x06factor@\0\0\0\0\0\0\0\x08\0\x04type\0\x12minecraft:multiply\0\0\0\x0a\0\x08m\
                    ax_cost\x03\0\x04base\0\0\0K\x03\0\x15per_level_above_first\0\0\0\x19\0\x03\
                    \0\x09max_level\0\0\0\x01\x0a\0\x08min_cost\x03\0\x04base\0\0\0\x19\x03\0\x15per_leve\
                    l_above_first\0\0\0\x19\0\x09\0\x05slots\x08\0\0\0\x01\0\x03any\x08\0\x0fsup\
                    ported_items\0!#minecraft:enchantable/durability\x03\0\x06weight\
                    \0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "multishot",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x04\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0\x1fenchantment.minecraft.multishot\0\x0a\0\x07effects\x09\
                    \0\x1aminecraft:projectile_count\x0a\0\0\0\x01\x0a\0\x06effect\x08\0\x04type\0\x0dminec\
                    raft:add\x0a\0\x05value\x06\0\x04base@\0\0\0\0\0\0\0\x06\0\x15per_leve\
                    l_above_first@\0\0\0\0\0\0\0\x08\0\x04type\0\x10minecraft:linear\0\0\0\x09\
                    \0\x1bminecraft:projectile_spread\x0a\0\0\0\x01\x0a\0\x06effect\x08\0\x04type\0\x0dminec\
                    raft:add\x0a\0\x05value\x06\0\x04base@$\0\0\0\0\0\0\x06\0\x15per_leve\
                    l_above_first@$\0\0\0\0\0\0\x08\0\x04type\0\x10minecraft:linear\0\0\0\0\x08\
                    \0\x0dexclusive_set\0!#minecraft:exclusive_set/crossbow\x0a\0\x08m\
                    ax_cost\x03\0\x04base\0\0\02\x03\0\x15per_level_above_first\0\0\0\0\0\x03\0\
                    \x09max_level\0\0\0\x01\x0a\0\x08min_cost\x03\0\x04base\0\0\0\x14\x03\0\
                    \x15per_level_above_first\0\0\0\0\0\x09\0\x05slots\x08\0\0\0\x01\0\x08m\
                    ainhand\x08\0\x0fsupported_items\0\x1f#minecraft:enchantable/cross\
                    bow\x03\0\x06weight\0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "piercing",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x01\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0\x1eenchantment.minecraft.piercing\0\x0a\0\x07effects\x09\
                    \0\x1dminecraft:projectile_piercing\x0a\0\0\0\x01\x0a\0\x06effect\x08\0\x04type\0\x0dminec\
                    raft:add\x0a\0\x05value\x06\0\x04base?\xf0\0\0\0\0\0\0\x06\0\x15per_leve\
                    l_above_first?\xf0\0\0\0\0\0\0\x08\0\x04type\0\x10minecraft:linea\
                    r\0\0\0\0\x08\0\x0dexclusive_set\0!#minecraft:exclusive_set/cross\
                    bow\x0a\0\x08max_cost\x03\0\x04base\0\0\02\x03\0\x15per_level_abov\
                    e_first\0\0\0\0\0\x03\0\x09max_level\0\0\0\x04\x0a\0\x08min_cost\
                    \x03\0\x04base\0\0\0\x01\x03\0\x15per_level_above_first\0\0\0\x0a\0\x09\0\x05slots\x08\0\
                    \0\0\x01\0\x08mainhand\x08\0\x0fsupported_items\0\x1f#minecraft:enc\
                    hantable/crossbow\x03\0\x06weight\0\0\0\x0a\0",
            },
            StaticRegistryEntry {
                name: "power",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x01\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0\x1benchantment.minecraft.power\0\x0a\0\x07effects\x09\0\x10mi\
                    necraft:damage\x0a\0\0\0\x01\x0a\0\x06effect\x08\0\x04type\0\x0dminec\
                    raft:add\x0a\0\x05value\x06\0\x04base?\xf0\0\0\0\0\0\0\x06\0\x15per_leve\
                    l_above_first?\xe0\0\0\0\0\0\0\x08\0\x04type\0\x10minecraft:linea\
                    r\0\0\x0a\0\x0crequirements\x08\0\x06entity\0\x0fdirect_attacker\x0a\0\x09p\
                    redicate\x08\0\x15minecraft:entity_type\0\x11#minecraft:arrows\0\x08\0\
                    \x04type\0\x1bminecraft:entity_properties\0\0\0\x0a\0\x08max_cost\
                    \x03\0\x04base\0\0\0\x10\x03\0\x15per_level_above_first\0\0\0\x0a\0\x03\0\x09max_l\
                    evel\0\0\0\x05\x0a\0\x08min_cost\x03\0\x04base\0\0\0\x01\x03\0\x15per_leve\
                    l_above_first\0\0\0\x0a\0\x09\0\x05slots\x08\0\0\0\x01\0\x08mainh\
                    and\x08\0\x0fsupported_items\0\x1a#minecraft:enchantable/bow\x03\
                    \0\x06weight\0\0\0\x0a\0",
            },
            StaticRegistryEntry {
                name: "projectile_protection",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x02\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0+enchantment.minecraft.projectile_protection\0\x0a\0\x07effe\
                    cts\x09\0\x1bminecraft:damage_protection\x0a\0\0\0\x01\x0a\0\x06ef\
                    fect\x08\0\x04type\0\x0dminecraft:add\x0a\0\x05value\x06\0\x04base@\0\0\
                    \0\0\0\0\0\x06\0\x15per_level_above_first@\0\0\0\0\0\0\0\x08\0\x04\
                    type\0\x10minecraft:linear\0\0\x0a\0\x0crequirements\x0a\0\x09predicate\x09\0\x04tags\x0a\
                    \0\0\0\x02\x01\0\x08expected\x01\x08\0\x02id\0\x18#minecraft:is_proj\
                    ectile\0\x01\0\x08expected\0\x08\0\x02id\0##minecraft:bypasses_invuln\
                    erability\0\0\x08\0\x04type\0\"minecraft:damage_source_properties\0\
                    \0\0\x08\0\x0dexclusive_set\0\x1e#minecraft:exclusive_set/armor\x0a\0\x08m\
                    ax_cost\x03\0\x04base\0\0\0\x09\x03\0\x15per_level_above_first\0\0\0\x06\0\x03\0\
                    \x09max_level\0\0\0\x04\x0a\0\x08min_cost\x03\0\x04base\0\0\0\x03\x03\
                    \0\x15per_level_above_first\0\0\0\x06\0\x09\0\x05slots\x08\0\0\0\x01\0\x05a\
                    rmor\x08\0\x0fsupported_items\0\x1c#minecraft:enchantable/armor\x03\0\x06weig\
                    ht\0\0\0\x05\0",
            },
            StaticRegistryEntry {
                name: "protection",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x01\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0 enchantment.minecraft.protection\0\x0a\0\x07effects\x09\
                    \0\x1bminecraft:damage_protection\x0a\0\0\0\x01\x0a\0\x06effect\x08\0\x04type\0\x0dminec\
                    raft:add\x0a\0\x05value\x06\0\x04base?\xf0\0\0\0\0\0\0\x06\0\x15per_leve\
                    l_above_first?\xf0\0\0\0\0\0\0\x08\0\x04type\0\x10minecraft:linea\
                    r\0\0\x0a\0\x0crequirements\x0a\0\x09predicate\x09\0\x04tags\x0a\
                    \0\0\0\x01\x01\0\x08expected\0\x08\0\x02id\0##minecraft:bypasses_\
                    invulnerability\0\0\x08\0\x04type\0\"minecraft:damage_source_prop\
                    erties\0\0\0\x08\0\x0dexclusive_set\0\x1e#minecraft:exclusive_set/\
                    armor\x0a\0\x08max_cost\x03\0\x04base\0\0\0\x0c\x03\0\x15per_leve\
                    l_above_first\0\0\0\x0b\0\x03\0\x09max_level\0\0\0\x04\x0a\0\x08m\
                    in_cost\x03\0\x04base\0\0\0\x01\x03\0\x15per_level_above_first\0\0\0\x0b\0\x09\
                    \0\x05slots\x08\0\0\0\x01\0\x05armor\x08\0\x0fsupported_items\0\x1c#\
                    minecraft:enchantable/armor\x03\0\x06weight\0\0\0\x0a\0",
            },
            StaticRegistryEntry {
                name: "punch",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x04\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0\x1benchantment.minecraft.punch\0\x0a\0\x07effects\x09\0\x13min\
                    ecraft:knockback\x0a\0\0\0\x01\x0a\0\x06effect\x08\0\x04type\0\x0dminec\
                    raft:add\x0a\0\x05value\x06\0\x04base?\xf0\0\0\0\0\0\0\x06\0\x15per_leve\
                    l_above_first?\xf0\0\0\0\0\0\0\x08\0\x04type\0\x10minecraft:linea\
                    r\0\0\x0a\0\x0crequirements\x08\0\x06entity\0\x0fdirect_attacker\x0a\0\x09p\
                    redicate\x08\0\x15minecraft:entity_type\0\x11#minecraft:arrows\0\x08\0\
                    \x04type\0\x1bminecraft:entity_properties\0\0\0\x0a\0\x08max_cost\
                    \x03\0\x04base\0\0\0%\x03\0\x15per_level_above_first\0\0\0\x14\0\x03\0\x09max_l\
                    evel\0\0\0\x02\x0a\0\x08min_cost\x03\0\x04base\0\0\0\x0c\x03\0\x15per_leve\
                    l_above_first\0\0\0\x14\0\x09\0\x05slots\x08\0\0\0\x01\0\x08mainh\
                    and\x08\0\x0fsupported_items\0\x1a#minecraft:enchantable/bow\x03\
                    \0\x06weight\0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "quick_charge",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x02\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0\"enchantment.minecraft.quick_charge\0\x0a\0\x07effects\x0a\
                    \0\x1eminecraft:crossbow_charge_time\x08\0\x04type\0\x0dminecraf\
                    t:add\x0a\0\x05value\x06\0\x04base\xbf\xd0\0\0\0\0\0\0\x06\0\x15per_leve\
                    l_above_first\xbf\xd0\0\0\0\0\0\0\x08\0\x04type\0\x10minecraft:lin\
                    ear\0\0\x09\0\"minecraft:crossbow_charging_sounds\x0a\0\0\0\x03\x08\
                    \0\x03end\0#minecraft:item.crossbow.loading_end\x08\0\x05start\0&min\
                    ecraft:item.crossbow.quick_charge_1\0\x08\0\x03end\0#minecraft:it\
                    em.crossbow.loading_end\x08\0\x05start\0&minecraft:item.crossbow\
                    .quick_charge_2\0\x08\0\x03end\0#minecraft:item.crossbow.loading_e\
                    nd\x08\0\x05start\0&minecraft:item.crossbow.quick_charge_3\0\0\x0a\
                    \0\x08max_cost\x03\0\x04base\0\0\02\x03\0\x15per_level_above_first\0\0\0\0\0\x03\0\
                    \x09max_level\0\0\0\x03\x0a\0\x08min_cost\x03\0\x04base\0\0\0\x0c\x03\
                    \0\x15per_level_above_first\0\0\0\x14\0\x09\0\x05slots\x08\0\0\0\x02\0\x08mainh\
                    and\0\x07offhand\x08\0\x0fsupported_items\0\x1f#minecraft:enchan\
                    table/crossbow\x03\0\x06weight\0\0\0\x05\0",
            },
            StaticRegistryEntry {
                name: "respiration",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x04\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0!enchantment.minecraft.respiration\0\x0a\0\x07effects\x09\
                    \0\x14minecraft:attributes\x0a\0\0\0\x01\x0a\0\x06amount\x06\0\x04\
                    base?\xf0\0\0\0\0\0\0\x06\0\x15per_level_above_first?\xf0\0\0\0\0\0\0\x08\
                    \0\x04type\0\x10minecraft:linear\0\x08\0\x09attribute\0\x16minec\
                    raft:oxygen_bonus\x08\0\x02id\0!minecraft:enchantment.respiration\
                    \x08\0\x09operation\0\x09add_value\0\0\x0a\0\x08max_cost\x03\0\x04b\
                    ase\0\0\0(\x03\0\x15per_level_above_first\0\0\0\x0a\0\x03\0\x09max_l\
                    evel\0\0\0\x03\x0a\0\x08min_cost\x03\0\x04base\0\0\0\x0a\x03\0\x15per_leve\
                    l_above_first\0\0\0\x0a\0\x09\0\x05slots\x08\0\0\0\x01\0\x04head\x08\
                    \0\x0fsupported_items\0!#minecraft:enchantable/head_armor\x03\0\x06weig\
                    ht\0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "riptide",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x04\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0\x1denchantment.minecraft.riptide\0\x0a\0\x07effects\x09\
                    \0\x17minecraft:trident_sound\x08\0\0\0\x03\0 minecraft:item.trid\
                    ent.riptide_1\0 minecraft:item.trident.riptide_2\0 minecraft:item\
                    .trident.riptide_3\x0a\0&minecraft:trident_spin_attack_strength\x08\0\x04type\0\x0dminec\
                    raft:add\x0a\0\x05value\x06\0\x04base?\xf8\0\0\0\0\0\0\x06\0\x15per_leve\
                    l_above_first?\xe8\0\0\0\0\0\0\x08\0\x04type\0\x10minecraft:linea\
                    r\0\0\0\x08\0\x0dexclusive_set\0 #minecraft:exclusive_set/riptide\x0a\0\x08m\
                    ax_cost\x03\0\x04base\0\0\02\x03\0\x15per_level_above_first\0\0\0\0\0\x03\0\
                    \x09max_level\0\0\0\x03\x0a\0\x08min_cost\x03\0\x04base\0\0\0\x11\x03\0\x15per_leve\
                    l_above_first\0\0\0\x07\0\x09\0\x05slots\x08\0\0\0\x01\0\x04hand\
                    \x08\0\x0fsupported_items\0\x1e#minecraft:enchantable/trident\x03\0\
                    \x06weight\0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "sharpness",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x01\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0\x1fenchantment.minecraft.sharpness\0\x0a\0\x07effects\x09\
                    \0\x10minecraft:damage\x0a\0\0\0\x01\x0a\0\x06effect\x08\0\x04type\0\x0dminec\
                    raft:add\x0a\0\x05value\x06\0\x04base?\xf0\0\0\0\0\0\0\x06\0\x15per_leve\
                    l_above_first?\xe0\0\0\0\0\0\0\x08\0\x04type\0\x10minecraft:linea\
                    r\0\0\0\0\x08\0\x0dexclusive_set\0\x1f#minecraft:exclusive_set/d\
                    amage\x0a\0\x08max_cost\x03\0\x04base\0\0\0\x15\x03\0\x15per_leve\
                    l_above_first\0\0\0\x0b\0\x03\0\x09max_level\0\0\0\x05\x0a\0\x08m\
                    in_cost\x03\0\x04base\0\0\0\x01\x03\0\x15per_level_above_first\0\0\0\x0b\0\x08\
                    \0\x0dprimary_items\0##minecraft:enchantable/melee_weapon\x09\0\x05\
                    slots\x08\0\0\0\x01\0\x08mainhand\x08\0\x0fsupported_items\0##mi\
                    necraft:enchantable/sharp_weapon\x03\0\x06weight\0\0\0\x0a\0",
            },
            StaticRegistryEntry {
                name: "silk_touch",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x08\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0 enchantment.minecraft.silk_touch\0\x0a\0\x07effects\x09\
                    \0\x1aminecraft:block_experience\x0a\0\0\0\x01\x0a\0\x06effect\x08\0\x04type\0\x0dminec\
                    raft:set\x06\0\x05value\0\0\0\0\0\0\0\0\0\0\0\x08\0\x0dexclusive_s\
                    et\0\x1f#minecraft:exclusive_set/mining\x0a\0\x08max_cost\x03\0\x04b\
                    ase\0\0\0A\x03\0\x15per_level_above_first\0\0\0\0\0\x03\0\x09max_l\
                    evel\0\0\0\x01\x0a\0\x08min_cost\x03\0\x04base\0\0\0\x0f\x03\0\x15per_leve\
                    l_above_first\0\0\0\0\0\x09\0\x05slots\x08\0\0\0\x01\0\x08mainhand\
                    \x08\0\x0fsupported_items\0\"#minecraft:enchantable/mining_loot\x03\0\
                    \x06weight\0\0\0\x01\0",
            },
            StaticRegistryEntry {
                name: "smite",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x02\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0\x1benchantment.minecraft.smite\0\x0a\0\x07effects\x09\0\x10mi\
                    necraft:damage\x0a\0\0\0\x01\x0a\0\x06effect\x08\0\x04type\0\x0dminec\
                    raft:add\x0a\0\x05value\x06\0\x04base@\x04\0\0\0\0\0\0\x06\0\x15per_leve\
                    l_above_first@\x04\0\0\0\0\0\0\x08\0\x04type\0\x10minecraft:linea\
                    r\0\0\x0a\0\x0crequirements\x08\0\x06entity\0\x04this\x0a\0\x09p\
                    redicate\x08\0\x15minecraft:entity_type\0\x1d#minecraft:sensitive_t\
                    o_smite\0\x08\0\x04type\0\x1bminecraft:entity_properties\0\0\0\x08\
                    \0\x0dexclusive_set\0\x1f#minecraft:exclusive_set/damage\x0a\0\x08m\
                    ax_cost\x03\0\x04base\0\0\0\x19\x03\0\x15per_level_above_first\0\0\0\x08\
                    \0\x03\0\x09max_level\0\0\0\x05\x0a\0\x08min_cost\x03\0\x04base\0\0\0\x05\x03\0\x15per_leve\
                    l_above_first\0\0\0\x08\0\x08\0\x0dprimary_items\0##minecraft:enc\
                    hantable/melee_weapon\x09\0\x05slots\x08\0\0\0\x01\0\x08mainhand\
                    \x08\0\x0fsupported_items\0\x1d#minecraft:enchantable/weapon\x03\0\
                    \x06weight\0\0\0\x05\0",
            },
            StaticRegistryEntry {
                name: "soul_speed",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x08\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0 enchantment.minecraft.soul_speed\0\x0a\0\x07effects\x09\
                    \0\x1aminecraft:location_changed\x0a\0\0\0\x02\x0a\0\x06effect\x09\0\x07effe\
                    cts\x0a\0\0\0\x02\x0a\0\x06amount\x06\0\x04base?\xa4\xbcj~\xf9\xdb\
                    #\x06\0\x15per_level_above_first?\x85\x81\x06$\xdd/\x1b\x08\0\x04type\0\x10mi\
                    necraft:linear\0\x08\0\x09attribute\0\x18minecraft:movement_speed\x08\0\x02id\0 \
                    minecraft:enchantment.soul_speed\x08\0\x09operation\0\x09add_value\x08\0\x04\
                    type\0\x13minecraft:attribute\0\x06\0\x06amount?\xf0\0\0\0\0\0\0\x08\
                    \0\x09attribute\0\x1dminecraft:movement_efficiency\x08\0\x02id\0 \
                    minecraft:enchantment.soul_speed\x08\0\x09operation\0\x09add_value\x08\0\x04\
                    type\0\x13minecraft:attribute\0\x08\0\x04type\0\x10minecraft:all_\
                    of\0\x0a\0\x0crequirements\x09\0\x05terms\x0a\0\0\0\x02\x0a\0\x04t\
                    erm\x08\0\x06entity\0\x04this\x0a\0\x09predicate\x0a\0\x11minecraf\
                    t:vehicle\0\0\x08\0\x04type\0\x1bminecraft:entity_properties\0\x08\0\
                    \x04type\0\x12minecraft:inverted\0\x09\0\x05terms\x0a\0\0\0\x02\x09\0\x05term\
                    s\x0a\0\0\0\x03\x01\0\x06active\x01\x08\0\x04type\0\"minecraft:enc\
                    hantment_active_check\0\x08\0\x06entity\0\x04this\x0a\0\x09predicate\x0a\0\
                    \x0fminecraft:flags\x01\0\x09is_flying\0\0\0\x08\0\x04type\0\x1bminec\
                    raft:entity_properties\0\x09\0\x05terms\x0a\0\0\0\x02\x08\0\x06e\
                    ntity\0\x04this\x0a\0\x09predicate\x0a\0\x1eminecraft:movement_aff\
                    ected_by\x0a\0\x05block\x08\0\x06blocks\0\x1c#minecraft:soul_speed_blocks\0\0\0\
                    \x08\0\x04type\0\x1bminecraft:entity_properties\0\x08\0\x06entity\0\
                    \x04this\x0a\0\x09predicate\x0a\0\x0fminecraft:flags\x01\0\x0cis\
                    _on_ground\0\0\0\x08\0\x04type\0\x1bminecraft:entity_properties\0\
                    \x08\0\x04type\0\x10minecraft:any_of\0\x08\0\x04type\0\x10minecraf\
                    t:all_of\0\x09\0\x05terms\x0a\0\0\0\x02\x01\0\x06active\0\x08\0\x04\
                    type\0\"minecraft:enchantment_active_check\0\x08\0\x06entity\0\x04this\x0a\
                    \0\x09predicate\x0a\0\x0fminecraft:flags\x01\0\x09is_flying\0\0\x0a\0\x1em\
                    inecraft:movement_affected_by\x0a\0\x05block\x08\0\x06blocks\0\x1c#\
                    minecraft:soul_speed_blocks\0\0\0\x08\0\x04type\0\x1bminecraft:ent\
                    ity_properties\0\x08\0\x04type\0\x10minecraft:all_of\0\x08\0\x04\
                    type\0\x10minecraft:any_of\0\x08\0\x04type\0\x10minecraft:all_of\0\0\
                    \x0a\0\x06effect\x06\0\x06amount?\xf0\0\0\0\0\0\0\x08\0\x04type\0\x1cminec\
                    raft:change_item_damage\0\x0a\0\x0crequirements\x09\0\x05terms\x0a\0\0\
                    \0\x02\x0a\0\x06chance\x06\0\x06amount?\xa4z\xe1G\xae\x14{\x08\0\x04type\0\x1bminec\
                    raft:enchantment_level\0\x08\0\x04type\0\x17minecraft:random_chan\
                    ce\0\x08\0\x06entity\0\x04this\x0a\0\x09predicate\x0a\0\x0fminec\
                    raft:flags\x01\0\x0cis_on_ground\x01\0\x0a\0\x1eminecraft:movemen\
                    t_affected_by\x0a\0\x05block\x08\0\x06blocks\0\x1c#minecraft:soul_s\
                    peed_blocks\0\0\0\x08\0\x04type\0\x1bminecraft:entity_properties\0\
                    \x08\0\x04type\0\x10minecraft:all_of\0\0\x09\0\x0eminecraft:tick\
                    \x0a\0\0\0\x02\x0a\0\x06effect\x0a\0\x13horizontal_position\x08\0\x04type\0\x0fin_b\
                    ounding_box\0\x0a\0\x13horizontal_velocity\x06\0\x0emovement_scal\
                    e\xbf\xc9\x99\x99\x99\x99\x99\x9a\0\x0a\0\x08particle\x08\0\x04type\0\x0eminec\
                    raft:soul\0\x06\0\x05speed?\xf0\0\0\0\0\0\0\x08\0\x04type\0\x19min\
                    ecraft:spawn_particles\x0a\0\x11vertical_position\x06\0\x06offset?\
                    \xb9\x99\x99\x99\x99\x99\x9a\x08\0\x04type\0\x0fentity_position\0\
                    \x0a\0\x11vertical_velocity\x06\0\x04base?\xb9\x99\x99\x99\x99\x99\x9a\0\0\
                    \x0a\0\x0crequirements\x08\0\x06entity\0\x04this\x0a\0\x09predicate\x0a\0\
                    \x0fminecraft:flags\x01\0\x09is_flying\0\x01\0\x0cis_on_ground\x01\
                    \0\x0a\0\x12minecraft:movement\x0a\0\x10horizontal_speed\x06\0\x03\
                    min>\xe4\xf8\xb5\x80\0\0\0\0\0\x0a\0\x1eminecraft:movement_affected_by\x0a\0\
                    \x05block\x08\0\x06blocks\0\x1c#minecraft:soul_speed_blocks\0\0\x03\
                    \0\x17minecraft:periodic_tick\0\0\0\x05\0\x08\0\x04type\0\x1bminec\
                    raft:entity_properties\0\0\x0a\0\x06effect\x0a\0\x05pitch\x06\0\x0dmax\
                    _exclusive?\xf0\0\0\0\0\0\0\x06\0\x0dmin_inclusive?\xe3333333\x08\0\x04type\0\x11minec\
                    raft:uniform\0\x08\0\x05sound\0\x1eminecraft:particle.soul_escap\
                    e\x08\0\x04type\0\x14minecraft:play_sound\x06\0\x06volume?\xe333\
                    3333\0\x0a\0\x0crequirements\x09\0\x05terms\x0a\0\0\0\x02\x06\0\x06c\
                    hance?\xd6ffffff\x08\0\x04type\0\x17minecraft:random_chance\0\x08\0\x06\
                    entity\0\x04this\x0a\0\x09predicate\x0a\0\x0fminecraft:flags\x01\
                    \0\x09is_flying\0\x01\0\x0cis_on_ground\x01\0\x0a\0\x12minecraft:movem\
                    ent\x0a\0\x10horizontal_speed\x06\0\x03min>\xe4\xf8\xb5\x80\0\0\0\
                    \0\0\x0a\0\x1eminecraft:movement_affected_by\x0a\0\x05block\x08\0\x06b\
                    locks\0\x1c#minecraft:soul_speed_blocks\0\0\x03\0\x17minecraft:peri\
                    odic_tick\0\0\0\x05\0\x08\0\x04type\0\x1bminecraft:entity_propert\
                    ies\0\x08\0\x04type\0\x10minecraft:all_of\0\0\0\x0a\0\x08max_cost\
                    \x03\0\x04base\0\0\0\x19\x03\0\x15per_level_above_first\0\0\0\x0a\0\x03\0\x09max_l\
                    evel\0\0\0\x03\x0a\0\x08min_cost\x03\0\x04base\0\0\0\x0a\x03\0\x15per_leve\
                    l_above_first\0\0\0\x0a\0\x09\0\x05slots\x08\0\0\0\x01\0\x04feet\x08\
                    \0\x0fsupported_items\0!#minecraft:enchantable/foot_armor\x03\0\x06weig\
                    ht\0\0\0\x01\0",
            },
            StaticRegistryEntry {
                name: "sweeping_edge",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x04\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0#enchantment.minecraft.sweeping_edge\0\x0a\0\x07effects\x09\
                    \0\x14minecraft:attributes\x0a\0\0\0\x01\x0a\0\x06amount\x0a\0\x0bde\
                    nominator\x06\0\x04base@\0\0\0\0\0\0\0\x06\0\x15per_level_above_f\
                    irst?\xf0\0\0\0\0\0\0\x08\0\x04type\0\x10minecraft:linear\0\x0a\0\x09nu\
                    merator\x06\0\x04base?\xf0\0\0\0\0\0\0\x06\0\x15per_level_above_f\
                    irst?\xf0\0\0\0\0\0\0\x08\0\x04type\0\x10minecraft:linear\0\x08\0\x04\
                    type\0\x12minecraft:fraction\0\x08\0\x09attribute\0\x1fminecraft:swe\
                    eping_damage_ratio\x08\0\x02id\0#minecraft:enchantment.sweeping_e\
                    dge\x08\0\x09operation\0\x09add_value\0\0\x0a\0\x08max_cost\x03\0\x04b\
                    ase\0\0\0\x14\x03\0\x15per_level_above_first\0\0\0\x09\0\x03\0\x09max_l\
                    evel\0\0\0\x03\x0a\0\x08min_cost\x03\0\x04base\0\0\0\x05\x03\0\x15per_leve\
                    l_above_first\0\0\0\x09\0\x09\0\x05slots\x08\0\0\0\x01\0\x08mainh\
                    and\x08\0\x0fsupported_items\0\x1f#minecraft:enchantable/sweeping\x03\0\x06weig\
                    ht\0\0\0\x02\0",
            },
            StaticRegistryEntry {
                name: "swift_sneak",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x08\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0!enchantment.minecraft.swift_sneak\0\x0a\0\x07effects\x09\
                    \0\x14minecraft:attributes\x0a\0\0\0\x01\x0a\0\x06amount\x06\0\x04\
                    base?\xc3333333\x06\0\x15per_level_above_first?\xc3333333\x08\0\x04type\0\x10mi\
                    necraft:linear\0\x08\0\x09attribute\0\x18minecraft:sneaking_speed\x08\0\x02id\0!\
                    minecraft:enchantment.swift_sneak\x08\0\x09operation\0\x09add_value\0\0\x0a\0\x08m\
                    ax_cost\x03\0\x04base\0\0\0K\x03\0\x15per_level_above_first\0\0\0\x19\0\x03\
                    \0\x09max_level\0\0\0\x03\x0a\0\x08min_cost\x03\0\x04base\0\0\0\x19\x03\0\x15per_leve\
                    l_above_first\0\0\0\x19\0\x09\0\x05slots\x08\0\0\0\x01\0\x04legs\x08\0\x0fsup\
                    ported_items\0 #minecraft:enchantable/leg_armor\x03\0\x06weight\0\0\0\x01\0",
            },
            StaticRegistryEntry {
                name: "thorns",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x08\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0\x1cenchantment.minecraft.thorns\0\x0a\0\x07effects\x09\
                    \0\x15minecraft:post_attack\x0a\0\0\0\x01\x08\0\x08affected\0\x08\
                    attacker\x0a\0\x06effect\x09\0\x07effects\x0a\0\0\0\x02\x08\0\x0b\
                    damage_type\0\x10minecraft:thorns\x06\0\x0amax_damage@\x14\0\0\0\0\0\0\x06\0\x0am\
                    in_damage?\xf0\0\0\0\0\0\0\x08\0\x04type\0\x17minecraft:damage_e\
                    ntity\0\x06\0\x06amount@\0\0\0\0\0\0\0\x08\0\x04type\0\x1cminecraf\
                    t:change_item_damage\0\x08\0\x04type\0\x10minecraft:all_of\0\x08\
                    \0\x09enchanted\0\x06victim\x0a\0\x0crequirements\x0a\0\x06chanc\
                    e\x0a\0\x06amount\x06\0\x04base?\xc3333333\x06\0\x15per_level_abov\
                    e_first?\xc3333333\x08\0\x04type\0\x10minecraft:linear\0\x08\0\x04\
                    type\0\x1bminecraft:enchantment_level\0\x08\0\x04type\0\x17minec\
                    raft:random_chance\0\0\0\x0a\0\x08max_cost\x03\0\x04base\0\0\0<\x03\0\x15per_leve\
                    l_above_first\0\0\0\x14\0\x03\0\x09max_level\0\0\0\x03\x0a\0\x08\
                    min_cost\x03\0\x04base\0\0\0\x0a\x03\0\x15per_level_above_first\0\0\0\x14\0\x08\0\x0d\
                    primary_items\0\"#minecraft:enchantable/chest_armor\x09\0\x05slots\x08\0\
                    \0\0\x01\0\x03any\x08\0\x0fsupported_items\0\x1c#minecraft:encha\
                    ntable/armor\x03\0\x06weight\0\0\0\x01\0",
            },
            StaticRegistryEntry {
                name: "unbreaking",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x02\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0 enchantment.minecraft.unbreaking\0\x0a\0\x07effects\x09\
                    \0\x15minecraft:item_damage\x0a\0\0\0\x02\x0a\0\x06effect\x0a\0\x06chan\
                    ce\x0a\0\x0bdenominator\x06\0\x04base@$\0\0\0\0\0\0\x06\0\x15per_leve\
                    l_above_first@\x14\0\0\0\0\0\0\x08\0\x04type\0\x10minecraft:linea\
                    r\0\x0a\0\x09numerator\x06\0\x04base@\0\0\0\0\0\0\0\x06\0\x15per_leve\
                    l_above_first@\0\0\0\0\0\0\0\x08\0\x04type\0\x10minecraft:linear\0\x08\0\x04\
                    type\0\x12minecraft:fraction\0\x08\0\x04type\0\x19minecraft:remove_b\
                    inomial\0\x0a\0\x0crequirements\x0a\0\x09predicate\x08\0\x05item\
                    s\0\x1c#minecraft:enchantable/armor\0\x08\0\x04type\0\x14minecraf\
                    t:match_tool\0\0\x0a\0\x06effect\x0a\0\x06chance\x0a\0\x0bdenominator\
                    \x06\0\x04base@\0\0\0\0\0\0\0\x06\0\x15per_level_above_first?\xf0\0\0\0\
                    \0\0\0\x08\0\x04type\0\x10minecraft:linear\0\x0a\0\x09numerator\x06\0\x04base?\xf0\
                    \0\0\0\0\0\0\x06\0\x15per_level_above_first?\xf0\0\0\0\0\0\0\x08\
                    \0\x04type\0\x10minecraft:linear\0\x08\0\x04type\0\x12minecraft:fr\
                    action\0\x08\0\x04type\0\x19minecraft:remove_binomial\0\x0a\0\x0creq\
                    uirements\x0a\0\x04term\x0a\0\x09predicate\x08\0\x05items\0\x1c#\
                    minecraft:enchantable/armor\0\x08\0\x04type\0\x14minecraft:match_t\
                    ool\0\x08\0\x04type\0\x12minecraft:inverted\0\0\0\x0a\0\x08max_c\
                    ost\x03\0\x04base\0\0\07\x03\0\x15per_level_above_first\0\0\0\x08\
                    \0\x03\0\x09max_level\0\0\0\x03\x0a\0\x08min_cost\x03\0\x04base\0\0\0\x05\x03\0\x15per_leve\
                    l_above_first\0\0\0\x08\0\x09\0\x05slots\x08\0\0\0\x01\0\x03any\x08\0\x0fsup\
                    ported_items\0!#minecraft:enchantable/durability\x03\0\x06weight\
                    \0\0\0\x05\0",
            },
            StaticRegistryEntry {
                name: "vanishing_curse",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x08\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0%enchantment.minecraft.vanishing_curse\0\x0a\0\x07effects\x0a\
                    \0 minecraft:prevent_equipment_drop\0\0\x0a\0\x08max_cost\x03\0\x04b\
                    ase\0\0\02\x03\0\x15per_level_above_first\0\0\0\0\0\x03\0\x09max_l\
                    evel\0\0\0\x01\x0a\0\x08min_cost\x03\0\x04base\0\0\0\x19\x03\0\x15per_leve\
                    l_above_first\0\0\0\0\0\x09\0\x05slots\x08\0\0\0\x01\0\x03any\x08\0\x0fsup\
                    ported_items\0 #minecraft:enchantable/vanishing\x03\0\x06weight\0\0\0\x01\0",
            },
            StaticRegistryEntry {
                name: "wind_burst",
                data: b"\
                    \x0a\x03\0\x0aanvil_cost\0\0\0\x04\x0a\0\x0bdescription\x08\0\x09tr\
                    anslate\0 enchantment.minecraft.wind_burst\0\x0a\0\x07effects\x09\
                    \0\x15minecraft:post_attack\x0a\0\0\0\x01\x08\0\x08affected\0\x08\
                    attacker\x0a\0\x06effect\x08\0\x11block_interaction\0\x07trigger\x08\0\
                    \x0dimmune_blocks\0(#minecraft:blocks_wind_charge_explosions\x0a\0\
                    \x14knockback_multiplier\x0a\0\x08fallback\x06\0\x04base?\xf8\0\0\
                    \0\0\0\0\x06\0\x15per_level_above_first?\xd6ffffff\x08\0\x04type\0\x10mi\
                    necraft:linear\0\x08\0\x04type\0\x10minecraft:lookup\x09\0\x06values\x06\0\0\0\x03?\xf3\
                    333333?\xfc\0\0\0\0\0\0@\x01\x99\x99\x99\x99\x99\x9a\0\x0a\0\x0elarge_p\
                    article\x08\0\x04type\0\x1cminecraft:gust_emitter_large\0\x06\0\x06r\
                    adius@\x0c\0\0\0\0\0\0\x0a\0\x0esmall_particle\x08\0\x04type\0\x1cminec\
                    raft:gust_emitter_small\0\x08\0\x05sound\0'minecraft:entity.wind_char\
                    ge.wind_burst\x08\0\x04type\0\x11minecraft:explode\0\x08\0\x09enc\
                    hanted\0\x08attacker\x0a\0\x0crequirements\x08\0\x06entity\0\x0fdire\
                    ct_attacker\x0a\0\x09predicate\x0a\0\x0fminecraft:flags\x01\0\x09is_fly\
                    ing\0\0\x0a\0\x12minecraft:movement\x0a\0\x0dfall_distance\x06\0\
                    \x03min?\xf8\0\0\0\0\0\0\0\0\0\x08\0\x04type\0\x1bminecraft:entity_\
                    properties\0\0\0\x0a\0\x08max_cost\x03\0\x04base\0\0\0A\x03\0\x15\
                    per_level_above_first\0\0\0\x09\0\x03\0\x09max_level\0\0\0\x03\x0a\
                    \0\x08min_cost\x03\0\x04base\0\0\0\x0f\x03\0\x15per_level_above_f\
                    irst\0\0\0\x09\0\x09\0\x05slots\x08\0\0\0\x01\0\x08mainhand\x08\0\x0fsup\
                    ported_items\0\x1b#minecraft:enchantable/mace\x03\0\x06weight\0\0\0\x02\0",
            },
        ],
    },
    StaticRegistry {
        registry_id: "timeline",
        entries: &[
            StaticRegistryEntry {
                name: "day",
                data: b"\
                    \x0a\x08\0\x05clock\0\x13minecraft:overworld\x03\0\x0cperiod_tick\
                    s\0\0]\xc0\x0a\0\x0ctime_markers\x0a\0\x0dminecraft:day\x01\0\x10\
                    show_in_commands\x01\x03\0\x05ticks\0\0\x03\xe8\0\x0a\0\x12minec\
                    raft:midnight\x01\0\x10show_in_commands\x01\x03\0\x05ticks\0\0FP\0\x0a\0\x0fmi\
                    necraft:night\x01\0\x10show_in_commands\x01\x03\0\x05ticks\0\02\xc8\
                    \0\x0a\0\x0eminecraft:noon\x01\0\x10show_in_commands\x01\x03\0\x05tick\
                    s\0\0\x17p\0\x03\0\x1cminecraft:roll_village_siege\0\0FP\x03\0\x1c\
                    minecraft:wake_up_from_sleep\0\0\0\0\0\x0a\0\x06tracks\x0a\0#minec\
                    raft:audio/firefly_bush_sounds\x09\0\x09keyframes\x0a\0\0\0\x02\x03\0\x05tick\
                    s\0\018\x01\0\x05value\x01\0\x03\0\x05ticks\0\0[i\x01\0\x05value\0\0\x08\0\
                    \x08modifier\0\x02or\0\x0a\0$minecraft:gameplay/bees_stay_in_hive\
                    \x09\0\x09keyframes\x0a\0\0\0\x02\x03\0\x05ticks\0\00\xfe\x01\0\x05v\
                    alue\x01\0\x03\0\x05ticks\0\0[\xa4\x01\0\x05value\0\0\x08\0\x08modif\
                    ier\0\x02or\0\x0a\0,minecraft:gameplay/cat_waking_up_gift_chance\x08\0\x04\
                    ease\0\x08constant\x09\0\x09keyframes\x0a\0\0\0\x02\x03\0\x05tick\
                    s\0\0\x01j\x06\0\x05value\0\0\0\0\0\0\0\0\0\x03\0\x05ticks\0\0\\s\x06\
                    \0\x05value?\xe6ffffff\0\x08\0\x08modifier\0\x07maximum\0\x0a\0\"mi\
                    necraft:gameplay/creaking_active\x09\0\x09keyframes\x0a\0\0\0\x02\x03\0\x05tick\
                    s\0\018\x01\0\x05value\x01\0\x03\0\x05ticks\0\0[i\x01\0\x05value\0\0\x08\0\
                    \x08modifier\0\x02or\0\x0a\0\"minecraft:gameplay/eyeblossom_open\x09\0\
                    \x09keyframes\x0a\0\0\0\x02\x03\0\x05ticks\0\018\x01\0\x05value\x01\0\x03\0\x05tick\
                    s\0\0[i\x01\0\x05value\0\0\0\x0a\0 minecraft:gameplay/monsters_burn\x09\0\x09\
                    keyframes\x0a\0\0\0\x02\x03\0\x05ticks\0\00\xfe\x01\0\x05value\0\0\x03\0\
                    \x05ticks\0\0[\xa4\x01\0\x05value\x01\0\x08\0\x08modifier\0\x02or\
                    \0\x0a\0\"minecraft:gameplay/sky_light_level\x09\0\x09keyframes\x0a\0\
                    \0\0\x04\x03\0\x05ticks\0\0\0\x85\x06\0\x05value?\xf0\0\0\0\0\0\0\0\x03\0\
                    \x05ticks\0\0.[\x06\0\x05value?\xf0\0\0\0\0\0\0\0\x03\0\x05ticks\0\05\
                    f\x06\0\x05value?\xd1\x11\x11\x1fb\x1a\xfd\0\x03\0\x05ticks\0\0W:\x06\0\x05value?\xd1\x11\x11\
                    \x1fb\x1a\xfd\0\x08\0\x08modifier\0\x08multiply\0\x0a\0*minecraf\
                    t:gameplay/turtle_egg_hatch_chance\x08\0\x04ease\0\x08constant\x09\0\x09k\
                    eyframes\x0a\0\0\0\x02\x03\0\x05ticks\0\0RF\x06\0\x05value?\xf0\0\0\0\
                    \0\0\0\0\x03\0\x05ticks\0\0U\x91\x06\0\x05value?`bM\xd2\xf1\xa9\xfc\0\x08\0\x08\
                    modifier\0\x07maximum\0\x0a\0\x1cminecraft:visual/cloud_color\x09\
                    \0\x09keyframes\x0a\0\0\0\x04\x03\0\x05ticks\0\0\0\x85\x08\0\x05value\0\x09#f\
                    fffffff\0\x03\0\x05ticks\0\0.[\x08\0\x05value\0\x09#ffffffff\0\x03\0\
                    \x05ticks\0\05f\x08\0\x05value\0\x09#ff191926\0\x03\0\x05ticks\0\0W:\x08\0\x05value\0\x09#f\
                    f191926\0\x08\0\x08modifier\0\x08multiply\0\x0a\0\x1aminecraft:vis\
                    ual/fog_color\x09\0\x09keyframes\x0a\0\0\0\x04\x03\0\x05ticks\0\0\0\
                    \x85\x08\0\x05value\0\x07#ffffff\0\x03\0\x05ticks\0\0.[\x08\0\x05value\0\x07#fff\
                    fff\0\x03\0\x05ticks\0\05f\x08\0\x05value\0\x07#0f0f16\0\x03\0\x05tick\
                    s\0\0W:\x08\0\x05value\0\x07#0f0f16\0\x08\0\x08modifier\0\x08multi\
                    ply\0\x0a\0\x1bminecraft:visual/moon_angle\x0a\0\x04ease\x09\0\x0ccu\
                    bic_bezier\x06\0\0\0\x04?\xd7+\x02\x0cI\xba^?\xce\xd9\x16\x87+\x02\x0c?\xe4j~\xf9\xdb\
                    \"\xd1?\xe8I\xba^5?}\0\x09\0\x09keyframes\x0a\0\0\0\x02\x03\0\x05tick\
                    s\0\0\x17p\x06\0\x05value@\x80\xe0\0\0\0\0\0\0\x03\0\x05ticks\0\0\x17\
                    p\x06\0\x05value@f\x80\0\0\0\0\0\0\0\x0a\0\x1aminecraft:visual/s\
                    ky_color\x09\0\x09keyframes\x0a\0\0\0\x04\x03\0\x05ticks\0\0\0\x85\x08\
                    \0\x05value\0\x07#ffffff\0\x03\0\x05ticks\0\0.[\x08\0\x05value\0\x07#fff\
                    fff\0\x03\0\x05ticks\0\05f\x08\0\x05value\0\x07#000000\0\x03\0\x05tick\
                    s\0\0W:\x08\0\x05value\0\x07#000000\0\x08\0\x08modifier\0\x08multi\
                    ply\0\x0a\0 minecraft:visual/sky_light_color\x09\0\x09keyframes\x0a\0\
                    \0\0\x04\x03\0\x05ticks\0\0\x02\xda\x08\0\x05value\0\x07#ffffff\0\
                    \x03\0\x05ticks\0\0,\x06\x08\0\x05value\0\x07#ffffff\0\x03\0\x05tick\
                    s\0\03T\x08\0\x05value\0\x07#7a7aff\0\x03\0\x05ticks\0\0YL\x08\0\x05value\0\x07#7a7a\
                    ff\0\x08\0\x08modifier\0\x08multiply\0\x0a\0!minecraft:visual/sky_light\
                    _factor\x09\0\x09keyframes\x0a\0\0\0\x04\x03\0\x05ticks\0\0\x02\xda\x06\
                    \0\x05value?\xf0\0\0\0\0\0\0\0\x03\0\x05ticks\0\0,\x06\x06\0\x05value?\xf0\0\0\0\
                    \0\0\0\0\x03\0\x05ticks\0\03T\x06\0\x05value?\xce\xb8Q\xeb\x85\x1e\
                    \xb8\0\x03\0\x05ticks\0\0YL\x06\0\x05value?\xce\xb8Q\xeb\x85\x1e\
                    \xb8\0\x08\0\x08modifier\0\x08multiply\0\x0a\0\x1bminecraft:visual\
                    /star_angle\x0a\0\x04ease\x09\0\x0ccubic_bezier\x06\0\0\0\x04?\xd7+\x02\x0c\
                    I\xba^?\xce\xd9\x16\x87+\x02\x0c?\xe4j~\xf9\xdb\"\xd1?\xe8I\xba^\
                    5?}\0\x09\0\x09keyframes\x0a\0\0\0\x02\x03\0\x05ticks\0\0\x17p\x06\
                    \0\x05value@v\x80\0\0\0\0\0\0\x03\0\x05ticks\0\0\x17p\x06\0\x05value\0\0\0\0\0\0\0\0\0\0\x0a\
                    \0 minecraft:visual/star_brightness\x09\0\x09keyframes\x0a\0\0\0\
                    \x0c\x03\0\x05ticks\0\0\0\\\x06\0\x05value?\xa2\xf1\xa9\xfb\xe7l\x8b\0\x03\0\
                    \x05ticks\0\0\x02s\x06\0\x05value\0\0\0\0\0\0\0\0\0\x03\0\x05tick\
                    s\0\0,m\x06\0\x05value\0\0\0\0\0\0\0\0\0\x03\0\x05ticks\0\0-\xd4\x06\0\x05value?\x90bM\xd2\
                    \xf1\xa9\xfc\0\x03\0\x05ticks\0\0.\xb7\x06\0\x05value?\xa6\x87+\x02\
                    \x0cI\xba\0\x03\0\x05ticks\0\00o\x06\0\x05value?\xc2M\xd2\xf1\xa9\xfb\xe7\
                    \0\x03\0\x05ticks\0\01\xb9\x06\0\x05value?\xd0\x83\x12n\x97\x8dP\0\x03\0\x05tick\
                    s\0\03\xac\x06\0\x05value?\xe0\0\0\0\0\0\0\0\x03\0\x05ticks\0\0X\xf4\x06\0\x05value?\xe0\0\0\
                    \0\0\0\0\0\x03\0\x05ticks\0\0Y\xf8\x06\0\x05value?\xd7K\xc6\xa7\xef\x9d\xb2\
                    \0\x03\0\x05ticks\0\0[<\x06\0\x05value?\xcc\xcc\xcc\xcc\xcc\xcc\xcd\0\
                    \x03\0\x05ticks\0\0\\\xce\x06\0\x05value?\xb9\xdb\"\xd0\xe5`B\0\x08\0\x08\
                    modifier\0\x07maximum\0\x0a\0\x1aminecraft:visual/sun_angle\x0a\0\x04e\
                    ase\x09\0\x0ccubic_bezier\x06\0\0\0\x04?\xd7+\x02\x0cI\xba^?\xce\
                    \xd9\x16\x87+\x02\x0c?\xe4j~\xf9\xdb\"\xd1?\xe8I\xba^5?}\0\x09\0\x09k\
                    eyframes\x0a\0\0\0\x02\x03\0\x05ticks\0\0\x17p\x06\0\x05value@v\x80\0\0\0\
                    \0\0\0\x03\0\x05ticks\0\0\x17p\x06\0\x05value\0\0\0\0\0\0\0\0\0\0\x0a\0%m\
                    inecraft:visual/sunrise_sunset_color\x09\0\x09keyframes\x0a\0\0\0\
                    \x20\x03\0\x05ticks\0\0\0G\x08\0\x05value\0\x09#5fefa333\0\x03\0\x05tick\
                    s\0\0\x016\x08\0\x05value\0\x09#29f5ba33\0\x03\0\x05ticks\0\0\x02\
                    5\x08\0\x05value\0\x09#06fbd433\0\x03\0\x05ticks\0\0\x02\xda\x08\0\x05value\0\x09#00\
                    ffe533\0\x03\0\x05ticks\0\0,\x06\x08\0\x05value\0\x09#00ffe533\0\x03\0\x05tick\
                    s\0\0,\x85\x08\0\x05value\0\x09#04fcd833\0\x03\0\x05ticks\0\0-\x02\x08\
                    \0\x05value\0\x09#0ff9cb33\0\x03\0\x05ticks\0\0-\xaa\x08\0\x05value\0\x09#29f5ba\
                    33\0\x03\0\x05ticks\0\0.\x99\x08\0\x05value\0\x09#5fefa333\0\x03\0\x05tick\
                    s\0\0/\xd3\x08\0\x05value\0\x09#b1e78733\0\x03\0\x05ticks\0\00F\x08\0\x05\
                    value\0\x09#cce47e33\0\x03\0\x05ticks\0\00\xe0\x08\0\x05value\0\x09#e\
                    9e07233\0\x03\0\x05ticks\0\01E\x08\0\x05value\0\x09#f6dd6b33\0\x03\0\x05tick\
                    s\0\01\xbc\x08\0\x05value\0\x09#feda6333\0\x03\0\x05ticks\0\02)\x08\
                    \0\x05value\0\x09#fed75c33\0\x03\0\x05ticks\0\02\xeb\x08\0\x05value\0\x09#e\
                    cd25133\0\x03\0\x05ticks\0\03\xc4\x08\0\x05value\0\x09#c1cc4733\0\x03\0\x05tick\
                    s\0\05\xcf\x08\0\x05value\0\x09#36be3733\0\x03\0\x05ticks\0\06@\x08\0\
                    \x05value\0\x09#1fbb3533\0\x03\0\x05ticks\0\06\xd7\x08\0\x05value\0\x09#09\
                    b73333\0\x03\0\x05ticks\0\07p\x08\0\x05value\0\x09#00b33333\0\x03\0\x05tick\
                    s\0\0U/\x08\0\x05value\0\x09#00b23333\0\x03\0\x05ticks\0\0U\xc9\x08\0\x05value\0\x09#09\
                    b73333\0\x03\0\x05ticks\0\0V`\x08\0\x05value\0\x09#1fbb3533\0\x03\0\x05tick\
                    s\0\0V\xd1\x08\0\x05value\0\x09#36be3733\0\x03\0\x05ticks\0\0X\xdc\x08\0\
                    \x05value\0\x09#c1cc4733\0\x03\0\x05ticks\0\0Y\xb5\x08\0\x05value\0\x09#e\
                    cd25133\0\x03\0\x05ticks\0\0Zw\x08\0\x05value\0\x09#fed75c33\0\x03\0\x05tick\
                    s\0\0Z\xe8\x08\0\x05value\0\x09#feda6333\0\x03\0\x05ticks\0\0[\xc0\x08\0\x05value\0\x09#e\
                    9e07233\0\x03\0\x05ticks\0\0\\Z\x08\0\x05value\0\x09#cce47e33\0\x03\0\x05tick\
                    s\0\0\\\xcd\x08\0\x05value\0\x09#b1e78733\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "early_game",
                data: b"\
                    \x0a\x08\0\x05clock\0\x13minecraft:overworld\x0a\0\x06tracks\x0a\0,mi\
                    necraft:gameplay/can_pillager_patrol_spawn\x09\0\x09keyframes\x0a\0\
                    \0\0\x02\x03\0\x05ticks\0\0\0\0\x01\0\x05value\0\0\x03\0\x05tick\
                    s\0\x01\xd4\xc0\x01\0\x05value\x01\0\x08\0\x08modifier\0\x03and\0\0\0",
            },
            StaticRegistryEntry {
                name: "moon",
                data: b"\
                    \x0a\x08\0\x05clock\0\x13minecraft:overworld\x03\0\x0cperiod_tick\
                    s\0\x02\xee\0\x0a\0\x06tracks\x0a\0-minecraft:gameplay/surface_s\
                    lime_spawn_chance\x08\0\x04ease\0\x08constant\x09\0\x09keyframes\x0a\0\
                    \0\0\x08\x03\0\x05ticks\0\0\0\0\x06\0\x05value?\xe0\0\0\0\0\0\0\0\x03\0\
                    \x05ticks\0\0]\xc0\x06\0\x05value?\xd8\0\0\0\0\0\0\0\x03\0\x05tick\
                    s\0\0\xbb\x80\x06\0\x05value?\xd0\0\0\0\0\0\0\0\x03\0\x05ticks\0\x01\x19@\x06\0\x05\
                    value?\xc0\0\0\0\0\0\0\0\x03\0\x05ticks\0\x01w\0\x06\0\x05value\0\0\0\0\0\0\0\0\0\x03\0\
                    \x05ticks\0\x01\xd4\xc0\x06\0\x05value?\xc0\0\0\0\0\0\0\0\x03\0\x05tick\
                    s\0\x022\x80\x06\0\x05value?\xd0\0\0\0\0\0\0\0\x03\0\x05ticks\0\x02\x90\
                    @\x06\0\x05value?\xd8\0\0\0\0\0\0\0\x08\0\x08modifier\0\x07maximum\0\x0a\0\x1bminec\
                    raft:visual/moon_phase\x09\0\x09keyframes\x0a\0\0\0\x08\x03\0\x05tick\
                    s\0\0\0\0\x08\0\x05value\0\x09full_moon\0\x03\0\x05ticks\0\0]\xc0\
                    \x08\0\x05value\0\x0ewaning_gibbous\0\x03\0\x05ticks\0\0\xbb\x80\x08\
                    \0\x05value\0\x0dthird_quarter\0\x03\0\x05ticks\0\x01\x19@\x08\0\x05value\0\x0fwa\
                    ning_crescent\0\x03\0\x05ticks\0\x01w\0\x08\0\x05value\0\x08new_moon\0\
                    \x03\0\x05ticks\0\x01\xd4\xc0\x08\0\x05value\0\x0fwaxing_crescent\0\x03\0\x05tick\
                    s\0\x022\x80\x08\0\x05value\0\x0dfirst_quarter\0\x03\0\x05ticks\0\x02\x90\
                    @\x08\0\x05value\0\x0ewaxing_gibbous\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "villager_schedule",
                data: b"\
                    \x0a\x08\0\x05clock\0\x13minecraft:overworld\x03\0\x0cperiod_tick\
                    s\0\0]\xc0\x0a\0\x06tracks\x0a\0)minecraft:gameplay/baby_village\
                    r_activity\x09\0\x09keyframes\x0a\0\0\0\x05\x03\0\x05ticks\0\0\0\
                    \x0a\x08\0\x05value\0\x0eminecraft:idle\0\x03\0\x05ticks\0\0\x0b\
                    \xb8\x08\0\x05value\0\x0eminecraft:play\0\x03\0\x05ticks\0\0\x17\
                    p\x08\0\x05value\0\x0eminecraft:idle\0\x03\0\x05ticks\0\0'\x10\x08\0\
                    \x05value\0\x0eminecraft:play\0\x03\0\x05ticks\0\0.\xe0\x08\0\x05value\0\x0eminec\
                    raft:rest\0\0\x0a\0$minecraft:gameplay/villager_activity\x09\0\x09\
                    keyframes\x0a\0\0\0\x05\x03\0\x05ticks\0\0\0\x0a\x08\0\x05value\0\x0eminec\
                    raft:idle\0\x03\0\x05ticks\0\0\x07\xd0\x08\0\x05value\0\x0eminec\
                    raft:work\0\x03\0\x05ticks\0\0#(\x08\0\x05value\0\x0eminecraft:meet\0\
                    \x03\0\x05ticks\0\0*\xf8\x08\0\x05value\0\x0eminecraft:idle\0\x03\
                    \0\x05ticks\0\0.\xe0\x08\0\x05value\0\x0eminecraft:rest\0\0\0\0",
            },
        ],
    },
    StaticRegistry {
        registry_id: "dialog",
        entries: &[
            StaticRegistryEntry {
                name: "custom_options",
                data: b"\
                    \x0a\x03\0\x0cbutton_width\0\0\x016\x03\0\x07columns\0\0\0\x01\x08\0\x07\
                    dialogs\0!#minecraft:pause_screen_additions\x0a\0\x0bexit_action\
                    \x0a\0\x05label\x08\0\x09translate\0\x08gui.back\0\x03\0\x05width\0\0\0\
                    \xc8\0\x0a\0\x0eexternal_title\x08\0\x09translate\0\x13menu.custom_option\
                    s\0\x0a\0\x05title\x08\0\x09translate\0\x19menu.custom_options.title\0\
                    \x08\0\x04type\0\x15minecraft:dialog_list\0",
            },
            StaticRegistryEntry {
                name: "quick_actions",
                data: b"\
                    \x0a\x03\0\x0cbutton_width\0\0\x016\x03\0\x07columns\0\0\0\x01\x08\0\x07\
                    dialogs\0\x18#minecraft:quick_actions\x0a\0\x0bexit_action\x0a\0\x05lab\
                    el\x08\0\x09translate\0\x08gui.back\0\x03\0\x05width\0\0\0\xc8\0\
                    \x0a\0\x0eexternal_title\x08\0\x09translate\0\x12menu.quick_acti\
                    ons\0\x0a\0\x05title\x08\0\x09translate\0\x18menu.quick_actions.title\0\
                    \x08\0\x04type\0\x15minecraft:dialog_list\0",
            },
            StaticRegistryEntry {
                name: "server_links",
                data: b"\
                    \x0a\x03\0\x0cbutton_width\0\0\x016\x03\0\x07columns\0\0\0\x01\x0a\0\
                    \x0bexit_action\x0a\0\x05label\x08\0\x09translate\0\x08gui.back\0\x03\0\x05width\0\0\0\
                    \xc8\0\x0a\0\x0eexternal_title\x08\0\x09translate\0\x11menu.serv\
                    er_links\0\x0a\0\x05title\x08\0\x09translate\0\x17menu.server_links.t\
                    itle\0\x08\0\x04type\0\x16minecraft:server_links\0",
            },
        ],
    },
    StaticRegistry {
        registry_id: "world_clock",
        entries: &[
            StaticRegistryEntry {
                name: "overworld",
                data: b"\n\0",
            },
            StaticRegistryEntry {
                name: "the_end",
                data: b"\n\0",
            },
        ],
    },
    StaticRegistry {
        registry_id: "test_environment",
        entries: &[StaticRegistryEntry {
            name: "default",
            data: b"\
                \x0a\x09\0\x0bdefinitions\0\0\0\0\0\x08\0\x04type\0\x10minecraft:all_\
                of\0",
        }],
    },
    StaticRegistry {
        registry_id: "test_instance",
        entries: &[StaticRegistryEntry {
            name: "always_pass",
            data: b"\
                \x0a\x08\0\x0benvironment\0\x11minecraft:default\x08\0\x08function\
                \0\x15minecraft:always_pass\x03\0\x09max_ticks\0\0\0\x01\x01\0\x08\
                required\0\x03\0\x0bsetup_ticks\0\0\0\x01\x08\0\x09structure\0\x0f\
                minecraft:empty\x08\0\x04type\0\x12minecraft:function\0",
        }],
    },
    StaticRegistry {
        registry_id: "sulfur_cube_archetype",
        entries: &[
            StaticRegistryEntry {
                name: "bouncy",
                data: b"\
                    \x0a\x09\0\x13attribute_modifiers\x0a\0\0\0\x05\x06\0\x06amount\xc0\0\0\
                    \0\0\0\0\0\x08\0\x09attribute\0\x1eminecraft:knockback_resistanc\
                    e\x08\0\x02id\0)minecraft:bouncy_add_knockback_resistance\x08\0\x09\
                    operation\0\x09add_value\0\x06\0\x06amount\xc0\0\0\0\0\0\0\0\x08\
                    \0\x09attribute\0(minecraft:explosion_knockback_resistance\x08\0\x02\
                    id\03minecraft:bouncy_add_explosion_knockback_resistance\x08\0\x09\
                    operation\0\x09add_value\0\x06\0\x06amount?\xec\xcc\xcc\xc0\0\0\0\x08\
                    \0\x09attribute\0\x14minecraft:bounciness\x08\0\x02id\0\x1fminec\
                    raft:bouncy_add_bounciness\x08\0\x09operation\0\x09add_value\0\x06\0\x06a\
                    mount\xbf\xe6ff`\0\0\0\x08\0\x09attribute\0\x1bminecraft:friction\
                    _modifier\x08\0\x02id\0&minecraft:bouncy_mul_friction_modifier\x08\0\
                    \x09operation\0\x14add_multiplied_total\0\x06\0\x06amount\xbf\xef\xae\x14\
                    {\0\0\0\x08\0\x09attribute\0\x1bminecraft:air_drag_modifier\x08\0\
                    \x02id\0&minecraft:bouncy_mul_air_drag_modifier\x08\0\x09operation\
                    \0\x14add_multiplied_total\0\x01\0\x07buoyant\x01\x08\0\x05items\0'#minec\
                    raft:sulfur_cube_archetype/bouncy\x0a\0\x13knockback_modifiers\x06\0\
                    \x10horizontal_power?\xdaffffff\x06\0\x0evertical_power?\xba\xe1\
                    G\xae\x14z\xe1\0\x0a\0\x0esound_settings\x08\0\x09hit_sound\0'minec\
                    raft:entity.sulfur_cube.bouncy.hit\x08\0\x0apush_sound\0(minecraf\
                    t:entity.sulfur_cube.bouncy.push\x06\0\x13push_sound_cooldown?\xe6fff\
                    fff\x06\0\x1cpush_sound_impulse_threshold?\xd3333333\0\0",
            },
            StaticRegistryEntry {
                name: "cold",
                data: b"\
                    \x0a\x09\0\x13attribute_modifiers\x0a\0\0\0\x05\x06\0\x06amount?\xe0\0\0\0\0\0\0\x08\
                    \0\x09attribute\0\x1eminecraft:knockback_resistance\x08\0\x02id\0'\
                    minecraft:cold_add_knockback_resistance\x08\0\x09operation\0\x09add_value\0\x06\0\x06a\
                    mount?\xe0\0\0\0\0\0\0\x08\0\x09attribute\0(minecraft:explosion_k\
                    nockback_resistance\x08\0\x02id\01minecraft:cold_add_explosion_k\
                    nockback_resistance\x08\0\x09operation\0\x09add_value\0\x06\0\x06a\
                    mount?\xb9\x99\x99\xa0\0\0\0\x08\0\x09attribute\0\x14minecraft:bou\
                    nciness\x08\0\x02id\0\x1dminecraft:cold_add_bounciness\x08\0\x09op\
                    eration\0\x09add_value\0\x06\0\x06amount\xbf\xeefff\0\0\0\x08\0\x09\
                    attribute\0\x1bminecraft:friction_modifier\x08\0\x02id\0$minecraf\
                    t:cold_mul_friction_modifier\x08\0\x09operation\0\x14add_multipli\
                    ed_total\0\x06\0\x06amount\xbf\xef\xae\x14{\0\0\0\x08\0\x09attrib\
                    ute\0\x1bminecraft:air_drag_modifier\x08\0\x02id\0$minecraft:cold_mul_\
                    air_drag_modifier\x08\0\x09operation\0\x14add_multiplied_total\0\x08\0\x05\
                    items\0%#minecraft:sulfur_cube_archetype/cold\x0a\0\x13knockback\
                    _modifiers\x06\0\x10horizontal_power?\xe5333333\x06\0\x0evertica\
                    l_power?\xb7\x0a=p\xa3\xd7\x0a\0\x09\0\x16location_based_effects\x0a\
                    \0\0\0\x01\x0a\0\x06effect\x0a\0\x0bblock_state\x08\0\x02id\0\x15minec\
                    raft:frosted_ice\x0a\0\x0aproperties\x08\0\x03age\0\x010\0\0\x06\0\x06h\
                    eight?\xf0\0\0\0\0\0\0\x09\0\x06offset\x03\0\0\0\x03\0\0\0\0\xff\xff\xff\xff\
                    \0\0\0\0\x0a\0\x09predicate\x09\0\x0apredicates\x0a\0\0\0\x04\x09\0\x06offset\x03\
                    \0\0\0\x03\0\0\0\0\0\0\0\x01\0\0\0\0\x08\0\x03tag\0\x0dminecraft:ai\
                    r\x08\0\x04type\0\x1cminecraft:matching_block_tag\0\x08\0\x06blocks\0\x0fm\
                    inecraft:water\x08\0\x04type\0\x19minecraft:matching_blocks\0\x08\0\
                    \x06fluids\0\x0fminecraft:water\x0a\0\x05state\x08\0\x06source\0\x04true\
                    \0\x08\0\x04type\0\x19minecraft:matching_fluids\0\x08\0\x04type\0\x16m\
                    inecraft:unobstructed\0\x08\0\x04type\0\x10minecraft:all_of\0\x06\
                    \0\x06radius@\x08\0\0\0\0\0\0\x08\0\x12trigger_game_event\0\x15m\
                    inecraft:block_place\x08\0\x04type\0\x16minecraft:replace_disk\0\x0a\
                    \0\x0crequirements\x09\0\x05terms\x0a\0\0\0\x02\x08\0\x06entity\0\
                    \x04this\x0a\0\x09predicate\x0a\0\x0fminecraft:flags\x01\0\x0cis\
                    _on_ground\x01\0\0\x08\0\x04type\0\x1bminecraft:entity_properties\0\
                    \x0a\0\x04term\x08\0\x06entity\0\x04this\x0a\0\x09predicate\x0a\0\
                    \x11minecraft:vehicle\0\0\x08\0\x04type\0\x1bminecraft:entity_prop\
                    erties\0\x08\0\x04type\0\x12minecraft:inverted\0\x08\0\x04type\0\x10mi\
                    necraft:all_of\0\0\x0a\0\x0esound_settings\x08\0\x09hit_sound\0-m\
                    inecraft:entity.sulfur_cube.fast_sliding.hit\x08\0\x0apush_sound\0\
                    .minecraft:entity.sulfur_cube.fast_sliding.push\x06\0\x13push_sou\
                    nd_cooldown?\xf0\0\0\0\0\0\0\x06\0\x1cpush_sound_impulse_threshold\
                    ?\xa9\x99\x99\x99\x99\x99\x9a\0\0",
            },
            StaticRegistryEntry {
                name: "explosive",
                data: b"\
                    \x0a\x09\0\x13attribute_modifiers\x0a\0\0\0\x05\x06\0\x06amount\xbf\xf0\0\0\0\
                    \0\0\0\x08\0\x09attribute\0\x1eminecraft:knockback_resistance\x08\0\x02\
                    id\0,minecraft:explosive_add_knockback_resistance\x08\0\x09opera\
                    tion\0\x09add_value\0\x06\0\x06amount\xbf\xf0\0\0\0\0\0\0\x08\0\x09\
                    attribute\0(minecraft:explosion_knockback_resistance\x08\0\x02id\06minec\
                    raft:explosive_add_explosion_knockback_resistance\x08\0\x09opera\
                    tion\0\x09add_value\0\x06\0\x06amount?\xe0\0\0\0\0\0\0\x08\0\x09\
                    attribute\0\x14minecraft:bounciness\x08\0\x02id\0\"minecraft:exp\
                    losive_add_bounciness\x08\0\x09operation\0\x09add_value\0\x06\0\x06a\
                    mount\xbf\xe6ff`\0\0\0\x08\0\x09attribute\0\x1bminecraft:friction\
                    _modifier\x08\0\x02id\0)minecraft:explosive_mul_friction_modifie\
                    r\x08\0\x09operation\0\x14add_multiplied_total\0\x06\0\x06amount\xbf\xe6f\
                    f`\0\0\0\x08\0\x09attribute\0\x1bminecraft:air_drag_modifier\x08\0\
                    \x02id\0)minecraft:explosive_mul_air_drag_modifier\x08\0\x09opera\
                    tion\0\x14add_multiplied_total\0\x01\0\x07buoyant\x01\x0a\0\x09explosi\
                    on\x01\0\x0bcauses_fire\0\x03\0\x04fuse\0\0\0x\x03\0\x05power\0\0\
                    \0\x03\0\x08\0\x05items\0*#minecraft:sulfur_cube_archetype/explosi\
                    ve\x0a\0\x13knockback_modifiers\x06\0\x10horizontal_power?\xdaffffff\x06\
                    \0\x0evertical_power?\xb7\x0a=p\xa3\xd7\x0a\0\x0a\0\x0esound_settings\
                    \x08\0\x09hit_sound\0*minecraft:entity.sulfur_cube.explosive.hit\
                    \x08\0\x0apush_sound\0+minecraft:entity.sulfur_cube.explosive.pu\
                    sh\x06\0\x13push_sound_cooldown?\xe6ffffff\x06\0\x1cpush_sound_im\
                    pulse_threshold?\xb9\x99\x99\x99\x99\x99\x9a\0\0",
            },
            StaticRegistryEntry {
                name: "fast_flat",
                data: b"\
                    \x0a\x09\0\x13attribute_modifiers\x0a\0\0\0\x05\x06\0\x06amount\xbf\xf0\0\0\0\
                    \0\0\0\x08\0\x09attribute\0\x1eminecraft:knockback_resistance\x08\0\x02\
                    id\0,minecraft:fast_flat_add_knockback_resistance\x08\0\x09opera\
                    tion\0\x09add_value\0\x06\0\x06amount\xbf\xf0\0\0\0\0\0\0\x08\0\x09\
                    attribute\0(minecraft:explosion_knockback_resistance\x08\0\x02id\06minec\
                    raft:fast_flat_add_explosion_knockback_resistance\x08\0\x09opera\
                    tion\0\x09add_value\0\x06\0\x06amount?\xe0\0\0\0\0\0\0\x08\0\x09\
                    attribute\0\x14minecraft:bounciness\x08\0\x02id\0\"minecraft:fas\
                    t_flat_add_bounciness\x08\0\x09operation\0\x09add_value\0\x06\0\x06a\
                    mount\xbf\xe9\x99\x99\x98\0\0\0\x08\0\x09attribute\0\x1bminecraf\
                    t:friction_modifier\x08\0\x02id\0)minecraft:fast_flat_mul_friction\
                    _modifier\x08\0\x09operation\0\x14add_multiplied_total\0\x06\0\x06a\
                    mount\xbf\xef\xae\x14{\0\0\0\x08\0\x09attribute\0\x1bminecraft:ai\
                    r_drag_modifier\x08\0\x02id\0)minecraft:fast_flat_mul_air_drag_m\
                    odifier\x08\0\x09operation\0\x14add_multiplied_total\0\x08\0\x05\
                    items\0*#minecraft:sulfur_cube_archetype/fast_flat\x0a\0\x13knock\
                    back_modifiers\x06\0\x10horizontal_power?\xed333333\x06\0\x0ever\
                    tical_power?\xb7\x0a=p\xa3\xd7\x0a\0\x0a\0\x0esound_settings\x08\0\x09hi\
                    t_sound\0*minecraft:entity.sulfur_cube.fast_flat.hit\x08\0\x0apus\
                    h_sound\0+minecraft:entity.sulfur_cube.fast_flat.push\x06\0\x13p\
                    ush_sound_cooldown?\xec\xcc\xcc\xcc\xcc\xcc\xcd\x06\0\x1cpush_sou\
                    nd_impulse_threshold?\x9e\xb8Q\xeb\x85\x1e\xb8\0\0",
            },
            StaticRegistryEntry {
                name: "fast_sliding",
                data: b"\
                    \x0a\x09\0\x13attribute_modifiers\x0a\0\0\0\x05\x06\0\x06amount?\xe0\0\0\0\0\0\0\x08\
                    \0\x09attribute\0\x1eminecraft:knockback_resistance\x08\0\x02id\0/\
                    minecraft:fast_sliding_add_knockback_resistance\x08\0\x09operation\
                    \0\x09add_value\0\x06\0\x06amount?\xe0\0\0\0\0\0\0\x08\0\x09attr\
                    ibute\0(minecraft:explosion_knockback_resistance\x08\0\x02id\09m\
                    inecraft:fast_sliding_add_explosion_knockback_resistance\x08\0\x09\
                    operation\0\x09add_value\0\x06\0\x06amount?\xb9\x99\x99\xa0\0\0\0\
                    \x08\0\x09attribute\0\x14minecraft:bounciness\x08\0\x02id\0%minec\
                    raft:fast_sliding_add_bounciness\x08\0\x09operation\0\x09add_value\0\x06\0\x06a\
                    mount\xbf\xeefff\0\0\0\x08\0\x09attribute\0\x1bminecraft:friction\
                    _modifier\x08\0\x02id\0,minecraft:fast_sliding_mul_friction_modif\
                    ier\x08\0\x09operation\0\x14add_multiplied_total\0\x06\0\x06amoun\
                    t\xbf\xef\xae\x14{\0\0\0\x08\0\x09attribute\0\x1bminecraft:air_dra\
                    g_modifier\x08\0\x02id\0,minecraft:fast_sliding_mul_air_drag_modif\
                    ier\x08\0\x09operation\0\x14add_multiplied_total\0\x08\0\x05item\
                    s\0-#minecraft:sulfur_cube_archetype/fast_sliding\x0a\0\x13knock\
                    back_modifiers\x06\0\x10horizontal_power?\xe5333333\x06\0\x0ever\
                    tical_power?\xb7\x0a=p\xa3\xd7\x0a\0\x0a\0\x0esound_settings\x08\0\x09hi\
                    t_sound\0-minecraft:entity.sulfur_cube.fast_sliding.hit\x08\0\x0apus\
                    h_sound\0.minecraft:entity.sulfur_cube.fast_sliding.push\x06\0\x13p\
                    ush_sound_cooldown?\xf0\0\0\0\0\0\0\x06\0\x1cpush_sound_impulse_t\
                    hreshold?\xa9\x99\x99\x99\x99\x99\x9a\0\0",
            },
            StaticRegistryEntry {
                name: "high_resistance",
                data: b"\
                    \x0a\x09\0\x13attribute_modifiers\x0a\0\0\0\x05\x06\0\x06amount?\xe6ff`\
                    \0\0\0\x08\0\x09attribute\0\x1eminecraft:knockback_resistance\x08\0\x02\
                    id\02minecraft:high_resistance_add_knockback_resistance\x08\0\x09\
                    operation\0\x09add_value\0\x06\0\x06amount?\xe6ff`\0\0\0\x08\0\x09\
                    attribute\0(minecraft:explosion_knockback_resistance\x08\0\x02id\0<min\
                    ecraft:high_resistance_add_explosion_knockback_resistance\x08\0\x09\
                    operation\0\x09add_value\0\x06\0\x06amount?\xc9\x99\x99\xa0\0\0\0\
                    \x08\0\x09attribute\0\x14minecraft:bounciness\x08\0\x02id\0(minec\
                    raft:high_resistance_add_bounciness\x08\0\x09operation\0\x09add_value\0\x06\0\x06a\
                    mount\0\0\0\0\0\0\0\0\x08\0\x09attribute\0\x1bminecraft:friction\
                    _modifier\x08\0\x02id\0/minecraft:high_resistance_mul_friction_m\
                    odifier\x08\0\x09operation\0\x14add_multiplied_total\0\x06\0\x06a\
                    mount\xbf\xef\xae\x14{\0\0\0\x08\0\x09attribute\0\x1bminecraft:ai\
                    r_drag_modifier\x08\0\x02id\0/minecraft:high_resistance_mul_air_dra\
                    g_modifier\x08\0\x09operation\0\x14add_multiplied_total\0\x08\0\x05\
                    items\00#minecraft:sulfur_cube_archetype/high_resistance\x0a\0\x13knock\
                    back_modifiers\x06\0\x10horizontal_power?\xdaffffff\x06\0\x0ever\
                    tical_power?\xb7\x0a=p\xa3\xd7\x0a\0\x0a\0\x0esound_settings\x08\0\x09hi\
                    t_sound\00minecraft:entity.sulfur_cube.high_resistance.hit\x08\0\x0apus\
                    h_sound\01minecraft:entity.sulfur_cube.high_resistance.push\x06\0\
                    \x13push_sound_cooldown?\xe6ffffff\x06\0\x1cpush_sound_impulse_t\
                    hreshold?\x9e\xb8Q\xeb\x85\x1e\xb8\0\0",
            },
            StaticRegistryEntry {
                name: "hot",
                data: b"\
                    \x0a\x09\0\x13attribute_modifiers\x0a\0\0\0\x05\x06\0\x06amount\xbf\xf0\0\0\0\
                    \0\0\0\x08\0\x09attribute\0\x1eminecraft:knockback_resistance\x08\0\x02\
                    id\0&minecraft:hot_add_knockback_resistance\x08\0\x09operation\0\
                    \x09add_value\0\x06\0\x06amount\xbf\xf0\0\0\0\0\0\0\x08\0\x09att\
                    ribute\0(minecraft:explosion_knockback_resistance\x08\0\x02id\00\
                    minecraft:hot_add_explosion_knockback_resistance\x08\0\x09operation\
                    \0\x09add_value\0\x06\0\x06amount?\xe0\0\0\0\0\0\0\x08\0\x09attr\
                    ibute\0\x14minecraft:bounciness\x08\0\x02id\0\x1cminecraft:hot_add\
                    _bounciness\x08\0\x09operation\0\x09add_value\0\x06\0\x06amount\xbf\xe6f\
                    f`\0\0\0\x08\0\x09attribute\0\x1bminecraft:friction_modifier\x08\0\
                    \x02id\0#minecraft:hot_mul_friction_modifier\x08\0\x09operation\0\
                    \x14add_multiplied_total\0\x06\0\x06amount\xbf\xec\xcc\xcc\xcc\0\0\0\x08\
                    \0\x09attribute\0\x1bminecraft:air_drag_modifier\x08\0\x02id\0#minec\
                    raft:hot_mul_air_drag_modifier\x08\0\x09operation\0\x14add_multi\
                    plied_total\0\x01\0\x07buoyant\x01\x0a\0\x0econtact_damage\x06\0\x06a\
                    mount?\xf0\0\0\0\0\0\0\x01\0\x13attribute_to_source\0\x08\0\x0bd\
                    amage_type\0\x19minecraft:sulfur_cube_hot\0\x08\0\x05items\0$#minec\
                    raft:sulfur_cube_archetype/hot\x0a\0\x13knockback_modifiers\x06\0\
                    \x10horizontal_power?\xdaffffff\x06\0\x0evertical_power?\xb7\x0a=p\xa3\
                    \xd7\x0a\0\x0a\0\x0esound_settings\x08\0\x09hit_sound\0$minecraf\
                    t:entity.sulfur_cube.hot.hit\x08\0\x0apush_sound\0%minecraft:ent\
                    ity.sulfur_cube.hot.push\x06\0\x13push_sound_cooldown?\xe6ffffff\x06\
                    \0\x1cpush_sound_impulse_threshold?\xc9\x99\x99\x99\x99\x99\x9a\0\0",
            },
            StaticRegistryEntry {
                name: "light",
                data: b"\
                    \x0a\x09\0\x13attribute_modifiers\x0a\0\0\0\x05\x06\0\x06amount\xbf\xf0\0\0\0\
                    \0\0\0\x08\0\x09attribute\0\x1eminecraft:knockback_resistance\x08\0\x02\
                    id\0(minecraft:light_add_knockback_resistance\x08\0\x09operation\
                    \0\x09add_value\0\x06\0\x06amount\xbf\xf0\0\0\0\0\0\0\x08\0\x09att\
                    ribute\0(minecraft:explosion_knockback_resistance\x08\0\x02id\02\
                    minecraft:light_add_explosion_knockback_resistance\x08\0\x09opera\
                    tion\0\x09add_value\0\x06\0\x06amount?\xf0\0\0\0\0\0\0\x08\0\x09\
                    attribute\0\x14minecraft:bounciness\x08\0\x02id\0\x1eminecraft:lig\
                    ht_add_bounciness\x08\0\x09operation\0\x09add_value\0\x06\0\x06a\
                    mount\xbf\xe6ff`\0\0\0\x08\0\x09attribute\0\x1bminecraft:friction\
                    _modifier\x08\0\x02id\0%minecraft:light_mul_friction_modifier\x08\0\
                    \x09operation\0\x14add_multiplied_total\0\x06\0\x06amount?\xe9\x99\
                    \x99\x80\0\0\0\x08\0\x09attribute\0\x1bminecraft:air_drag_modifie\
                    r\x08\0\x02id\0%minecraft:light_mul_air_drag_modifier\x08\0\x09op\
                    eration\0\x14add_multiplied_total\0\x01\0\x07buoyant\x01\x08\0\x05\
                    items\0&#minecraft:sulfur_cube_archetype/light\x0a\0\x13knockback\
                    _modifiers\x06\0\x10horizontal_power?\xdaffffff\x06\0\x0evertica\
                    l_power?\xc7\x0a=p\xa3\xd7\x0a\0\x0a\0\x0esound_settings\x08\0\x09hi\
                    t_sound\0&minecraft:entity.sulfur_cube.light.hit\x08\0\x0apush_sou\
                    nd\0'minecraft:entity.sulfur_cube.light.push\x06\0\x13push_sound_cool\
                    down?\xe6ffffff\x06\0\x1cpush_sound_impulse_threshold?\xc9\x99\x99\
                    \x99\x99\x99\x9a\0\0",
            },
            StaticRegistryEntry {
                name: "regular",
                data: b"\
                    \x0a\x09\0\x13attribute_modifiers\x0a\0\0\0\x05\x06\0\x06amount\xbf\xf0\0\0\0\
                    \0\0\0\x08\0\x09attribute\0\x1eminecraft:knockback_resistance\x08\0\x02\
                    id\0*minecraft:regular_add_knockback_resistance\x08\0\x09operation\
                    \0\x09add_value\0\x06\0\x06amount\xbf\xf0\0\0\0\0\0\0\x08\0\x09att\
                    ribute\0(minecraft:explosion_knockback_resistance\x08\0\x02id\04minec\
                    raft:regular_add_explosion_knockback_resistance\x08\0\x09operation\
                    \0\x09add_value\0\x06\0\x06amount?\xe0\0\0\0\0\0\0\x08\0\x09attr\
                    ibute\0\x14minecraft:bounciness\x08\0\x02id\0 minecraft:regular_a\
                    dd_bounciness\x08\0\x09operation\0\x09add_value\0\x06\0\x06amoun\
                    t\xbf\xe6ff`\0\0\0\x08\0\x09attribute\0\x1bminecraft:friction_modif\
                    ier\x08\0\x02id\0'minecraft:regular_mul_friction_modifier\x08\0\x09\
                    operation\0\x14add_multiplied_total\0\x06\0\x06amount\xbf\xec\xcc\xcc\xcc\0\0\0\x08\
                    \0\x09attribute\0\x1bminecraft:air_drag_modifier\x08\0\x02id\0'm\
                    inecraft:regular_mul_air_drag_modifier\x08\0\x09operation\0\x14add_multi\
                    plied_total\0\x01\0\x07buoyant\x01\x08\0\x05items\0(#minecraft:sulfur_c\
                    ube_archetype/regular\x0a\0\x13knockback_modifiers\x06\0\x10hori\
                    zontal_power?\xdaffffff\x06\0\x0evertical_power?\xb7\x0a=p\xa3\xd7\
                    \x0a\0\x0a\0\x0esound_settings\x08\0\x09hit_sound\0(minecraft:ent\
                    ity.sulfur_cube.regular.hit\x08\0\x0apush_sound\0)minecraft:entity.s\
                    ulfur_cube.regular.push\x06\0\x13push_sound_cooldown?\xe0\0\0\0\0\0\0\x06\0\x1cp\
                    ush_sound_impulse_threshold?\xc9\x99\x99\x99\x99\x99\x9a\0\0",
            },
            StaticRegistryEntry {
                name: "slow_bouncy",
                data: b"\
                    \x0a\x09\0\x13attribute_modifiers\x0a\0\0\0\x05\x06\0\x06amount?\xd9\x99\x99\xa0\
                    \0\0\0\x08\0\x09attribute\0\x1eminecraft:knockback_resistance\x08\0\x02\
                    id\0.minecraft:slow_bouncy_add_knockback_resistance\x08\0\x09opera\
                    tion\0\x09add_value\0\x06\0\x06amount?\xd9\x99\x99\xa0\0\0\0\x08\
                    \0\x09attribute\0(minecraft:explosion_knockback_resistance\x08\0\x02\
                    id\08minecraft:slow_bouncy_add_explosion_knockback_resistance\x08\0\x09\
                    operation\0\x09add_value\0\x06\0\x06amount?\xe333@\0\0\0\x08\0\x09\
                    attribute\0\x14minecraft:bounciness\x08\0\x02id\0$minecraft:slow_bouncy\
                    _add_bounciness\x08\0\x09operation\0\x09add_value\0\x06\0\x06amoun\
                    t\xbf\xe6ff`\0\0\0\x08\0\x09attribute\0\x1bminecraft:friction_modif\
                    ier\x08\0\x02id\0+minecraft:slow_bouncy_mul_friction_modifier\x08\0\
                    \x09operation\0\x14add_multiplied_total\0\x06\0\x06amount\xbf\xeefff\0\
                    \0\0\x08\0\x09attribute\0\x1bminecraft:air_drag_modifier\x08\0\x02\
                    id\0+minecraft:slow_bouncy_mul_air_drag_modifier\x08\0\x09operation\
                    \0\x14add_multiplied_total\0\x08\0\x05items\0,#minecraft:sulfur_c\
                    ube_archetype/slow_bouncy\x0a\0\x13knockback_modifiers\x06\0\x10hor\
                    izontal_power?\xdaffffff\x06\0\x0evertical_power?\xce\xb8Q\xeb\x85\x1e\
                    \xb8\0\x0a\0\x0esound_settings\x08\0\x09hit_sound\0,minecraft:ent\
                    ity.sulfur_cube.slow_bouncy.hit\x08\0\x0apush_sound\0-minecraft:ent\
                    ity.sulfur_cube.slow_bouncy.push\x06\0\x13push_sound_cooldown?\xe0\0\
                    \0\0\0\0\0\x06\0\x1cpush_sound_impulse_threshold?\xa9\x99\x99\x99\
                    \x99\x99\x9a\0\0",
            },
            StaticRegistryEntry {
                name: "slow_flat",
                data: b"\
                    \x0a\x09\0\x13attribute_modifiers\x0a\0\0\0\x05\x06\0\x06amount?\xe0\0\0\0\0\0\0\x08\
                    \0\x09attribute\0\x1eminecraft:knockback_resistance\x08\0\x02id\0,\
                    minecraft:slow_flat_add_knockback_resistance\x08\0\x09operation\0\
                    \x09add_value\0\x06\0\x06amount?\xe0\0\0\0\0\0\0\x08\0\x09attrib\
                    ute\0(minecraft:explosion_knockback_resistance\x08\0\x02id\06minec\
                    raft:slow_flat_add_explosion_knockback_resistance\x08\0\x09opera\
                    tion\0\x09add_value\0\x06\0\x06amount?\xd9\x99\x99\xa0\0\0\0\x08\
                    \0\x09attribute\0\x14minecraft:bounciness\x08\0\x02id\0\"minecraf\
                    t:slow_flat_add_bounciness\x08\0\x09operation\0\x09add_value\0\x06\0\x06a\
                    mount\xbf\xe3330\0\0\0\x08\0\x09attribute\0\x1bminecraft:friction\
                    _modifier\x08\0\x02id\0)minecraft:slow_flat_mul_friction_modifie\
                    r\x08\0\x09operation\0\x14add_multiplied_total\0\x06\0\x06amount\xbf\xec\xcc\xcc\xcc\0\0\0\x08\
                    \0\x09attribute\0\x1bminecraft:air_drag_modifier\x08\0\x02id\0)mi\
                    necraft:slow_flat_mul_air_drag_modifier\x08\0\x09operation\0\x14add_multi\
                    plied_total\0\x08\0\x05items\0*#minecraft:sulfur_cube_archetype/slow_fl\
                    at\x0a\0\x13knockback_modifiers\x06\0\x10horizontal_power?\xdaffffff\x06\
                    \0\x0evertical_power?\xba\xe1G\xae\x14z\xe1\0\x0a\0\x0esound_settings\
                    \x08\0\x09hit_sound\0*minecraft:entity.sulfur_cube.slow_flat.hit\
                    \x08\0\x0apush_sound\0+minecraft:entity.sulfur_cube.slow_flat.push\x06\0\
                    \x13push_sound_cooldown?\xec\xcc\xcc\xcc\xcc\xcc\xcd\x06\0\x1cpush_\
                    sound_impulse_threshold?\x9e\xb8Q\xeb\x85\x1e\xb8\0\0",
            },
            StaticRegistryEntry {
                name: "slow_sliding",
                data: b"\
                    \x0a\x09\0\x13attribute_modifiers\x0a\0\0\0\x05\x06\0\x06amount?\xe9\x99\
                    \x99\xa0\0\0\0\x08\0\x09attribute\0\x1eminecraft:knockback_resistanc\
                    e\x08\0\x02id\0/minecraft:slow_sliding_add_knockback_resistance\x08\0\x09\
                    operation\0\x09add_value\0\x06\0\x06amount?\xe9\x99\x99\xa0\0\0\0\
                    \x08\0\x09attribute\0(minecraft:explosion_knockback_resistance\x08\0\x02\
                    id\09minecraft:slow_sliding_add_explosion_knockback_resistance\x08\0\x09\
                    operation\0\x09add_value\0\x06\0\x06amount?\xb9\x99\x99\xa0\0\0\0\
                    \x08\0\x09attribute\0\x14minecraft:bounciness\x08\0\x02id\0%minec\
                    raft:slow_sliding_add_bounciness\x08\0\x09operation\0\x09add_value\0\x06\0\x06a\
                    mount\xbf\xeefff\0\0\0\x08\0\x09attribute\0\x1bminecraft:friction\
                    _modifier\x08\0\x02id\0,minecraft:slow_sliding_mul_friction_modif\
                    ier\x08\0\x09operation\0\x14add_multiplied_total\0\x06\0\x06amoun\
                    t\xbf\xef\xae\x14{\0\0\0\x08\0\x09attribute\0\x1bminecraft:air_dra\
                    g_modifier\x08\0\x02id\0,minecraft:slow_sliding_mul_air_drag_modif\
                    ier\x08\0\x09operation\0\x14add_multiplied_total\0\x08\0\x05item\
                    s\0-#minecraft:sulfur_cube_archetype/slow_sliding\x0a\0\x13knock\
                    back_modifiers\x06\0\x10horizontal_power?\xdaffffff\x06\0\x0ever\
                    tical_power?\xb7\x0a=p\xa3\xd7\x0a\0\x0a\0\x0esound_settings\x08\0\x09hi\
                    t_sound\0-minecraft:entity.sulfur_cube.slow_sliding.hit\x08\0\x0apus\
                    h_sound\0.minecraft:entity.sulfur_cube.slow_sliding.push\x06\0\x13p\
                    ush_sound_cooldown?\xf0\0\0\0\0\0\0\x06\0\x1cpush_sound_impulse_t\
                    hreshold?\x94z\xe1G\xae\x14{\0\0",
            },
            StaticRegistryEntry {
                name: "sticky",
                data: b"\
                    \x0a\x09\0\x13attribute_modifiers\x0a\0\0\0\x05\x06\0\x06amount\xc0\0\0\
                    \0\0\0\0\0\x08\0\x09attribute\0\x1eminecraft:knockback_resistanc\
                    e\x08\0\x02id\0)minecraft:sticky_add_knockback_resistance\x08\0\x09\
                    operation\0\x09add_value\0\x06\0\x06amount\xc0\0\0\0\0\0\0\0\x08\
                    \0\x09attribute\0(minecraft:explosion_knockback_resistance\x08\0\x02\
                    id\03minecraft:sticky_add_explosion_knockback_resistance\x08\0\x09\
                    operation\0\x09add_value\0\x06\0\x06amount\0\0\0\0\0\0\0\0\x08\0\
                    \x09attribute\0\x14minecraft:bounciness\x08\0\x02id\0\x1fminecraf\
                    t:sticky_add_bounciness\x08\0\x09operation\0\x09add_value\0\x06\0\x06a\
                    mount?\xf0\0\0\0\0\0\0\x08\0\x09attribute\0\x1bminecraft:friction\
                    _modifier\x08\0\x02id\0&minecraft:sticky_mul_friction_modifier\x08\0\
                    \x09operation\0\x14add_multiplied_total\0\x06\0\x06amount\xbf\xef\xae\x14\
                    {\0\0\0\x08\0\x09attribute\0\x1bminecraft:air_drag_modifier\x08\0\
                    \x02id\0&minecraft:sticky_mul_air_drag_modifier\x08\0\x09operation\
                    \0\x14add_multiplied_total\0\x08\0\x05items\0'#minecraft:sulfur_c\
                    ube_archetype/sticky\x0a\0\x13knockback_modifiers\x06\0\x10horizontal_po\
                    wer?\xdaffffff\x06\0\x0evertical_power?\xb7\x0a=p\xa3\xd7\x0a\0\x0a\
                    \0\x0esound_settings\x08\0\x09hit_sound\0'minecraft:entity.sulfur_c\
                    ube.sticky.hit\x08\0\x0apush_sound\0(minecraft:entity.sulfur_cube.st\
                    icky.push\x06\0\x13push_sound_cooldown?\xe0\0\0\0\0\0\0\x06\0\x1cp\
                    ush_sound_impulse_threshold?\xa9\x99\x99\x99\x99\x99\x9a\0\0",
            },
        ],
    },
    StaticRegistry {
        registry_id: "decorated_pot_pattern",
        entries: &[
            StaticRegistryEntry {
                name: "angler",
                data: b"\n\x08\0\x08asset_id\0 minecraft:angler_pottery_pattern\0",
            },
            StaticRegistryEntry {
                name: "archer",
                data: b"\n\x08\0\x08asset_id\0 minecraft:archer_pottery_pattern\0",
            },
            StaticRegistryEntry {
                name: "arms_up",
                data: b"\
                    \x0a\x08\0\x08asset_id\0!minecraft:arms_up_pottery_pattern\0",
            },
            StaticRegistryEntry {
                name: "blade",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x1fminecraft:blade_pottery_pattern\0",
            },
            StaticRegistryEntry {
                name: "brewer",
                data: b"\n\x08\0\x08asset_id\0 minecraft:brewer_pottery_pattern\0",
            },
            StaticRegistryEntry {
                name: "burn",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x1eminecraft:burn_pottery_pattern\0",
            },
            StaticRegistryEntry {
                name: "danger",
                data: b"\n\x08\0\x08asset_id\0 minecraft:danger_pottery_pattern\0",
            },
            StaticRegistryEntry {
                name: "explorer",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\"minecraft:explorer_pottery_pattern\0",
            },
            StaticRegistryEntry {
                name: "flow",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x1eminecraft:flow_pottery_pattern\0",
            },
            StaticRegistryEntry {
                name: "friend",
                data: b"\n\x08\0\x08asset_id\0 minecraft:friend_pottery_pattern\0",
            },
            StaticRegistryEntry {
                name: "guster",
                data: b"\n\x08\0\x08asset_id\0 minecraft:guster_pottery_pattern\0",
            },
            StaticRegistryEntry {
                name: "heart",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x1fminecraft:heart_pottery_pattern\0",
            },
            StaticRegistryEntry {
                name: "heartbreak",
                data: b"\
                    \x0a\x08\0\x08asset_id\0$minecraft:heartbreak_pottery_pattern\0",
            },
            StaticRegistryEntry {
                name: "howl",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x1eminecraft:howl_pottery_pattern\0",
            },
            StaticRegistryEntry {
                name: "miner",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x1fminecraft:miner_pottery_pattern\0",
            },
            StaticRegistryEntry {
                name: "mourner",
                data: b"\
                    \x0a\x08\0\x08asset_id\0!minecraft:mourner_pottery_pattern\0",
            },
            StaticRegistryEntry {
                name: "plenty",
                data: b"\n\x08\0\x08asset_id\0 minecraft:plenty_pottery_pattern\0",
            },
            StaticRegistryEntry {
                name: "prize",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x1fminecraft:prize_pottery_pattern\0",
            },
            StaticRegistryEntry {
                name: "scrape",
                data: b"\n\x08\0\x08asset_id\0 minecraft:scrape_pottery_pattern\0",
            },
            StaticRegistryEntry {
                name: "sheaf",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x1fminecraft:sheaf_pottery_pattern\0",
            },
            StaticRegistryEntry {
                name: "shelter",
                data: b"\
                    \x0a\x08\0\x08asset_id\0!minecraft:shelter_pottery_pattern\0",
            },
            StaticRegistryEntry {
                name: "skull",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x1fminecraft:skull_pottery_pattern\0",
            },
            StaticRegistryEntry {
                name: "snort",
                data: b"\
                    \x0a\x08\0\x08asset_id\0\x1fminecraft:snort_pottery_pattern\0",
            },
        ],
    },
    StaticRegistry {
        registry_id: "block_transformer",
        entries: &[
            StaticRegistryEntry {
                name: "axe",
                data: b"\
                    \x09\x0a\0\0\0\x07\x0a\0\x14block_state_provider\x09\0\x05rules\x0a\0\
                    \0\0\x19\x0a\0\x07if_true\x08\0\x06blocks\0\x12minecraft:oak_wood\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1bminecraft:stripped_oak_wood\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\
                    \0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\x11minecraft:oak_log\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1aminecraft:stripped_oak_log\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\
                    \0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\x17minecraft:dark_oak_wood\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0 minecraft:stripped_dark_oak_wood\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\
                    \0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\x16minecraft:dark_oak_log\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1fminecraft:stripped_dark_oak_log\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\
                    \0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\x17minecraft:pale_oak_wood\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0 minecraft:stripped_pale_oak_wood\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\
                    \0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\x16minecraft:pale_oak_log\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1fminecraft:stripped_pale_oak_log\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\
                    \0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\x15minecraft:poplar_wood\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1eminecraft:stripped_poplar_wood\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\
                    \0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\x14minecraft:poplar_log\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1dminecraft:stripped_poplar_log\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\
                    \0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\x15minecraft:acacia_wood\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1eminecraft:stripped_acacia_wood\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\
                    \0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\x14minecraft:acacia_log\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1dminecraft:stripped_acacia_log\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\
                    \0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\x15minecraft:cherry_wood\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1eminecraft:stripped_cherry_wood\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\
                    \0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\x14minecraft:cherry_log\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1dminecraft:stripped_cherry_log\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\
                    \0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\x14minecraft:birch_wood\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1dminecraft:stripped_birch_wood\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\
                    \0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\x13minecraft:birch_log\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1cminecraft:stripped_birch_log\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\
                    \0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\x15minecraft:jungle_wood\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1eminecraft:stripped_jungle_wood\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\
                    \0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\x14minecraft:jungle_log\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1dminecraft:stripped_jungle_log\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\
                    \0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\x15minecraft:spruce_wood\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1eminecraft:stripped_spruce_wood\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\
                    \0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\x14minecraft:spruce_log\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1dminecraft:stripped_spruce_log\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\
                    \0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\x15minecraft:warped_stem\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1eminecraft:stripped_warped_stem\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\
                    \0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\x17minecraft:warped_hyphae\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0 minecraft:stripped_warped_hyphae\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\
                    \0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\x16minecraft:crimson_stem\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1fminecraft:stripped_crimson_stem\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\
                    \0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\x18minecraft:crimson_hyphae\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0!minecraft:stripped_crimson_hyphae\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\
                    \0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\x17minecraft:mangrove_wood\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0 minecraft:stripped_mangrove_wood\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\
                    \0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\x16minecraft:mangrove_log\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1fminecraft:stripped_mangrove_log\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\
                    \0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\x16minecraft:bamboo_block\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1fminecraft:stripped_bamboo_block\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\
                    \0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x08\0\x04type\0\x14m\
                    inecraft:rule_based\0\x03\0\x13item_damage_per_use\0\0\0\x01\x08\0\x05\
                    sound\0\x18minecraft:item.axe.strip\0\x0a\0\x14block_state_provider\x09\
                    \0\x05rules\x0a\0\0\0'\x0a\0\x07if_true\x08\0\x06blocks\0\x18min\
                    ecraft:exposed_copper\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0\x16minecraft:copper_block\0\x08\0\
                    \x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06\
                    blocks\0\x1aminecraft:weathered_copper\x08\0\x04type\0\x19minecraf\
                    t:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0\x18min\
                    ecraft:exposed_copper\0\x08\0\x04type\0\x19minecraft:copy_propert\
                    ies\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x19minecraft:oxidized_coppe\
                    r\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04then\x0a\
                    \0\x06source\x08\0\x02id\0\x1aminecraft:weathered_copper\0\x08\0\x04\
                    type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06\
                    blocks\0\x1cminecraft:exposed_cut_copper\x08\0\x04type\0\x19minec\
                    raft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0\x14minec\
                    raft:cut_copper\0\x08\0\x04type\0\x19minecraft:copy_properties\0\
                    \0\x0a\0\x07if_true\x08\0\x06blocks\0\x1eminecraft:weathered_cut_c\
                    opper\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04then\x0a\
                    \0\x06source\x08\0\x02id\0\x1cminecraft:exposed_cut_copper\0\x08\
                    \0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06\
                    blocks\0\x1dminecraft:oxidized_cut_copper\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1eminecraft:weathered_cut_copper\0\x08\0\x04type\0\x19minec\
                    raft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0!minec\
                    raft:exposed_chiseled_copper\x08\0\x04type\0\x19minecraft:matchin\
                    g_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0\x19minecraf\
                    t:chiseled_copper\0\x08\0\x04type\0\x19minecraft:copy_properties\0\
                    \0\x0a\0\x07if_true\x08\0\x06blocks\0#minecraft:weathered_chisel\
                    ed_copper\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0!minecraft:exposed_chiseled_coppe\
                    r\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\"minecraft:oxidized_chiseled_copper\x08\0\x04\
                    type\0\x19minecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0#minecraft:weathered_chiseled_copper\0\x08\0\x04type\0\x19min\
                    ecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0!min\
                    ecraft:exposed_cut_copper_slab\x08\0\x04type\0\x19minecraft:matchin\
                    g_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0\x19minecraf\
                    t:cut_copper_slab\x0a\0\x0aproperties\x08\0\x04type\0\x06bottom\x08\0\x0bw\
                    aterlogged\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_prop\
                    erties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0#minecraft:weathered_\
                    cut_copper_slab\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0!minecraft:exposed_cut_copper_sla\
                    b\x0a\0\x0aproperties\x08\0\x04type\0\x06bottom\x08\0\x0bwaterlogge\
                    d\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\
                    \0\x07if_true\x08\0\x06blocks\0\"minecraft:oxidized_cut_copper_sla\
                    b\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04then\x0a\
                    \0\x06source\x08\0\x02id\0#minecraft:weathered_cut_copper_slab\x0a\0\x0apr\
                    operties\x08\0\x04type\0\x06bottom\x08\0\x0bwaterlogged\0\x05fals\
                    e\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0#minecraft:exposed_cut_copper_stairs\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1bminecraft:cut_copper_stairs\x0a\0\x0aproperties\x08\0\x06f\
                    acing\0\x05north\x08\0\x04half\0\x06bottom\x08\0\x05shape\0\x08str\
                    aight\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19min\
                    ecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0%min\
                    ecraft:weathered_cut_copper_stairs\x08\0\x04type\0\x19minecraft:mat\
                    ching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0#minec\
                    raft:exposed_cut_copper_stairs\x0a\0\x0aproperties\x08\0\x06facin\
                    g\0\x05north\x08\0\x04half\0\x06bottom\x08\0\x05shape\0\x08straight\
                    \x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19minecraf\
                    t:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0$minecraf\
                    t:oxidized_cut_copper_stairs\x08\0\x04type\0\x19minecraft:matchin\
                    g_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0%minecraft:weat\
                    hered_cut_copper_stairs\x0a\0\x0aproperties\x08\0\x06facing\0\x05north\x08\0\x04hal\
                    f\0\x06bottom\x08\0\x05shape\0\x08straight\x08\0\x0bwaterlogged\0\x05\
                    false\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0!minecraft:exposed_copper_trapdoor\x08\0\x04\
                    type\0\x19minecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x19minecraft:copper_trapdoor\x0a\0\x0aproperties\x08\0\x06f\
                    acing\0\x05north\x08\0\x04half\0\x06bottom\x08\0\x04open\0\x05fa\
                    lse\x08\0\x07powered\0\x05false\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\
                    \x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06\
                    blocks\0#minecraft:weathered_copper_trapdoor\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0!minecraft:exposed_copper_trapdoor\x0a\0\x0aproperties\x08\0\x06f\
                    acing\0\x05north\x08\0\x04half\0\x06bottom\x08\0\x04open\0\x05fa\
                    lse\x08\0\x07powered\0\x05false\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\
                    \x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06\
                    blocks\0\"minecraft:oxidized_copper_trapdoor\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0#minecraft:weathered_copper_trapdoor\x0a\0\x0aproperties\x08\
                    \0\x06facing\0\x05north\x08\0\x04half\0\x06bottom\x08\0\x04open\0\x05fa\
                    lse\x08\0\x07powered\0\x05false\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\
                    \x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06\
                    blocks\0\x1dminecraft:exposed_copper_bars\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x15minecraft:copper_bars\x0a\0\x0aproperties\x08\0\x04east\0\x05fa\
                    lse\x08\0\x05north\0\x05false\x08\0\x05south\0\x05false\x08\0\x0b\
                    waterlogged\0\x05false\x08\0\x04west\0\x05false\0\0\x08\0\x04type\0\x19min\
                    ecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x1fminec\
                    raft:weathered_copper_bars\x08\0\x04type\0\x19minecraft:matching\
                    _blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0\x1dminecraf\
                    t:exposed_copper_bars\x0a\0\x0aproperties\x08\0\x04east\0\x05fals\
                    e\x08\0\x05north\0\x05false\x08\0\x05south\0\x05false\x08\0\x0bw\
                    aterlogged\0\x05false\x08\0\x04west\0\x05false\0\0\x08\0\x04type\0\x19min\
                    ecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x1eminec\
                    raft:oxidized_copper_bars\x08\0\x04type\0\x19minecraft:matching_b\
                    locks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0\x1fminecraft:weat\
                    hered_copper_bars\x0a\0\x0aproperties\x08\0\x04east\0\x05false\x08\0\x05\
                    north\0\x05false\x08\0\x05south\0\x05false\x08\0\x0bwaterlogged\0\x05\
                    false\x08\0\x04west\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_prop\
                    erties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x1eminecraft:exposed_coppe\
                    r_grate\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0\x16minecraft:copper_grate\x0a\0\
                    \x0aproperties\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19min\
                    ecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0 minec\
                    raft:weathered_copper_grate\x08\0\x04type\0\x19minecraft:matchin\
                    g_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0\x1eminecraf\
                    t:exposed_copper_grate\x0a\0\x0aproperties\x08\0\x0bwaterlogged\0\x05\
                    false\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\x1fminecraft:oxidized_copper_grate\x08\0\x04\
                    type\0\x19minecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0 minecraft:weathered_copper_grate\x0a\0\x0aproperties\x08\0\x0bw\
                    aterlogged\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_prop\
                    erties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x1dminecraft:exposed_coppe\
                    r_bulb\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0\x15minecraft:copper_bulb\x0a\0\
                    \x0aproperties\x08\0\x03lit\0\x05false\x08\0\x07powered\0\x05fals\
                    e\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\x1fminecraft:weathered_copper_bulb\x08\0\x04\
                    type\0\x19minecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1dminecraft:exposed_copper_bulb\x0a\0\x0aproperties\x08\0\x03lit\0\
                    \x05false\x08\0\x07powered\0\x05false\0\0\x08\0\x04type\0\x19min\
                    ecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x1eminec\
                    raft:oxidized_copper_bulb\x08\0\x04type\0\x19minecraft:matching_b\
                    locks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0\x1fminecraft:weat\
                    hered_copper_bulb\x0a\0\x0aproperties\x08\0\x03lit\0\x05false\x08\0\x07\
                    powered\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_propert\
                    ies\0\0\x0a\0\x07if_true\x08\0\x06blocks\0 minecraft:exposed_coppe\
                    r_lantern\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0\x18minecraft:copper_lantern\x0a\0\x0apr\
                    operties\x08\0\x07hanging\0\x05false\x08\0\x0bwaterlogged\0\x05fa\
                    lse\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\"minecraft:weathered_copper_lantern\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0 minecraft:exposed_copper_lantern\x0a\0\x0aproperties\x08\0\x07h\
                    anging\0\x05false\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19min\
                    ecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0!min\
                    ecraft:oxidized_copper_lantern\x08\0\x04type\0\x19minecraft:matchin\
                    g_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0\"minecraf\
                    t:weathered_copper_lantern\x0a\0\x0aproperties\x08\0\x07hanging\0\x05fa\
                    lse\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19minec\
                    raft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0%minec\
                    raft:exposed_copper_golem_statue\x08\0\x04type\0\x19minecraft:mat\
                    ching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0\x1dminec\
                    raft:copper_golem_statue\x0a\0\x0aproperties\x08\0\x11copper_golem\
                    _pose\0\x08standing\x08\0\x06facing\0\x05north\x08\0\x0bwaterlogge\
                    d\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\
                    \0\x07if_true\x08\0\x06blocks\0'minecraft:weathered_copper_golem\
                    _statue\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0%minecraft:exposed_copper_golem\
                    _statue\x0a\0\x0aproperties\x08\0\x11copper_golem_pose\0\x08stand\
                    ing\x08\0\x06facing\0\x05north\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\
                    \x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06\
                    blocks\0&minecraft:oxidized_copper_golem_statue\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0'minecraft:weathered_copper_golem_statue\x0a\0\x0aproperties\x08\
                    \0\x11copper_golem_pose\0\x08standing\x08\0\x06facing\0\x05north\x08\0\x0bw\
                    aterlogged\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_prop\
                    erties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x1fminecraft:exposed_light\
                    ning_rod\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0\x17minecraft:lightning_rod\x0a\0\x0apr\
                    operties\x08\0\x06facing\0\x02up\x08\0\x07powered\0\x05false\x08\0\x0b\
                    waterlogged\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_prop\
                    erties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0!minecraft:weathered_\
                    lightning_rod\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0\x1fminecraft:exposed_lightning\
                    _rod\x0a\0\x0aproperties\x08\0\x06facing\0\x02up\x08\0\x07powered\0\x05\
                    false\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19min\
                    ecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0 minec\
                    raft:oxidized_lightning_rod\x08\0\x04type\0\x19minecraft:matchin\
                    g_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0!minecraft:weat\
                    hered_lightning_rod\x0a\0\x0aproperties\x08\0\x06facing\0\x02up\x08\
                    \0\x07powered\0\x05false\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\
                    \x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06\
                    blocks\0\x1eminecraft:exposed_copper_chain\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x16minecraft:copper_chain\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\
                    \x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19minecraf\
                    t:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0 minecraf\
                    t:weathered_copper_chain\x08\0\x04type\0\x19minecraft:matching_b\
                    locks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0\x1eminecraft:exp\
                    osed_copper_chain\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\x08\0\x0bw\
                    aterlogged\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_prop\
                    erties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x1fminecraft:oxidized_coppe\
                    r_chain\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0 minecraft:weathered_copper_chai\
                    n\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\x08\0\x0bwaterlogged\0\x05\
                    false\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x08\0\
                    \x04type\0\x14minecraft:rule_based\0\x01\0\x0econsume_on_use\0\x03\0\
                    \x13item_damage_per_use\0\0\0\x01\x08\0\x08particle\0\x06scrape\x08\0\x05\
                    sound\0\x19minecraft:item.axe.scrape\0\x0a\0\x14block_state_prov\
                    ider\x09\0\x05rules\x0a\0\0\0\x03\x0a\0\x07if_true\x08\0\x06blocks\0\x1eminec\
                    raft:exposed_copper_chest\x08\0\x04type\0\x19minecraft:matching_b\
                    locks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0\x16minecraft:coppe\
                    r_chest\x0a\0\x0aproperties\x08\0\x06facing\0\x05north\x08\0\x04type\0\x06sing\
                    le\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19minecraf\
                    t:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0 minecraf\
                    t:weathered_copper_chest\x08\0\x04type\0\x19minecraft:matching_b\
                    locks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0\x1eminecraft:exp\
                    osed_copper_chest\x0a\0\x0aproperties\x08\0\x06facing\0\x05north\x08\0\x04type\0\x06sing\
                    le\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19minecraf\
                    t:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x1fminec\
                    raft:oxidized_copper_chest\x08\0\x04type\0\x19minecraft:matching\
                    _blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0 minecraft:weat\
                    hered_copper_chest\x0a\0\x0aproperties\x08\0\x06facing\0\x05north\x08\0\x04type\0\x06sing\
                    le\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19minecraf\
                    t:copy_properties\0\0\x08\0\x04type\0\x14minecraft:rule_based\0\x01\
                    \0\x0econsume_on_use\0\x03\0\x13item_damage_per_use\0\0\0\x01\x08\0\x08\
                    particle\0\x06scrape\x08\0\x05sound\0\x19minecraft:item.axe.scrap\
                    e\x08\0\x0etransform_type\0\x0ccopper_chest\x01\0\x15update_from_neighb\
                    ors\0\0\x0a\0\x14block_state_provider\x09\0\x05rules\x0a\0\0\0\x03\x0a\
                    \0\x07if_true\x08\0\x06blocks\0\x1dminecraft:exposed_copper_door\x08\
                    \0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x15minecraft:copper_door\x0a\0\x0aproperties\x08\0\x06facin\
                    g\0\x05north\x08\0\x04half\0\x05lower\x08\0\x05hinge\0\x04left\x08\
                    \0\x04open\0\x05false\x08\0\x07powered\0\x05false\0\0\x08\0\x04type\0\x19min\
                    ecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x1fminec\
                    raft:weathered_copper_door\x08\0\x04type\0\x19minecraft:matching\
                    _blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0\x1dminecraf\
                    t:exposed_copper_door\x0a\0\x0aproperties\x08\0\x06facing\0\x05north\x08\0\x04hal\
                    f\0\x05lower\x08\0\x05hinge\0\x04left\x08\0\x04open\0\x05false\x08\0\x07\
                    powered\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_propert\
                    ies\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x1eminecraft:oxidized_coppe\
                    r_door\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0\x1fminecraft:weathered_copper_door\x0a\
                    \0\x0aproperties\x08\0\x06facing\0\x05north\x08\0\x04half\0\x05l\
                    ower\x08\0\x05hinge\0\x04left\x08\0\x04open\0\x05false\x08\0\x07\
                    powered\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_propert\
                    ies\0\0\x08\0\x04type\0\x14minecraft:rule_based\0\x01\0\x0econsume_on_u\
                    se\0\x03\0\x13item_damage_per_use\0\0\0\x01\x08\0\x08particle\0\x06\
                    scrape\x08\0\x05sound\0\x19minecraft:item.axe.scrape\x01\0\x15upd\
                    ate_from_neighbors\0\0\x0a\0\x14block_state_provider\x09\0\x05rule\
                    s\x0a\0\0\04\x0a\0\x07if_true\x08\0\x06blocks\0\x1cminecraft:waxe\
                    d_copper_block\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0\x16minecraft:copper_block\0\x08\0\
                    \x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06\
                    blocks\0\x1eminecraft:waxed_exposed_copper\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x18minecraft:exposed_copper\0\x08\0\x04type\0\x19minecraft:copy_prop\
                    erties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0 minecraft:waxed_weat\
                    hered_copper\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0\x1aminecraft:weathered_copper\0\x08\
                    \0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06\
                    blocks\0\x1fminecraft:waxed_oxidized_copper\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x19minecraft:oxidized_copper\0\x08\0\x04type\0\x19minecraft:copy_prop\
                    erties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x1aminecraft:waxed\
                    _cut_copper\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0\x14minecraft:cut_copper\0\x08\0\x04\
                    type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06\
                    blocks\0\"minecraft:waxed_exposed_cut_copper\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1cminecraft:exposed_cut_copper\0\x08\0\x04type\0\x19minecraf\
                    t:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0$minecraf\
                    t:waxed_weathered_cut_copper\x08\0\x04type\0\x19minecraft:matchin\
                    g_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0\x1eminecraf\
                    t:weathered_cut_copper\0\x08\0\x04type\0\x19minecraft:copy_propert\
                    ies\0\0\x0a\0\x07if_true\x08\0\x06blocks\0#minecraft:waxed_oxidized_cut_c\
                    opper\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04then\x0a\
                    \0\x06source\x08\0\x02id\0\x1dminecraft:oxidized_cut_copper\0\x08\
                    \0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06\
                    blocks\0\x1fminecraft:waxed_cut_copper_slab\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x19minecraft:cut_copper_slab\x0a\0\x0aproperties\x08\0\x04type\0\x06bot\
                    tom\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19minec\
                    raft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0'minec\
                    raft:waxed_exposed_cut_copper_slab\x08\0\x04type\0\x19minecraft:mat\
                    ching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0!minec\
                    raft:exposed_cut_copper_slab\x0a\0\x0aproperties\x08\0\x04type\0\x06bot\
                    tom\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19minec\
                    raft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0)minec\
                    raft:waxed_weathered_cut_copper_slab\x08\0\x04type\0\x19minecraf\
                    t:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0#\
                    minecraft:weathered_cut_copper_slab\x0a\0\x0aproperties\x08\0\x04type\0\x06bot\
                    tom\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19minec\
                    raft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0(minec\
                    raft:waxed_oxidized_cut_copper_slab\x08\0\x04type\0\x19minecraft:mat\
                    ching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0\"minec\
                    raft:oxidized_cut_copper_slab\x0a\0\x0aproperties\x08\0\x04type\0\x06bot\
                    tom\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19minec\
                    raft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0!minec\
                    raft:waxed_cut_copper_stairs\x08\0\x04type\0\x19minecraft:matchin\
                    g_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0\x1bminecraf\
                    t:cut_copper_stairs\x0a\0\x0aproperties\x08\0\x06facing\0\x05north\x08\0\x04hal\
                    f\0\x06bottom\x08\0\x05shape\0\x08straight\x08\0\x0bwaterlogged\0\x05\
                    false\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0)minecraft:waxed_exposed_cut_copper_stairs\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0#minecraft:exposed_cut_copper_stairs\x0a\0\x0aproperties\x08\
                    \0\x06facing\0\x05north\x08\0\x04half\0\x06bottom\x08\0\x05shape\0\x08str\
                    aight\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19min\
                    ecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0+mi\
                    necraft:waxed_weathered_cut_copper_stairs\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0%minecraft:weathered_cut_copper_stairs\x0a\0\x0aproperties\x08\
                    \0\x06facing\0\x05north\x08\0\x04half\0\x06bottom\x08\0\x05shape\0\x08str\
                    aight\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19min\
                    ecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0*minec\
                    raft:waxed_oxidized_cut_copper_stairs\x08\0\x04type\0\x19minecraf\
                    t:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0$\
                    minecraft:oxidized_cut_copper_stairs\x0a\0\x0aproperties\x08\0\x06f\
                    acing\0\x05north\x08\0\x04half\0\x06bottom\x08\0\x05shape\0\x08str\
                    aight\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19min\
                    ecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x1fminec\
                    raft:waxed_chiseled_copper\x08\0\x04type\0\x19minecraft:matching\
                    _blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0\x19minecraf\
                    t:chiseled_copper\0\x08\0\x04type\0\x19minecraft:copy_properties\0\
                    \0\x0a\0\x07if_true\x08\0\x06blocks\0'minecraft:waxed_exposed_chis\
                    eled_copper\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0!minecraft:exposed_chiseled_coppe\
                    r\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0)minecraft:waxed_weathered_chiseled_copper\x08\
                    \0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0#minecraft:weathered_chiseled_copper\0\x08\0\x04type\0\x19min\
                    ecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0(minec\
                    raft:waxed_oxidized_chiseled_copper\x08\0\x04type\0\x19minecraft:mat\
                    ching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0\"minec\
                    raft:oxidized_chiseled_copper\0\x08\0\x04type\0\x19minecraft:copy_prop\
                    erties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x1fminecraft:waxed\
                    _copper_trapdoor\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0\x19minecraft:copper_trapdoor\x0a\
                    \0\x0aproperties\x08\0\x06facing\0\x05north\x08\0\x04half\0\x06bot\
                    tom\x08\0\x04open\0\x05false\x08\0\x07powered\0\x05false\x08\0\x0b\
                    waterlogged\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_prop\
                    erties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0'minecraft:waxed_exposed_coppe\
                    r_trapdoor\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0!minecraft:exposed_copper_trapdoor\x0a\
                    \0\x0aproperties\x08\0\x06facing\0\x05north\x08\0\x04half\0\x06bot\
                    tom\x08\0\x04open\0\x05false\x08\0\x07powered\0\x05false\x08\0\x0b\
                    waterlogged\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_prop\
                    erties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0)minecraft:waxed_weat\
                    hered_copper_trapdoor\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0#minecraft:weathered_copper_trapdoor\x0a\
                    \0\x0aproperties\x08\0\x06facing\0\x05north\x08\0\x04half\0\x06bot\
                    tom\x08\0\x04open\0\x05false\x08\0\x07powered\0\x05false\x08\0\x0b\
                    waterlogged\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_prop\
                    erties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0(minecraft:waxed_oxid\
                    ized_copper_trapdoor\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0\"minecraft:oxidized_copper_trapdoor\x0a\
                    \0\x0aproperties\x08\0\x06facing\0\x05north\x08\0\x04half\0\x06bot\
                    tom\x08\0\x04open\0\x05false\x08\0\x07powered\0\x05false\x08\0\x0b\
                    waterlogged\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_prop\
                    erties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x1bminecraft:waxed\
                    _copper_bars\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0\x15minecraft:copper_bars\x0a\0\
                    \x0aproperties\x08\0\x04east\0\x05false\x08\0\x05north\0\x05fals\
                    e\x08\0\x05south\0\x05false\x08\0\x0bwaterlogged\0\x05false\x08\0\x04\
                    west\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\
                    \0\x0a\0\x07if_true\x08\0\x06blocks\0#minecraft:waxed_exposed_coppe\
                    r_bars\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0\x1dminecraft:exposed_copper_bars\
                    \x0a\0\x0aproperties\x08\0\x04east\0\x05false\x08\0\x05north\0\x05fa\
                    lse\x08\0\x05south\0\x05false\x08\0\x0bwaterlogged\0\x05false\x08\0\x04\
                    west\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\
                    \0\x0a\0\x07if_true\x08\0\x06blocks\0%minecraft:waxed_weathered_\
                    copper_bars\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0\x1fminecraft:weathered_copper_bars\
                    \x0a\0\x0aproperties\x08\0\x04east\0\x05false\x08\0\x05north\0\x05fa\
                    lse\x08\0\x05south\0\x05false\x08\0\x0bwaterlogged\0\x05false\x08\0\x04\
                    west\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\
                    \0\x0a\0\x07if_true\x08\0\x06blocks\0$minecraft:waxed_oxidized_coppe\
                    r_bars\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0\x1eminecraft:oxidized_copper_bars\
                    \x0a\0\x0aproperties\x08\0\x04east\0\x05false\x08\0\x05north\0\x05fa\
                    lse\x08\0\x05south\0\x05false\x08\0\x0bwaterlogged\0\x05false\x08\0\x04\
                    west\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\
                    \0\x0a\0\x07if_true\x08\0\x06blocks\0\x1cminecraft:waxed_copper_grate\x08\0\x04\
                    type\0\x19minecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x16minecraft:copper_grate\x0a\0\x0aproperties\x08\0\x0bwaterl\
                    ogged\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\
                    \0\x0a\0\x07if_true\x08\0\x06blocks\0$minecraft:waxed_exposed_coppe\
                    r_grate\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0\x1eminecraft:exposed_copper_grate\x0a\0\
                    \x0aproperties\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19min\
                    ecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0&min\
                    ecraft:waxed_weathered_copper_grate\x08\0\x04type\0\x19minecraft:mat\
                    ching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0 minec\
                    raft:weathered_copper_grate\x0a\0\x0aproperties\x08\0\x0bwaterlogge\
                    d\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\
                    \0\x07if_true\x08\0\x06blocks\0%minecraft:waxed_oxidized_copper_grate\x08\0\x04\
                    type\0\x19minecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1fminecraft:oxidized_copper_grate\x0a\0\x0aproperties\x08\0\x0bw\
                    aterlogged\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_prop\
                    erties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x1bminecraft:waxed\
                    _copper_bulb\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0\x15minecraft:copper_bulb\x0a\0\
                    \x0aproperties\x08\0\x03lit\0\x05false\x08\0\x07powered\0\x05fals\
                    e\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0#minecraft:waxed_exposed_copper_bulb\x08\0\x04\
                    type\0\x19minecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1dminecraft:exposed_copper_bulb\x0a\0\x0aproperties\x08\0\x03lit\0\
                    \x05false\x08\0\x07powered\0\x05false\0\0\x08\0\x04type\0\x19min\
                    ecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0%min\
                    ecraft:waxed_weathered_copper_bulb\x08\0\x04type\0\x19minecraft:mat\
                    ching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0\x1fminec\
                    raft:weathered_copper_bulb\x0a\0\x0aproperties\x08\0\x03lit\0\x05fa\
                    lse\x08\0\x07powered\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_prop\
                    erties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0$minecraft:waxed_oxid\
                    ized_copper_bulb\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0\x1eminecraft:oxidized_copper_bulb\x0a\0\
                    \x0aproperties\x08\0\x03lit\0\x05false\x08\0\x07powered\0\x05fals\
                    e\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0#minecraft:waxed_copper_golem_statue\x08\0\x04\
                    type\0\x19minecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1dminecraft:copper_golem_statue\x0a\0\x0aproperties\x08\0\x11coppe\
                    r_golem_pose\0\x08standing\x08\0\x06facing\0\x05north\x08\0\x0bw\
                    aterlogged\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_prop\
                    erties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0+minecraft:waxed_exposed_coppe\
                    r_golem_statue\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0%minecraft:exposed_copper_golem\
                    _statue\x0a\0\x0aproperties\x08\0\x11copper_golem_pose\0\x08stand\
                    ing\x08\0\x06facing\0\x05north\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\
                    \x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06\
                    blocks\0-minecraft:waxed_weathered_copper_golem_statue\x08\0\x04\
                    type\0\x19minecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0'minecraft:weathered_copper_golem_statue\x0a\0\x0aproperties\x08\
                    \0\x11copper_golem_pose\0\x08standing\x08\0\x06facing\0\x05north\x08\0\x0bw\
                    aterlogged\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_prop\
                    erties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0,minecraft:waxed_oxid\
                    ized_copper_golem_statue\x08\0\x04type\0\x19minecraft:matching_b\
                    locks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0&minecraft:oxid\
                    ized_copper_golem_statue\x0a\0\x0aproperties\x08\0\x11copper_golem\
                    _pose\0\x08standing\x08\0\x06facing\0\x05north\x08\0\x0bwaterlogge\
                    d\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\
                    \0\x07if_true\x08\0\x06blocks\0\x1dminecraft:waxed_lightning_rod\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x17minecraft:lightning_rod\x0a\0\x0aproperties\x08\0\x06fac\
                    ing\0\x02up\x08\0\x07powered\0\x05false\x08\0\x0bwaterlogged\0\x05\
                    false\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0%minecraft:waxed_exposed_lightning_rod\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1fminecraft:exposed_lightning_rod\x0a\0\x0aproperties\x08\0\x06f\
                    acing\0\x02up\x08\0\x07powered\0\x05false\x08\0\x0bwaterlogged\0\x05\
                    false\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0'minecraft:waxed_weathered_lightning_rod\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0!minecraft:weathered_lightning_rod\x0a\0\x0aproperties\x08\0\x06f\
                    acing\0\x02up\x08\0\x07powered\0\x05false\x08\0\x0bwaterlogged\0\x05\
                    false\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0&minecraft:waxed_oxidized_lightning_rod\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0 minecraft:oxidized_lightning_rod\x0a\0\x0aproperties\x08\0\x06f\
                    acing\0\x02up\x08\0\x07powered\0\x05false\x08\0\x0bwaterlogged\0\x05\
                    false\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\x1eminecraft:waxed_copper_lantern\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x18minecraft:copper_lantern\x0a\0\x0aproperties\x08\0\x07hang\
                    ing\0\x05false\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19min\
                    ecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0&min\
                    ecraft:waxed_exposed_copper_lantern\x08\0\x04type\0\x19minecraft:mat\
                    ching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0 minec\
                    raft:exposed_copper_lantern\x0a\0\x0aproperties\x08\0\x07hanging\0\x05fa\
                    lse\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19minec\
                    raft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0(minec\
                    raft:waxed_weathered_copper_lantern\x08\0\x04type\0\x19minecraft:mat\
                    ching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0\"minec\
                    raft:weathered_copper_lantern\x0a\0\x0aproperties\x08\0\x07hanging\0\x05fa\
                    lse\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19minec\
                    raft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0'minec\
                    raft:waxed_oxidized_copper_lantern\x08\0\x04type\0\x19minecraft:mat\
                    ching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0!minec\
                    raft:oxidized_copper_lantern\x0a\0\x0aproperties\x08\0\x07hanging\0\x05fa\
                    lse\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19minec\
                    raft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x1cminec\
                    raft:waxed_copper_chain\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0\x16minecraft:copper_chain\x0a\0\x0apr\
                    operties\x08\0\x04axis\0\x01y\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\
                    \x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06\
                    blocks\0$minecraft:waxed_exposed_copper_chain\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1eminecraft:exposed_copper_chain\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\
                    \x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19minecraf\
                    t:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0&minecraf\
                    t:waxed_weathered_copper_chain\x08\0\x04type\0\x19minecraft:matchin\
                    g_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0 minecraft:weat\
                    hered_copper_chain\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\x08\0\x0bw\
                    aterlogged\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_prop\
                    erties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0%minecraft:waxed_oxid\
                    ized_copper_chain\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0\x1fminecraft:oxidized_copper_chai\
                    n\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\x08\0\x0bwaterlogged\0\x05\
                    false\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x08\0\
                    \x04type\0\x14minecraft:rule_based\0\x01\0\x0econsume_on_use\0\x03\0\
                    \x13item_damage_per_use\0\0\0\x01\x08\0\x08particle\0\x07wax_off\
                    \x08\0\x05sound\0\x1aminecraft:item.axe.wax_off\0\x0a\0\x14block_state\
                    _provider\x09\0\x05rules\x0a\0\0\0\x04\x0a\0\x07if_true\x08\0\x06\
                    blocks\0\x1cminecraft:waxed_copper_chest\x08\0\x04type\0\x19minec\
                    raft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0\x16min\
                    ecraft:copper_chest\x0a\0\x0aproperties\x08\0\x06facing\0\x05north\x08\0\x04type\0\x06sing\
                    le\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19minecraf\
                    t:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0$minecraf\
                    t:waxed_exposed_copper_chest\x08\0\x04type\0\x19minecraft:matchin\
                    g_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0\x1eminecraf\
                    t:exposed_copper_chest\x0a\0\x0aproperties\x08\0\x06facing\0\x05north\x08\0\x04type\0\x06sin\
                    gle\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19minec\
                    raft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0&minec\
                    raft:waxed_weathered_copper_chest\x08\0\x04type\0\x19minecraft:mat\
                    ching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0 minec\
                    raft:weathered_copper_chest\x0a\0\x0aproperties\x08\0\x06facing\0\x05north\x08\0\x04type\0\x06\
                    single\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19min\
                    ecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0%min\
                    ecraft:waxed_oxidized_copper_chest\x08\0\x04type\0\x19minecraft:mat\
                    ching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0\x1fminec\
                    raft:oxidized_copper_chest\x0a\0\x0aproperties\x08\0\x06facing\0\x05north\x08\0\x04type\0\x06\
                    single\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19min\
                    ecraft:copy_properties\0\0\x08\0\x04type\0\x14minecraft:rule_based\0\
                    \x01\0\x0econsume_on_use\0\x03\0\x13item_damage_per_use\0\0\0\x01\x08\0\x08\
                    particle\0\x07wax_off\x08\0\x05sound\0\x1aminecraft:item.axe.wax\
                    _off\x08\0\x0etransform_type\0\x0ccopper_chest\x01\0\x15update_f\
                    rom_neighbors\0\0\x0a\0\x14block_state_provider\x09\0\x05rules\x0a\0\
                    \0\0\x04\x0a\0\x07if_true\x08\0\x06blocks\0\x1bminecraft:waxed_coppe\
                    r_door\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0\x15minecraft:copper_door\x0a\0\x0apr\
                    operties\x08\0\x06facing\0\x05north\x08\0\x04half\0\x05lower\x08\0\
                    \x05hinge\0\x04left\x08\0\x04open\0\x05false\x08\0\x07powered\0\x05\
                    false\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0#minecraft:waxed_exposed_copper_door\x08\0\x04\
                    type\0\x19minecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1dminecraft:exposed_copper_door\x0a\0\x0aproperties\x08\0\x06f\
                    acing\0\x05north\x08\0\x04half\0\x05lower\x08\0\x05hinge\0\x04left\x08\
                    \0\x04open\0\x05false\x08\0\x07powered\0\x05false\0\0\x08\0\x04type\0\x19min\
                    ecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0%min\
                    ecraft:waxed_weathered_copper_door\x08\0\x04type\0\x19minecraft:mat\
                    ching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0\x1fminec\
                    raft:weathered_copper_door\x0a\0\x0aproperties\x08\0\x06facing\0\x05north\x08\0\x04hal\
                    f\0\x05lower\x08\0\x05hinge\0\x04left\x08\0\x04open\0\x05false\x08\0\x07\
                    powered\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_propert\
                    ies\0\0\x0a\0\x07if_true\x08\0\x06blocks\0$minecraft:waxed_oxidized_coppe\
                    r_door\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0\x1eminecraft:oxidized_copper_door\x0a\
                    \0\x0aproperties\x08\0\x06facing\0\x05north\x08\0\x04half\0\x05l\
                    ower\x08\0\x05hinge\0\x04left\x08\0\x04open\0\x05false\x08\0\x07\
                    powered\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_propert\
                    ies\0\0\x08\0\x04type\0\x14minecraft:rule_based\0\x01\0\x0econsume_on_u\
                    se\0\x03\0\x13item_damage_per_use\0\0\0\x01\x08\0\x08particle\0\x07\
                    wax_off\x08\0\x05sound\0\x1aminecraft:item.axe.wax_off\x01\0\x15upd\
                    ate_from_neighbors\0\0",
            },
            StaticRegistryEntry {
                name: "hoe",
                data: b"\
                    \x09\x0a\0\0\0\x02\x0a\0\x14block_state_provider\x09\0\x05rules\x0a\0\
                    \0\0\x02\x0a\0\x07if_true\x09\0\x0apredicates\x0a\0\0\0\x02\x08\0\
                    \x03tag\0\x1dminecraft:turns_into_farmland\x08\0\x04type\0\x1cminec\
                    raft:matching_block_tag\0\x09\0\x06offset\x03\0\0\0\x03\0\0\0\0\0\0\0\x01\0\0\0\0\x08\
                    \0\x03tag\0\x0dminecraft:air\x08\0\x04type\0\x1cminecraft:matchin\
                    g_block_tag\0\x08\0\x04type\0\x10minecraft:all_of\0\x0a\0\x04then\x08\
                    \0\x02id\0\x12minecraft:farmland\x0a\0\x0aproperties\x08\0\x08moisture\0\x01\
                    0\0\0\0\x0a\0\x07if_true\x09\0\x0apredicates\x0a\0\0\0\x02\x08\0\
                    \x06blocks\0\x15minecraft:coarse_dirt\x08\0\x04type\0\x19minecraf\
                    t:matching_blocks\0\x09\0\x06offset\x03\0\0\0\x03\0\0\0\0\0\0\0\x01\0\0\0\0\x08\
                    \0\x03tag\0\x0dminecraft:air\x08\0\x04type\0\x1cminecraft:matchin\
                    g_block_tag\0\x08\0\x04type\0\x10minecraft:all_of\0\x0a\0\x04then\x08\
                    \0\x02id\0\x0eminecraft:dirt\0\0\x08\0\x04type\0\x14minecraft:rule\
                    _based\0\x09\0\x10disallowed_faces\x08\0\0\0\x01\0\x04down\x03\0\x13\
                    item_damage_per_use\0\0\0\x01\x08\0\x05sound\0\x17minecraft:item\
                    .hoe.till\0\x0a\0\x14block_state_provider\x09\0\x05rules\x0a\0\0\
                    \0\x01\x0a\0\x07if_true\x08\0\x06blocks\0\x15minecraft:rooted_dirt\
                    \x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04then\x08\
                    \0\x02id\0\x0eminecraft:dirt\0\0\x08\0\x04type\0\x14minecraft:rule\
                    _based\0\x08\0\x0ddrop_strategy\0\x0cclicked_face\x03\0\x13item_d\
                    amage_per_use\0\0\0\x01\x08\0\x04loot\0\x1aminecraft:till/rooted_dirt\
                    \x08\0\x05sound\0\x17minecraft:item.hoe.till\0",
            },
            StaticRegistryEntry {
                name: "honeycomb",
                data: b"\
                    \x09\x0a\0\0\0\x03\x0a\0\x14block_state_provider\x09\0\x05rules\x0a\0\
                    \0\04\x0a\0\x07if_true\x08\0\x06blocks\0\x16minecraft:copper_block\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1cminecraft:waxed_copper_block\0\x08\0\x04type\0\x19minecraf\
                    t:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x18minec\
                    raft:exposed_copper\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0\x1eminecraft:waxed_exposed_coppe\
                    r\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\x1aminecraft:weathered_copper\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0 minecraft:waxed_weathered_copper\0\x08\0\x04type\0\x19minec\
                    raft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x19m\
                    inecraft:oxidized_copper\x08\0\x04type\0\x19minecraft:matching_b\
                    locks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0\x1fminecraft:waxe\
                    d_oxidized_copper\0\x08\0\x04type\0\x19minecraft:copy_properties\0\
                    \0\x0a\0\x07if_true\x08\0\x06blocks\0\x14minecraft:cut_copper\x08\
                    \0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1aminecraft:waxed_cut_copper\0\x08\0\x04type\0\x19minecraf\
                    t:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x1cminec\
                    raft:exposed_cut_copper\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0\"minecraft:waxed_exposed_cut_c\
                    opper\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\x1eminecraft:weathered_cut_copper\x08\0\x04\
                    type\0\x19minecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0$minecraft:waxed_weathered_cut_copper\0\x08\0\x04type\0\x19min\
                    ecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x1dminec\
                    raft:oxidized_cut_copper\x08\0\x04type\0\x19minecraft:matching_b\
                    locks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0#minecraft:waxe\
                    d_oxidized_cut_copper\0\x08\0\x04type\0\x19minecraft:copy_propert\
                    ies\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x19minecraft:cut_coppe\
                    r_slab\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0\x1fminecraft:waxed_cut_copper_sla\
                    b\x0a\0\x0aproperties\x08\0\x04type\0\x06bottom\x08\0\x0bwaterlogge\
                    d\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\
                    \0\x07if_true\x08\0\x06blocks\0!minecraft:exposed_cut_copper_sla\
                    b\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04then\x0a\
                    \0\x06source\x08\0\x02id\0'minecraft:waxed_exposed_cut_copper_sla\
                    b\x0a\0\x0aproperties\x08\0\x04type\0\x06bottom\x08\0\x0bwaterlogge\
                    d\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\
                    \0\x07if_true\x08\0\x06blocks\0#minecraft:weathered_cut_copper_sla\
                    b\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04then\x0a\
                    \0\x06source\x08\0\x02id\0)minecraft:waxed_weathered_cut_copper_sla\
                    b\x0a\0\x0aproperties\x08\0\x04type\0\x06bottom\x08\0\x0bwaterlogge\
                    d\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\
                    \0\x07if_true\x08\0\x06blocks\0\"minecraft:oxidized_cut_copper_sla\
                    b\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04then\x0a\
                    \0\x06source\x08\0\x02id\0(minecraft:waxed_oxidized_cut_copper_sla\
                    b\x0a\0\x0aproperties\x08\0\x04type\0\x06bottom\x08\0\x0bwaterlogge\
                    d\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\
                    \0\x07if_true\x08\0\x06blocks\0\x1bminecraft:cut_copper_stairs\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0!minecraft:waxed_cut_copper_stairs\x0a\0\x0aproperties\x08\0\x06f\
                    acing\0\x05north\x08\0\x04half\0\x06bottom\x08\0\x05shape\0\x08str\
                    aight\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19min\
                    ecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0#minec\
                    raft:exposed_cut_copper_stairs\x08\0\x04type\0\x19minecraft:matchin\
                    g_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0)minecraft:waxe\
                    d_exposed_cut_copper_stairs\x0a\0\x0aproperties\x08\0\x06facing\0\x05north\x08\0\x04hal\
                    f\0\x06bottom\x08\0\x05shape\0\x08straight\x08\0\x0bwaterlogged\0\x05\
                    false\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0%minecraft:weathered_cut_copper_stairs\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0+minecraft:waxed_weathered_cut_copper_stairs\x0a\0\x0apropert\
                    ies\x08\0\x06facing\0\x05north\x08\0\x04half\0\x06bottom\x08\0\x05shape\0\x08str\
                    aight\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19min\
                    ecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0$mi\
                    necraft:oxidized_cut_copper_stairs\x08\0\x04type\0\x19minecraft:mat\
                    ching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0*minec\
                    raft:waxed_oxidized_cut_copper_stairs\x0a\0\x0aproperties\x08\0\x06f\
                    acing\0\x05north\x08\0\x04half\0\x06bottom\x08\0\x05shape\0\x08str\
                    aight\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19min\
                    ecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x19m\
                    inecraft:chiseled_copper\x08\0\x04type\0\x19minecraft:matching_b\
                    locks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0\x1fminecraft:waxe\
                    d_chiseled_copper\0\x08\0\x04type\0\x19minecraft:copy_properties\0\
                    \0\x0a\0\x07if_true\x08\0\x06blocks\0!minecraft:exposed_chiseled_coppe\
                    r\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04then\x0a\
                    \0\x06source\x08\0\x02id\0'minecraft:waxed_exposed_chiseled_coppe\
                    r\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0#minecraft:weathered_chiseled_copper\x08\0\x04\
                    type\0\x19minecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0)minecraft:waxed_weathered_chiseled_copper\0\x08\0\x04type\0\x19min\
                    ecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\"mi\
                    necraft:oxidized_chiseled_copper\x08\0\x04type\0\x19minecraft:mat\
                    ching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0(minec\
                    raft:waxed_oxidized_chiseled_copper\0\x08\0\x04type\0\x19minecraf\
                    t:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x19minec\
                    raft:copper_trapdoor\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0\x1fminecraft:waxed_copper_trapdoor\x0a\
                    \0\x0aproperties\x08\0\x06facing\0\x05north\x08\0\x04half\0\x06bot\
                    tom\x08\0\x04open\0\x05false\x08\0\x07powered\0\x05false\x08\0\x0b\
                    waterlogged\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_prop\
                    erties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0!minecraft:exposed_coppe\
                    r_trapdoor\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0'minecraft:waxed_exposed_copper_tr\
                    apdoor\x0a\0\x0aproperties\x08\0\x06facing\0\x05north\x08\0\x04hal\
                    f\0\x06bottom\x08\0\x04open\0\x05false\x08\0\x07powered\0\x05fals\
                    e\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19minecraf\
                    t:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0#minecraf\
                    t:weathered_copper_trapdoor\x08\0\x04type\0\x19minecraft:matchin\
                    g_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0)minecraft:waxe\
                    d_weathered_copper_trapdoor\x0a\0\x0aproperties\x08\0\x06facing\0\x05north\x08\0\x04hal\
                    f\0\x06bottom\x08\0\x04open\0\x05false\x08\0\x07powered\0\x05fals\
                    e\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19minecraf\
                    t:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\"minecraf\
                    t:oxidized_copper_trapdoor\x08\0\x04type\0\x19minecraft:matching\
                    _blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0(minecraft:waxe\
                    d_oxidized_copper_trapdoor\x0a\0\x0aproperties\x08\0\x06facing\0\x05north\x08\0\x04hal\
                    f\0\x06bottom\x08\0\x04open\0\x05false\x08\0\x07powered\0\x05fals\
                    e\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19minecraf\
                    t:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x15minec\
                    raft:copper_bars\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0\x1bminecraft:waxed_copper_bars\
                    \x0a\0\x0aproperties\x08\0\x04east\0\x05false\x08\0\x05north\0\x05fa\
                    lse\x08\0\x05south\0\x05false\x08\0\x0bwaterlogged\0\x05false\x08\0\x04\
                    west\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\
                    \0\x0a\0\x07if_true\x08\0\x06blocks\0\x1dminecraft:exposed_coppe\
                    r_bars\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0#minecraft:waxed_exposed_copper_bars\
                    \x0a\0\x0aproperties\x08\0\x04east\0\x05false\x08\0\x05north\0\x05fa\
                    lse\x08\0\x05south\0\x05false\x08\0\x0bwaterlogged\0\x05false\x08\0\x04\
                    west\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\
                    \0\x0a\0\x07if_true\x08\0\x06blocks\0\x1fminecraft:weathered_coppe\
                    r_bars\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0%minecraft:waxed_weathered_coppe\
                    r_bars\x0a\0\x0aproperties\x08\0\x04east\0\x05false\x08\0\x05north\0\x05fa\
                    lse\x08\0\x05south\0\x05false\x08\0\x0bwaterlogged\0\x05false\x08\0\x04\
                    west\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\
                    \0\x0a\0\x07if_true\x08\0\x06blocks\0\x1eminecraft:oxidized_coppe\
                    r_bars\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0$minecraft:waxed_oxidized_coppe\
                    r_bars\x0a\0\x0aproperties\x08\0\x04east\0\x05false\x08\0\x05north\0\x05fa\
                    lse\x08\0\x05south\0\x05false\x08\0\x0bwaterlogged\0\x05false\x08\0\x04\
                    west\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\
                    \0\x0a\0\x07if_true\x08\0\x06blocks\0\x16minecraft:copper_grate\x08\0\x04\
                    type\0\x19minecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1cminecraft:waxed_copper_grate\x0a\0\x0aproperties\x08\0\x0bw\
                    aterlogged\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_prop\
                    erties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x1eminecraft:exposed_coppe\
                    r_grate\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0$minecraft:waxed_exposed_copper_grate\x0a\0\
                    \x0aproperties\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19min\
                    ecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0 minec\
                    raft:weathered_copper_grate\x08\0\x04type\0\x19minecraft:matchin\
                    g_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0&minecraft:waxe\
                    d_weathered_copper_grate\x0a\0\x0aproperties\x08\0\x0bwaterlogge\
                    d\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\
                    \0\x07if_true\x08\0\x06blocks\0\x1fminecraft:oxidized_copper_grate\x08\0\x04\
                    type\0\x19minecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0%minecraft:waxed_oxidized_copper_grate\x0a\0\x0aproperties\x08\
                    \0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_prop\
                    erties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x15minecraft:coppe\
                    r_bulb\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0\x1bminecraft:waxed_copper_bulb\x0a\0\
                    \x0aproperties\x08\0\x03lit\0\x05false\x08\0\x07powered\0\x05fals\
                    e\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\x1dminecraft:exposed_copper_bulb\x08\0\x04\
                    type\0\x19minecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0#minecraft:waxed_exposed_copper_bulb\x0a\0\x0aproperties\x08\
                    \0\x03lit\0\x05false\x08\0\x07powered\0\x05false\0\0\x08\0\x04type\0\x19min\
                    ecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x1fminec\
                    raft:weathered_copper_bulb\x08\0\x04type\0\x19minecraft:matching\
                    _blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0%minecraft:waxe\
                    d_weathered_copper_bulb\x0a\0\x0aproperties\x08\0\x03lit\0\x05fa\
                    lse\x08\0\x07powered\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_prop\
                    erties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x1eminecraft:oxidized_coppe\
                    r_bulb\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0$minecraft:waxed_oxidized_coppe\
                    r_bulb\x0a\0\x0aproperties\x08\0\x03lit\0\x05false\x08\0\x07powered\0\x05\
                    false\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\x1dminecraft:copper_golem_statue\x08\0\x04\
                    type\0\x19minecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0#minecraft:waxed_copper_golem_statue\x0a\0\x0aproperties\x08\
                    \0\x11copper_golem_pose\0\x08standing\x08\0\x06facing\0\x05north\x08\0\x0bw\
                    aterlogged\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_prop\
                    erties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0%minecraft:exposed_coppe\
                    r_golem_statue\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0+minecraft:waxed_exposed_copper_golem\
                    _statue\x0a\0\x0aproperties\x08\0\x11copper_golem_pose\0\x08stand\
                    ing\x08\0\x06facing\0\x05north\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\
                    \x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06\
                    blocks\0'minecraft:weathered_copper_golem_statue\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0-minecraft:waxed_weathered_copper_golem_statue\x0a\0\x0aprop\
                    erties\x08\0\x11copper_golem_pose\0\x08standing\x08\0\x06facing\0\x05north\x08\0\x0bw\
                    aterlogged\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_prop\
                    erties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0&minecraft:oxidized_coppe\
                    r_golem_statue\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0,minecraft:waxed_oxidized_coppe\
                    r_golem_statue\x0a\0\x0aproperties\x08\0\x11copper_golem_pose\0\x08sta\
                    nding\x08\0\x06facing\0\x05north\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\
                    \x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06\
                    blocks\0\x17minecraft:lightning_rod\x08\0\x04type\0\x19minecraft:mat\
                    ching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0\x1dminec\
                    raft:waxed_lightning_rod\x0a\0\x0aproperties\x08\0\x06facing\0\x02u\
                    p\x08\0\x07powered\0\x05false\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\
                    \x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06\
                    blocks\0\x1fminecraft:exposed_lightning_rod\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0%minecraft:waxed_exposed_lightning_rod\x0a\0\x0aproperties\x08\
                    \0\x06facing\0\x02up\x08\0\x07powered\0\x05false\x08\0\x0bwaterl\
                    ogged\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\
                    \0\x0a\0\x07if_true\x08\0\x06blocks\0!minecraft:weathered_lightn\
                    ing_rod\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0'minecraft:waxed_weathered_light\
                    ning_rod\x0a\0\x0aproperties\x08\0\x06facing\0\x02up\x08\0\x07powered\0\x05\
                    false\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19min\
                    ecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0 minec\
                    raft:oxidized_lightning_rod\x08\0\x04type\0\x19minecraft:matchin\
                    g_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0&minecraft:waxe\
                    d_oxidized_lightning_rod\x0a\0\x0aproperties\x08\0\x06facing\0\x02u\
                    p\x08\0\x07powered\0\x05false\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\
                    \x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06\
                    blocks\0\x18minecraft:copper_lantern\x08\0\x04type\0\x19minecraf\
                    t:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0\x1eminec\
                    raft:waxed_copper_lantern\x0a\0\x0aproperties\x08\0\x07hanging\0\x05fa\
                    lse\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19minec\
                    raft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0 minec\
                    raft:exposed_copper_lantern\x08\0\x04type\0\x19minecraft:matchin\
                    g_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0&minecraft:waxe\
                    d_exposed_copper_lantern\x0a\0\x0aproperties\x08\0\x07hanging\0\x05fa\
                    lse\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19minec\
                    raft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\"min\
                    ecraft:weathered_copper_lantern\x08\0\x04type\0\x19minecraft:mat\
                    ching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0(minec\
                    raft:waxed_weathered_copper_lantern\x0a\0\x0aproperties\x08\0\x07h\
                    anging\0\x05false\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19min\
                    ecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0!min\
                    ecraft:oxidized_copper_lantern\x08\0\x04type\0\x19minecraft:matchin\
                    g_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0'minecraft:waxe\
                    d_oxidized_copper_lantern\x0a\0\x0aproperties\x08\0\x07hanging\0\x05fa\
                    lse\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19minec\
                    raft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x16min\
                    ecraft:copper_chain\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0\x1cminecraft:waxed_copper_chai\
                    n\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\x08\0\x0bwaterlogged\0\x05\
                    false\0\0\x08\0\x04type\0\x19minecraft:copy_properties\0\0\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\x1eminecraft:exposed_copper_chain\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0$minecraft:waxed_exposed_copper_chain\x0a\0\x0aproperties\x08\
                    \0\x04axis\0\x01y\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19min\
                    ecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0 minec\
                    raft:weathered_copper_chain\x08\0\x04type\0\x19minecraft:matchin\
                    g_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0&minecraft:waxe\
                    d_weathered_copper_chain\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\
                    \x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19minecraf\
                    t:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x1fminec\
                    raft:oxidized_copper_chain\x08\0\x04type\0\x19minecraft:matching\
                    _blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0%minecraft:waxe\
                    d_oxidized_copper_chain\x0a\0\x0aproperties\x08\0\x04axis\0\x01y\
                    \x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19minecraf\
                    t:copy_properties\0\0\x08\0\x04type\0\x14minecraft:rule_based\0\x03\
                    \0\x13item_damage_per_use\0\0\0\x01\x08\0\x08particle\0\x06wax_o\
                    n\x08\0\x05sound\0\x1fminecraft:item.honeycomb.wax_on\0\x0a\0\x14blo\
                    ck_state_provider\x09\0\x05rules\x0a\0\0\0\x04\x0a\0\x07if_true\x08\0\x06\
                    blocks\0\x16minecraft:copper_chest\x08\0\x04type\0\x19minecraft:mat\
                    ching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0\x1cminec\
                    raft:waxed_copper_chest\x0a\0\x0aproperties\x08\0\x06facing\0\x05north\x08\0\x04type\0\x06si\
                    ngle\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19minec\
                    raft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x1eminec\
                    raft:exposed_copper_chest\x08\0\x04type\0\x19minecraft:matching_b\
                    locks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0$minecraft:waxe\
                    d_exposed_copper_chest\x0a\0\x0aproperties\x08\0\x06facing\0\x05north\x08\0\x04type\0\x06sin\
                    gle\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19minec\
                    raft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0 minec\
                    raft:weathered_copper_chest\x08\0\x04type\0\x19minecraft:matchin\
                    g_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0&minecraft:waxe\
                    d_weathered_copper_chest\x0a\0\x0aproperties\x08\0\x06facing\0\x05north\x08\0\x04type\0\x06s\
                    ingle\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19min\
                    ecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x1fminec\
                    raft:oxidized_copper_chest\x08\0\x04type\0\x19minecraft:matching\
                    _blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0%minecraft:waxe\
                    d_oxidized_copper_chest\x0a\0\x0aproperties\x08\0\x06facing\0\x05north\x08\0\x04type\0\x06si\
                    ngle\x08\0\x0bwaterlogged\0\x05false\0\0\x08\0\x04type\0\x19minec\
                    raft:copy_properties\0\0\x08\0\x04type\0\x14minecraft:rule_based\0\
                    \x03\0\x13item_damage_per_use\0\0\0\x01\x08\0\x08particle\0\x06wax\
                    _on\x08\0\x05sound\0\x1fminecraft:item.honeycomb.wax_on\x08\0\x0etran\
                    sform_type\0\x0ccopper_chest\x01\0\x15update_from_neighbors\0\0\x0a\
                    \0\x14block_state_provider\x09\0\x05rules\x0a\0\0\0\x04\x0a\0\x07if_t\
                    rue\x08\0\x06blocks\0\x15minecraft:copper_door\x08\0\x04type\0\x19min\
                    ecraft:matching_blocks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02\
                    id\0\x1bminecraft:waxed_copper_door\x0a\0\x0aproperties\x08\0\x06f\
                    acing\0\x05north\x08\0\x04half\0\x05lower\x08\0\x05hinge\0\x04left\x08\
                    \0\x04open\0\x05false\x08\0\x07powered\0\x05false\0\0\x08\0\x04type\0\x19min\
                    ecraft:copy_properties\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x1dminec\
                    raft:exposed_copper_door\x08\0\x04type\0\x19minecraft:matching_b\
                    locks\0\x0a\0\x04then\x0a\0\x06source\x08\0\x02id\0#minecraft:waxe\
                    d_exposed_copper_door\x0a\0\x0aproperties\x08\0\x06facing\0\x05north\x08\0\x04hal\
                    f\0\x05lower\x08\0\x05hinge\0\x04left\x08\0\x04open\0\x05false\x08\0\x07\
                    powered\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_propert\
                    ies\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x1fminecraft:weathered_\
                    copper_door\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0%minecraft:waxed_weathered_coppe\
                    r_door\x0a\0\x0aproperties\x08\0\x06facing\0\x05north\x08\0\x04hal\
                    f\0\x05lower\x08\0\x05hinge\0\x04left\x08\0\x04open\0\x05false\x08\0\x07\
                    powered\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_propert\
                    ies\0\0\x0a\0\x07if_true\x08\0\x06blocks\0\x1eminecraft:oxidized_coppe\
                    r_door\x08\0\x04type\0\x19minecraft:matching_blocks\0\x0a\0\x04t\
                    hen\x0a\0\x06source\x08\0\x02id\0$minecraft:waxed_oxidized_coppe\
                    r_door\x0a\0\x0aproperties\x08\0\x06facing\0\x05north\x08\0\x04hal\
                    f\0\x05lower\x08\0\x05hinge\0\x04left\x08\0\x04open\0\x05false\x08\0\x07\
                    powered\0\x05false\0\0\x08\0\x04type\0\x19minecraft:copy_propert\
                    ies\0\0\x08\0\x04type\0\x14minecraft:rule_based\0\x03\0\x13item_d\
                    amage_per_use\0\0\0\x01\x08\0\x08particle\0\x06wax_on\x08\0\x05sound\0\
                    \x1fminecraft:item.honeycomb.wax_on\x01\0\x15update_from_neighbo\
                    rs\0\0",
            },
            StaticRegistryEntry {
                name: "shovel",
                data: b"\
                    \x09\x0a\0\0\0\x01\x0a\0\x14block_state_provider\x09\0\x05rules\x0a\0\
                    \0\0\x01\x0a\0\x07if_true\x09\0\x0apredicates\x0a\0\0\0\x02\x08\0\
                    \x03tag\0\x1eminecraft:turns_into_dirt_path\x08\0\x04type\0\x1cminec\
                    raft:matching_block_tag\0\x09\0\x06offset\x03\0\0\0\x03\0\0\0\0\0\0\0\x01\0\0\0\0\x08\
                    \0\x03tag\0\x0dminecraft:air\x08\0\x04type\0\x1cminecraft:matchin\
                    g_block_tag\0\x08\0\x04type\0\x10minecraft:all_of\0\x0a\0\x04then\x08\
                    \0\x02id\0\x13minecraft:dirt_path\0\0\x08\0\x04type\0\x14minecraf\
                    t:rule_based\0\x09\0\x10disallowed_faces\x08\0\0\0\x01\0\x04down\x03\0\x13\
                    item_damage_per_use\0\0\0\x01\x08\0\x05sound\0\x1dminecraft:item\
                    .shovel.flatten\0",
            },
        ],
    },
    StaticRegistry {
        registry_id: "worldgen/block_state_provider",
        entries: &[
            StaticRegistryEntry {
                name: "cave_vines_body",
                data: b"\
                    \x0a\x09\0\x07entries\x0a\0\0\0\x02\x08\0\x04data\0\x1aminecraft:cave_\
                    vines_plant\x03\0\x06weight\0\0\0\x04\0\x0a\0\x04data\x08\0\x02id\0\x1ami\
                    necraft:cave_vines_plant\x0a\0\x0aproperties\x08\0\x07berries\0\x04true\
                    \0\0\x03\0\x06weight\0\0\0\x01\0\x08\0\x04type\0\x12minecraft:weig\
                    hted\0",
            },
            StaticRegistryEntry {
                name: "cave_vines_head",
                data: b"\
                    \x0a\x08\0\x08property\0\x03age\x0a\0\x06source\x09\0\x07entries\x0a\
                    \0\0\0\x02\x08\0\x04data\0\x14minecraft:cave_vines\x03\0\x06weig\
                    ht\0\0\0\x04\0\x0a\0\x04data\x08\0\x02id\0\x14minecraft:cave_vine\
                    s\x0a\0\x0aproperties\x08\0\x03age\0\x010\x08\0\x07berries\0\x04true\
                    \0\0\x03\0\x06weight\0\0\0\x01\0\x08\0\x04type\0\x12minecraft:weig\
                    hted\0\x08\0\x04type\0\x18minecraft:randomized_int\x0a\0\x06values\x03\0\x0dm\
                    ax_inclusive\0\0\0\x19\x03\0\x0dmin_inclusive\0\0\0\x17\x08\0\x04type\0\x11minec\
                    raft:uniform\0\0",
            },
            StaticRegistryEntry {
                name: "flower_flower_forest",
                data: b"\
                    \x0a\x0a\0\x05noise\x06\0\x0ebase_amplitude?\xee\x92\x8b\xb4\xe8\xd0~\x03\0\x0b\
                    base_octave\0\0\0\0\0\x06\0\x05scale?\x95UU`\xc9]E\x03\0\x04seed\0\0\
                    \x09)\x09\0\x06states\x08\0\0\0\x0b\0\x13minecraft:dandelion\0\x0fmi\
                    necraft:poppy\0\x10minecraft:allium\0\x15minecraft:azure_bluet\0\x13min\
                    ecraft:red_tulip\0\x16minecraft:orange_tulip\0\x15minecraft:white_\
                    tulip\0\x14minecraft:pink_tulip\0\x15minecraft:oxeye_daisy\0\x14minec\
                    raft:cornflower\0\x1cminecraft:lily_of_the_valley\x08\0\x04type\0\x0fmi\
                    necraft:noise\0",
            },
            StaticRegistryEntry {
                name: "flower_meadow",
                data: b"\
                    \x0a\x0a\0\x05noise\x06\0\x0ebase_amplitude?\xee\x92\x8b\xb4\xe8\xd0~\x03\0\x0b\
                    base_octave\xff\xff\xff\xfd\0\x06\0\x05scale?\xf0\0\0\0\0\0\0\x03\0\
                    \x04seed\0\0\x09)\x0a\0\x0aslow_noise\x06\0\x0ebase_amplitude?\xee\x92\x8b\xb4\xe8\xd0~\x03\0\
                    \x0bbase_octave\xff\xff\xff\xf6\0\x06\0\x0aslow_scale?\xf0\0\0\0\
                    \0\0\0\x09\0\x06states\x08\0\0\0\x08\0\x14minecraft:tall_grass\0\x10mi\
                    necraft:allium\0\x0fminecraft:poppy\0\x15minecraft:azure_bluet\0\x13min\
                    ecraft:dandelion\0\x14minecraft:cornflower\0\x15minecraft:oxeye_d\
                    aisy\0\x15minecraft:short_grass\x08\0\x04type\0\x14minecraft:dua\
                    l_noise\x09\0\x07variety\x03\0\0\0\x02\0\0\0\x01\0\0\0\x03\0",
            },
            StaticRegistryEntry {
                name: "flower_plain",
                data: b"\
                    \x0a\x08\0\x0ddefault_state\0\x13minecraft:dandelion\x06\0\x0bhigh_c\
                    hance?\xd5UU\\}\xdaK\x09\0\x0bhigh_states\x08\0\0\0\x04\0\x0fminec\
                    raft:poppy\0\x15minecraft:azure_bluet\0\x15minecraft:oxeye_daisy\0\
                    \x14minecraft:cornflower\x09\0\x0alow_states\x08\0\0\0\x04\0\x16min\
                    ecraft:orange_tulip\0\x13minecraft:red_tulip\0\x14minecraft:pink\
                    _tulip\0\x15minecraft:white_tulip\x0a\0\x05noise\x06\0\x0ebase_a\
                    mplitude?\xee\x92\x8b\xb4\xe8\xd0~\x03\0\x0bbase_octave\0\0\0\0\0\x06\0\x05scal\
                    e?tz\xe1G\xae\x14{\x03\0\x04seed\0\0\x09)\x06\0\x09threshold\xbf\xe9\x99\x99\x99\x99\x99\x9a\
                    \x08\0\x04type\0\x19minecraft:noise_threshold\0",
            },
            StaticRegistryEntry {
                name: "mangrove_propagule",
                data: b"\
                    \x0a\x08\0\x08property\0\x03age\x0a\0\x06source\x08\0\x02id\0\x1cminec\
                    raft:mangrove_propagule\x0a\0\x0aproperties\x08\0\x03age\0\x010\x08\
                    \0\x07hanging\0\x04true\x08\0\x05stage\0\x010\x08\0\x0bwaterlogge\
                    d\0\x05false\0\0\x08\0\x04type\0\x18minecraft:randomized_int\x0a\0\x06values\x03\0\x0dm\
                    ax_inclusive\0\0\0\x04\x03\0\x0dmin_inclusive\0\0\0\0\x08\0\x04type\0\x11minec\
                    raft:uniform\0\0",
            },
            StaticRegistryEntry {
                name: "podzol_beneath_tree",
                data: b"\
                    \x0a\x09\0\x05rules\x0a\0\0\0\x01\x0a\0\x07if_true\x08\0\x03tag\0\
                    )minecraft:beneath_tree_podzol_replaceable\x08\0\x04type\0\x1cminec\
                    raft:matching_block_tag\0\x0a\0\x04then\x08\0\x02id\0\x10minecraf\
                    t:podzol\x0a\0\x0aproperties\x08\0\x05snowy\0\x05false\0\0\0\x08\
                    \0\x04type\0\x14minecraft:rule_based\0",
            },
            StaticRegistryEntry {
                name: "soil_beneath_tree",
                data: b"\
                    \x0a\x09\0\x05rules\x0a\0\0\0\x01\x0a\0\x07if_true\x0a\0\x09predicate\x08\0\x03\
                    tag\0)minecraft:cannot_replace_below_tree_trunk\x08\0\x04type\0\x1cminec\
                    raft:matching_block_tag\0\x08\0\x04type\0\x0dminecraft:not\0\x0a\
                    \0\x04then\x08\0\x02id\0\x0eminecraft:dirt\0\0\x08\0\x04type\0\x14m\
                    inecraft:rule_based\0",
            },
        ],
    },
    StaticRegistry {
        registry_id: "block_sound_set",
        entries: &[
            StaticRegistryEntry {
                name: "amethyst_block",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0$minecraft:block.amethyst_block.break\x08\0\x0afall\
                    _sound\0#minecraft:block.amethyst_block.fall\x08\0\x09hit_sound\0\
                    \"minecraft:block.amethyst_block.hit\x08\0\x0bplace_sound\0$minec\
                    raft:block.amethyst_block.place\x08\0\x0astep_sound\0#minecraft:blo\
                    ck.amethyst_block.step\0",
            },
            StaticRegistryEntry {
                name: "amethyst_cluster",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0&minecraft:block.amethyst_cluster.brea\
                    k\x08\0\x0afall_sound\0%minecraft:block.amethyst_cluster.fall\x08\
                    \0\x09hit_sound\0$minecraft:block.amethyst_cluster.hit\x08\0\x0bp\
                    lace_sound\0&minecraft:block.amethyst_cluster.place\x08\0\x0astep\
                    _sound\0%minecraft:block.amethyst_cluster.step\0",
            },
            StaticRegistryEntry {
                name: "ancient_debris",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0$minecraft:block.ancient_debris.break\x08\0\x0afall\
                    _sound\0#minecraft:block.ancient_debris.fall\x08\0\x09hit_sound\0\
                    \"minecraft:block.ancient_debris.hit\x08\0\x0bplace_sound\0$minec\
                    raft:block.ancient_debris.place\x08\0\x0astep_sound\0#minecraft:blo\
                    ck.ancient_debris.step\0",
            },
            StaticRegistryEntry {
                name: "anvil",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1bminecraft:block.anvil.break\x08\0\x0afall\
                    _sound\0\x1aminecraft:block.anvil.fall\x08\0\x09hit_sound\0\x19min\
                    ecraft:block.anvil.hit\x08\0\x0bplace_sound\0\x1bminecraft:block.anvi\
                    l.place\x08\0\x0astep_sound\0\x1aminecraft:block.anvil.step\x06\0\x06v\
                    olume?\xd3333333\0",
            },
            StaticRegistryEntry {
                name: "azalea",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1cminecraft:block.azalea.break\x08\0\x0afall\
                    _sound\0\x1bminecraft:block.azalea.fall\x08\0\x09hit_sound\0\x1ami\
                    necraft:block.azalea.hit\x08\0\x0bplace_sound\0\x1cminecraft:blo\
                    ck.azalea.place\x08\0\x0astep_sound\0\x1bminecraft:block.azalea.\
                    step\0",
            },
            StaticRegistryEntry {
                name: "azalea_leaves",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0#minecraft:block.azalea_leaves.break\x08\0\x0afall\
                    _sound\0\"minecraft:block.azalea_leaves.fall\x08\0\x09hit_sound\0\
                    !minecraft:block.azalea_leaves.hit\x08\0\x0bplace_sound\0#minecraf\
                    t:block.azalea_leaves.place\x08\0\x0astep_sound\0\"minecraft:blo\
                    ck.azalea_leaves.step\0",
            },
            StaticRegistryEntry {
                name: "bamboo",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1cminecraft:block.bamboo.break\x08\0\x0afall\
                    _sound\0\x1bminecraft:block.bamboo.fall\x08\0\x09hit_sound\0\x1ami\
                    necraft:block.bamboo.hit\x08\0\x0bplace_sound\0\x1cminecraft:blo\
                    ck.bamboo.place\x08\0\x0astep_sound\0\x1bminecraft:block.bamboo.\
                    step\0",
            },
            StaticRegistryEntry {
                name: "bamboo_sapling",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0$minecraft:block.bamboo_sapling.break\x08\0\x0afall\
                    _sound\0\x1bminecraft:block.bamboo.fall\x08\0\x09hit_sound\0\"mi\
                    necraft:block.bamboo_sapling.hit\x08\0\x0bplace_sound\0$minecraf\
                    t:block.bamboo_sapling.place\x08\0\x0astep_sound\0\x1bminecraft:blo\
                    ck.bamboo.step\0",
            },
            StaticRegistryEntry {
                name: "bamboo_wood",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0!minecraft:block.bamboo_wood.break\x08\0\x0afall\
                    _sound\0 minecraft:block.bamboo_wood.fall\x08\0\x09hit_sound\0\x1fminec\
                    raft:block.bamboo_wood.hit\x08\0\x0bplace_sound\0!minecraft:block.bamboo_\
                    wood.place\x08\0\x0astep_sound\0 minecraft:block.bamboo_wood.step\
                    \0",
            },
            StaticRegistryEntry {
                name: "bamboo_wood_hanging_sign",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0.minecraft:block.bamboo_wood_hanging_s\
                    ign.break\x08\0\x0afall_sound\0-minecraft:block.bamboo_wood_hang\
                    ing_sign.fall\x08\0\x09hit_sound\0,minecraft:block.bamboo_wood_h\
                    anging_sign.hit\x08\0\x0bplace_sound\0.minecraft:block.bamboo_wood_h\
                    anging_sign.place\x08\0\x0astep_sound\0-minecraft:block.bamboo_w\
                    ood_hanging_sign.step\0",
            },
            StaticRegistryEntry {
                name: "basalt",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1cminecraft:block.basalt.break\x08\0\x0afall\
                    _sound\0\x1bminecraft:block.basalt.fall\x08\0\x09hit_sound\0\x1ami\
                    necraft:block.basalt.hit\x08\0\x0bplace_sound\0\x1cminecraft:blo\
                    ck.basalt.place\x08\0\x0astep_sound\0\x1bminecraft:block.basalt.\
                    step\0",
            },
            StaticRegistryEntry {
                name: "big_dripleaf",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\"minecraft:block.big_dripleaf.break\x08\0\x0afall\
                    _sound\0!minecraft:block.big_dripleaf.fall\x08\0\x09hit_sound\0 minec\
                    raft:block.big_dripleaf.hit\x08\0\x0bplace_sound\0\"minecraft:blo\
                    ck.big_dripleaf.place\x08\0\x0astep_sound\0!minecraft:block.big_\
                    dripleaf.step\0",
            },
            StaticRegistryEntry {
                name: "blue_ice",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1eminecraft:block.blue_ice.break\x08\0\x0afall\
                    _sound\0\x1dminecraft:block.blue_ice.fall\x08\0\x09hit_sound\0\x1cminec\
                    raft:block.blue_ice.hit\x08\0\x0bplace_sound\0\x1eminecraft:block.blue_i\
                    ce.place\x08\0\x0astep_sound\0\x1dminecraft:block.blue_ice.step\0",
            },
            StaticRegistryEntry {
                name: "bone_block",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0 minecraft:block.bone_block.break\x08\0\x0afall\
                    _sound\0\x1fminecraft:block.bone_block.fall\x08\0\x09hit_sound\0\
                    \x1eminecraft:block.bone_block.hit\x08\0\x0bplace_sound\0 minecraf\
                    t:block.bone_block.place\x08\0\x0astep_sound\0\x1fminecraft:block.bone_block.st\
                    ep\0",
            },
            StaticRegistryEntry {
                name: "brittle_ice",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0!minecraft:block.brittle_ice.break\x08\0\x0afall\
                    _sound\0 minecraft:block.brittle_ice.fall\x08\0\x09hit_sound\0\x1fminec\
                    raft:block.brittle_ice.hit\x08\0\x0bplace_sound\0!minecraft:block.brit\
                    tle_ice.place\x08\0\x0astep_sound\0 minecraft:block.brittle_ice.st\
                    ep\0",
            },
            StaticRegistryEntry {
                name: "cactus_flower",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0#minecraft:block.cactus_flower.break\x08\0\x0bp\
                    lace_sound\0#minecraft:block.cactus_flower.place\0",
            },
            StaticRegistryEntry {
                name: "calcite",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1dminecraft:block.calcite.break\x08\0\x0afall\
                    _sound\0\x1cminecraft:block.calcite.fall\x08\0\x09hit_sound\0\x1bminec\
                    raft:block.calcite.hit\x08\0\x0bplace_sound\0\x1dminecraft:block.calcite\
                    .place\x08\0\x0astep_sound\0\x1cminecraft:block.calcite.step\0",
            },
            StaticRegistryEntry {
                name: "candle",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1cminecraft:block.candle.break\x08\0\x0afall\
                    _sound\0\x1bminecraft:block.candle.fall\x08\0\x09hit_sound\0\x1ami\
                    necraft:block.candle.hit\x08\0\x0bplace_sound\0\x1cminecraft:blo\
                    ck.candle.place\x08\0\x0astep_sound\0\x1bminecraft:block.candle.\
                    step\0",
            },
            StaticRegistryEntry {
                name: "cave_vines",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0 minecraft:block.cave_vines.break\x08\0\x0afall\
                    _sound\0\x1fminecraft:block.cave_vines.fall\x08\0\x09hit_sound\0\
                    \x1eminecraft:block.cave_vines.hit\x08\0\x0bplace_sound\0 minecraf\
                    t:block.cave_vines.place\x08\0\x0astep_sound\0\x1fminecraft:block.cav\
                    e_vines.step\0",
            },
            StaticRegistryEntry {
                name: "chain",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1bminecraft:block.chain.break\x08\0\x0afall\
                    _sound\0\x1aminecraft:block.chain.fall\x08\0\x09hit_sound\0\x19min\
                    ecraft:block.chain.hit\x08\0\x0bplace_sound\0\x1bminecraft:block.chai\
                    n.place\x08\0\x0astep_sound\0\x1aminecraft:block.chain.step\0",
            },
            StaticRegistryEntry {
                name: "cherry_leaves",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0#minecraft:block.cherry_leaves.break\x08\0\x0afall\
                    _sound\0\"minecraft:block.cherry_leaves.fall\x08\0\x09hit_sound\0\
                    !minecraft:block.cherry_leaves.hit\x08\0\x0bplace_sound\0#minecraf\
                    t:block.cherry_leaves.place\x08\0\x0astep_sound\0\"minecraft:blo\
                    ck.cherry_leaves.step\0",
            },
            StaticRegistryEntry {
                name: "cherry_sapling",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0$minecraft:block.cherry_sapling.break\x08\0\x0afall\
                    _sound\0#minecraft:block.cherry_sapling.fall\x08\0\x09hit_sound\0\
                    \"minecraft:block.cherry_sapling.hit\x08\0\x0bplace_sound\0$minec\
                    raft:block.cherry_sapling.place\x08\0\x0astep_sound\0#minecraft:blo\
                    ck.cherry_sapling.step\0",
            },
            StaticRegistryEntry {
                name: "cherry_wood",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0!minecraft:block.cherry_wood.break\x08\0\x0afall\
                    _sound\0 minecraft:block.cherry_wood.fall\x08\0\x09hit_sound\0\x1fminec\
                    raft:block.cherry_wood.hit\x08\0\x0bplace_sound\0!minecraft:block.cherry_wood.place\
                    \x08\0\x0astep_sound\0 minecraft:block.cherry_wood.step\0",
            },
            StaticRegistryEntry {
                name: "cherry_wood_hanging_sign",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0.minecraft:block.cherry_wood_hanging_s\
                    ign.break\x08\0\x0afall_sound\0-minecraft:block.cherry_wood_hang\
                    ing_sign.fall\x08\0\x09hit_sound\0,minecraft:block.cherry_wood_h\
                    anging_sign.hit\x08\0\x0bplace_sound\0.minecraft:block.cherry_wood_h\
                    anging_sign.place\x08\0\x0astep_sound\0-minecraft:block.cherry_wood_h\
                    anging_sign.step\0",
            },
            StaticRegistryEntry {
                name: "chiseled_bookshelf",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0(minecraft:block.chiseled_bookshelf.b\
                    reak\x08\0\x0afall_sound\0'minecraft:block.chiseled_bookshelf.fa\
                    ll\x08\0\x09hit_sound\0&minecraft:block.chiseled_bookshelf.hit\x08\0\x0bp\
                    lace_sound\0(minecraft:block.chiseled_bookshelf.place\x08\0\x0astep\
                    _sound\0'minecraft:block.chiseled_bookshelf.step\0",
            },
            StaticRegistryEntry {
                name: "chiseled_soulshale",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0(minecraft:block.chiseled_soulshale.b\
                    reak\x08\0\x0afall_sound\0'minecraft:block.chiseled_soulshale.fall\
                    \x08\0\x09hit_sound\0&minecraft:block.chiseled_soulshale.hit\x08\0\x0bp\
                    lace_sound\0(minecraft:block.chiseled_soulshale.place\x08\0\x0astep\
                    _sound\0'minecraft:block.chiseled_soulshale.step\0",
            },
            StaticRegistryEntry {
                name: "cinnabar",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1eminecraft:block.cinnabar.break\x08\0\x0afall\
                    _sound\0\x1dminecraft:block.cinnabar.fall\x08\0\x09hit_sound\0\x1cminec\
                    raft:block.cinnabar.hit\x08\0\x0bplace_sound\0\x1eminecraft:block.cinnaba\
                    r.place\x08\0\x0astep_sound\0\x1dminecraft:block.cinnabar.step\0",
            },
            StaticRegistryEntry {
                name: "cobweb",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1cminecraft:block.cobweb.break\x08\0\x0afall\
                    _sound\0\x1bminecraft:block.cobweb.fall\x08\0\x09hit_sound\0\x1ami\
                    necraft:block.cobweb.hit\x08\0\x0bplace_sound\0\x1cminecraft:blo\
                    ck.cobweb.place\x08\0\x0astep_sound\0\x1bminecraft:block.cobweb.\
                    step\0",
            },
            StaticRegistryEntry {
                name: "copper",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1cminecraft:block.copper.break\x08\0\x0afall\
                    _sound\0\x1bminecraft:block.copper.fall\x08\0\x09hit_sound\0\x1ami\
                    necraft:block.copper.hit\x08\0\x0bplace_sound\0\x1cminecraft:blo\
                    ck.copper.place\x08\0\x0astep_sound\0\x1bminecraft:block.copper.step\
                    \0",
            },
            StaticRegistryEntry {
                name: "copper_bulb",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0!minecraft:block.copper_bulb.break\x08\0\x0afall\
                    _sound\0 minecraft:block.copper_bulb.fall\x08\0\x09hit_sound\0\x1fminec\
                    raft:block.copper_bulb.hit\x08\0\x0bplace_sound\0!minecraft:block.coppe\
                    r_bulb.place\x08\0\x0astep_sound\0 minecraft:block.copper_bulb.step\
                    \0",
            },
            StaticRegistryEntry {
                name: "copper_golem_statue",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0)minecraft:block.copper_golem_statue.b\
                    reak\x08\0\x0afall_sound\0(minecraft:block.copper_golem_statue.f\
                    all\x08\0\x09hit_sound\0'minecraft:block.copper_golem_statue.hit\
                    \x08\0\x0bplace_sound\0)minecraft:block.copper_golem_statue.place\
                    \x08\0\x0astep_sound\0(minecraft:block.copper_golem_statue.step\0",
            },
            StaticRegistryEntry {
                name: "copper_grate",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\"minecraft:block.copper_grate.break\x08\0\x0afall\
                    _sound\0!minecraft:block.copper_grate.fall\x08\0\x09hit_sound\0 minec\
                    raft:block.copper_grate.hit\x08\0\x0bplace_sound\0\"minecraft:blo\
                    ck.copper_grate.place\x08\0\x0astep_sound\0!minecraft:block.coppe\
                    r_grate.step\0",
            },
            StaticRegistryEntry {
                name: "coral_block",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0!minecraft:block.coral_block.break\x08\0\x0afall\
                    _sound\0 minecraft:block.coral_block.fall\x08\0\x09hit_sound\0\x1fminec\
                    raft:block.coral_block.hit\x08\0\x0bplace_sound\0!minecraft:block.cora\
                    l_block.place\x08\0\x0astep_sound\0 minecraft:block.coral_block.st\
                    ep\0",
            },
            StaticRegistryEntry {
                name: "creaking_heart",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0$minecraft:block.creaking_heart.break\x08\0\x0afall\
                    _sound\0#minecraft:block.creaking_heart.fall\x08\0\x09hit_sound\0\
                    \"minecraft:block.creaking_heart.hit\x08\0\x0bplace_sound\0$minec\
                    raft:block.creaking_heart.place\x08\0\x0astep_sound\0#minecraft:blo\
                    ck.creaking_heart.step\0",
            },
            StaticRegistryEntry {
                name: "crop",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1aminecraft:block.crop.break\x08\0\x0afall\
                    _sound\0\x1aminecraft:block.grass.fall\x08\0\x09hit_sound\0\x19min\
                    ecraft:block.grass.hit\x08\0\x0bplace_sound\0\x19minecraft:item.crop.plant\
                    \x08\0\x0astep_sound\0\x1aminecraft:block.grass.step\0",
            },
            StaticRegistryEntry {
                name: "decorated_pot",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0#minecraft:block.decorated_pot.break\x08\0\x0afall\
                    _sound\0\"minecraft:block.decorated_pot.fall\x08\0\x09hit_sound\0\
                    !minecraft:block.decorated_pot.hit\x08\0\x0bplace_sound\0#minecraf\
                    t:block.decorated_pot.place\x08\0\x0astep_sound\0\"minecraft:blo\
                    ck.decorated_pot.step\0",
            },
            StaticRegistryEntry {
                name: "decorated_pot_cracked",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0%minecraft:block.decorated_pot.shatte\
                    r\x08\0\x0afall_sound\0\"minecraft:block.decorated_pot.fall\x08\0\x09hi\
                    t_sound\0!minecraft:block.decorated_pot.hit\x08\0\x0bplace_sound\0\
                    #minecraft:block.decorated_pot.place\x08\0\x0astep_sound\0\"minec\
                    raft:block.decorated_pot.step\0",
            },
            StaticRegistryEntry {
                name: "deepslate",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1fminecraft:block.deepslate.break\x08\0\x0afall\
                    _sound\0\x1eminecraft:block.deepslate.fall\x08\0\x09hit_sound\0\x1dminec\
                    raft:block.deepslate.hit\x08\0\x0bplace_sound\0\x1fminecraft:blo\
                    ck.deepslate.place\x08\0\x0astep_sound\0\x1eminecraft:block.deepslat\
                    e.step\0",
            },
            StaticRegistryEntry {
                name: "deepslate_bricks",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0&minecraft:block.deepslate_bricks.brea\
                    k\x08\0\x0afall_sound\0%minecraft:block.deepslate_bricks.fall\x08\
                    \0\x09hit_sound\0$minecraft:block.deepslate_bricks.hit\x08\0\x0bp\
                    lace_sound\0&minecraft:block.deepslate_bricks.place\x08\0\x0astep\
                    _sound\0%minecraft:block.deepslate_bricks.step\0",
            },
            StaticRegistryEntry {
                name: "deepslate_tiles",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0%minecraft:block.deepslate_tiles.brea\
                    k\x08\0\x0afall_sound\0$minecraft:block.deepslate_tiles.fall\x08\
                    \0\x09hit_sound\0#minecraft:block.deepslate_tiles.hit\x08\0\x0bp\
                    lace_sound\0%minecraft:block.deepslate_tiles.place\x08\0\x0astep\
                    _sound\0$minecraft:block.deepslate_tiles.step\0",
            },
            StaticRegistryEntry {
                name: "dried_ghast",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0!minecraft:block.dried_ghast.break\x08\0\x0afall\
                    _sound\0 minecraft:block.dried_ghast.fall\x08\0\x0astep_sound\0 minec\
                    raft:block.dried_ghast.step\0",
            },
            StaticRegistryEntry {
                name: "dripstone_block",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0%minecraft:block.dripstone_block.brea\
                    k\x08\0\x0afall_sound\0$minecraft:block.dripstone_block.fall\x08\
                    \0\x09hit_sound\0#minecraft:block.dripstone_block.hit\x08\0\x0bp\
                    lace_sound\0%minecraft:block.dripstone_block.place\x08\0\x0astep\
                    _sound\0$minecraft:block.dripstone_block.step\0",
            },
            StaticRegistryEntry {
                name: "fire",
                data: b"\
                    \x0a\x0a\0\x0bbreak_sound\x08\0\x08sound_id\0\x1fminecraft:block.fi\
                    re.extinguish\0\x08\0\x0afall_sound\0\x19minecraft:block.wool.fa\
                    ll\x08\0\x09hit_sound\0\x18minecraft:block.wool.hit\x08\0\x0bplace\
                    _sound\0\x1aminecraft:block.wool.place\x08\0\x0astep_sound\0\x19min\
                    ecraft:block.wool.step\0",
            },
            StaticRegistryEntry {
                name: "flowering_azalea",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0&minecraft:block.flowering_azalea.brea\
                    k\x08\0\x0afall_sound\0%minecraft:block.flowering_azalea.fall\x08\
                    \0\x09hit_sound\0$minecraft:block.flowering_azalea.hit\x08\0\x0bp\
                    lace_sound\0&minecraft:block.flowering_azalea.place\x08\0\x0astep\
                    _sound\0%minecraft:block.flowering_azalea.step\0",
            },
            StaticRegistryEntry {
                name: "froglight",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1fminecraft:block.froglight.break\x08\0\x0afall\
                    _sound\0\x1eminecraft:block.froglight.fall\x08\0\x09hit_sound\0\x1dminec\
                    raft:block.froglight.hit\x08\0\x0bplace_sound\0\x1fminecraft:blo\
                    ck.froglight.place\x08\0\x0astep_sound\0\x1eminecraft:block.froglight\
                    .step\0",
            },
            StaticRegistryEntry {
                name: "frogspawn",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1fminecraft:block.frogspawn.break\x08\0\x0afall\
                    _sound\0\x1eminecraft:block.frogspawn.fall\x08\0\x09hit_sound\0\x1dminec\
                    raft:block.frogspawn.hit\x08\0\x0bplace_sound\0\x1fminecraft:blo\
                    ck.frogspawn.place\x08\0\x0astep_sound\0\x1eminecraft:block.frogspawn.st\
                    ep\0",
            },
            StaticRegistryEntry {
                name: "frosted_ice",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0!minecraft:block.frosted_ice.break\x08\0\x0afall\
                    _sound\0 minecraft:block.frosted_ice.fall\x08\0\x09hit_sound\0\x1fminec\
                    raft:block.frosted_ice.hit\x08\0\x0bplace_sound\0!minecraft:block.fr\
                    osted_ice.place\x08\0\x0astep_sound\0 minecraft:block.frosted_ic\
                    e.step\0",
            },
            StaticRegistryEntry {
                name: "fungus",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1cminecraft:block.fungus.break\x08\0\x0afall\
                    _sound\0\x1bminecraft:block.fungus.fall\x08\0\x09hit_sound\0\x1ami\
                    necraft:block.fungus.hit\x08\0\x0bplace_sound\0\x1cminecraft:blo\
                    ck.fungus.place\x08\0\x0astep_sound\0\x1bminecraft:block.fungus.step\
                    \0",
            },
            StaticRegistryEntry {
                name: "gilded_blackstone",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0'minecraft:block.gilded_blackstone.brea\
                    k\x08\0\x0afall_sound\0&minecraft:block.gilded_blackstone.fall\x08\
                    \0\x09hit_sound\0%minecraft:block.gilded_blackstone.hit\x08\0\x0bp\
                    lace_sound\0'minecraft:block.gilded_blackstone.place\x08\0\x0astep\
                    _sound\0&minecraft:block.gilded_blackstone.step\0",
            },
            StaticRegistryEntry {
                name: "glass",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1bminecraft:block.glass.break\x08\0\x0afall\
                    _sound\0\x1aminecraft:block.glass.fall\x08\0\x09hit_sound\0\x19min\
                    ecraft:block.glass.hit\x08\0\x0bplace_sound\0\x1bminecraft:block.gla\
                    ss.place\x08\0\x0astep_sound\0\x1aminecraft:block.glass.step\0",
            },
            StaticRegistryEntry {
                name: "glow_lichen",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1bminecraft:block.grass.break\x08\0\x0afall\
                    _sound\0\x1aminecraft:block.grass.fall\x08\0\x09hit_sound\0\x19min\
                    ecraft:block.grass.hit\x08\0\x0bplace_sound\0\x1bminecraft:block.gr\
                    ass.place\x08\0\x0astep_sound\0\x19minecraft:block.vine.step\0",
            },
            StaticRegistryEntry {
                name: "grass",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1bminecraft:block.grass.break\x08\0\x0afall\
                    _sound\0\x1aminecraft:block.grass.fall\x08\0\x09hit_sound\0\x19min\
                    ecraft:block.grass.hit\x08\0\x0bplace_sound\0\x1bminecraft:block.gr\
                    ass.place\x08\0\x0astep_sound\0\x1aminecraft:block.grass.step\0",
            },
            StaticRegistryEntry {
                name: "gravel",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1cminecraft:block.gravel.break\x08\0\x0afall\
                    _sound\0\x1bminecraft:block.gravel.fall\x08\0\x09hit_sound\0\x1ami\
                    necraft:block.gravel.hit\x08\0\x0bplace_sound\0\x1cminecraft:blo\
                    ck.gravel.place\x08\0\x0astep_sound\0\x1bminecraft:block.gravel.step\
                    \0",
            },
            StaticRegistryEntry {
                name: "hanging_roots",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0#minecraft:block.hanging_roots.break\x08\0\x0afall\
                    _sound\0\"minecraft:block.hanging_roots.fall\x08\0\x09hit_sound\0\
                    !minecraft:block.hanging_roots.hit\x08\0\x0bplace_sound\0#minecraf\
                    t:block.hanging_roots.place\x08\0\x0astep_sound\0\"minecraft:blo\
                    ck.hanging_roots.step\0",
            },
            StaticRegistryEntry {
                name: "hanging_sign",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\"minecraft:block.hanging_sign.break\x08\0\x0afall\
                    _sound\0!minecraft:block.hanging_sign.fall\x08\0\x09hit_sound\0 minec\
                    raft:block.hanging_sign.hit\x08\0\x0bplace_sound\0\"minecraft:blo\
                    ck.hanging_sign.place\x08\0\x0astep_sound\0!minecraft:block.hang\
                    ing_sign.step\0",
            },
            StaticRegistryEntry {
                name: "hard_crop",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1aminecraft:block.wood.break\x08\0\x0afall\
                    _sound\0\x19minecraft:block.wood.fall\x08\0\x09hit_sound\0\x18min\
                    ecraft:block.wood.hit\x08\0\x0bplace_sound\0\x19minecraft:item.crop.plant\
                    \x08\0\x0astep_sound\0\x19minecraft:block.wood.step\0",
            },
            StaticRegistryEntry {
                name: "heavy_core",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0 minecraft:block.heavy_core.break\x08\0\x0afall\
                    _sound\0\x1fminecraft:block.heavy_core.fall\x08\0\x09hit_sound\0\
                    \x1eminecraft:block.heavy_core.hit\x08\0\x0bplace_sound\0 minecraf\
                    t:block.heavy_core.place\x08\0\x0astep_sound\0\x1fminecraft:block.hea\
                    vy_core.step\0",
            },
            StaticRegistryEntry {
                name: "honey_block",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0!minecraft:block.honey_block.break\x08\0\x0afall\
                    _sound\0 minecraft:block.honey_block.fall\x08\0\x09hit_sound\0\x1fminec\
                    raft:block.honey_block.hit\x08\0\x0bplace_sound\0!minecraft:block.honey_block.place\
                    \x08\0\x0astep_sound\0 minecraft:block.honey_block.step\0",
            },
            StaticRegistryEntry {
                name: "ice",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x19minecraft:block.ice.break\x08\0\x0afall\
                    _sound\0\x18minecraft:block.ice.fall\x08\0\x09hit_sound\0\x17min\
                    ecraft:block.ice.hit\x08\0\x0bplace_sound\0\x19minecraft:block.ice.pl\
                    ace\x08\0\x0astep_sound\0\x18minecraft:block.ice.step\0",
            },
            StaticRegistryEntry {
                name: "ice_crystal",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0!minecraft:block.ice_crystal.break\x08\0\x0afall\
                    _sound\0 minecraft:block.ice_crystal.fall\x08\0\x09hit_sound\0\x1fminec\
                    raft:block.ice_crystal.hit\x08\0\x0bplace_sound\0!minecraft:block.ice_c\
                    rystal.place\x08\0\x0astep_sound\0 minecraft:block.ice_crystal.s\
                    tep\0",
            },
            StaticRegistryEntry {
                name: "icicle",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1cminecraft:block.icicle.break\x08\0\x0afall\
                    _sound\0\x1bminecraft:block.icicle.fall\x08\0\x09hit_sound\0\x1ami\
                    necraft:block.icicle.hit\x08\0\x0bplace_sound\0\x1cminecraft:blo\
                    ck.icicle.place\x08\0\x0astep_sound\0\x1bminecraft:block.icicle.\
                    step\0",
            },
            StaticRegistryEntry {
                name: "iron",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1aminecraft:block.iron.break\x08\0\x0afall\
                    _sound\0\x19minecraft:block.iron.fall\x08\0\x09hit_sound\0\x18min\
                    ecraft:block.iron.hit\x08\0\x0bplace_sound\0\x1aminecraft:block.iro\
                    n.place\x08\0\x0astep_sound\0\x19minecraft:block.iron.step\0",
            },
            StaticRegistryEntry {
                name: "ladder",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1cminecraft:block.ladder.break\x08\0\x0afall\
                    _sound\0\x1bminecraft:block.ladder.fall\x08\0\x09hit_sound\0\x1ami\
                    necraft:block.ladder.hit\x08\0\x0bplace_sound\0\x1cminecraft:blo\
                    ck.ladder.place\x08\0\x0astep_sound\0\x1bminecraft:block.ladder.step\
                    \0",
            },
            StaticRegistryEntry {
                name: "lantern",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1dminecraft:block.lantern.break\x08\0\x0afall\
                    _sound\0\x1cminecraft:block.lantern.fall\x08\0\x09hit_sound\0\x1bminec\
                    raft:block.lantern.hit\x08\0\x0bplace_sound\0\x1dminecraft:block.la\
                    ntern.place\x08\0\x0astep_sound\0\x1cminecraft:block.lantern.step\
                    \0",
            },
            StaticRegistryEntry {
                name: "large_amethyst_bud",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0(minecraft:block.large_amethyst_bud.brea\
                    k\x08\0\x0afall_sound\0%minecraft:block.amethyst_cluster.fall\x08\
                    \0\x09hit_sound\0$minecraft:block.amethyst_cluster.hit\x08\0\x0bp\
                    lace_sound\0(minecraft:block.large_amethyst_bud.place\x08\0\x0astep\
                    _sound\0%minecraft:block.amethyst_cluster.step\0",
            },
            StaticRegistryEntry {
                name: "leaf_litter",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0!minecraft:block.leaf_litter.break\x08\0\x0afall\
                    _sound\0 minecraft:block.leaf_litter.fall\x08\0\x09hit_sound\0\x1fminec\
                    raft:block.leaf_litter.hit\x08\0\x0bplace_sound\0!minecraft:block.le\
                    af_litter.place\x08\0\x0astep_sound\0 minecraft:block.leaf_litter.step\
                    \0",
            },
            StaticRegistryEntry {
                name: "lily_pad",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\"minecraft:block.big_dripleaf.break\x08\0\x0afall\
                    _sound\0!minecraft:block.big_dripleaf.fall\x08\0\x09hit_sound\0 minec\
                    raft:block.big_dripleaf.hit\x08\0\x0bplace_sound\0\x1eminecraft:blo\
                    ck.lily_pad.place\x08\0\x0astep_sound\0!minecraft:block.big_driple\
                    af.step\0",
            },
            StaticRegistryEntry {
                name: "lodestone",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1fminecraft:block.lodestone.break\x08\0\x0afall\
                    _sound\0\x1eminecraft:block.lodestone.fall\x08\0\x09hit_sound\0\x1dminec\
                    raft:block.lodestone.hit\x08\0\x0bplace_sound\0\x1fminecraft:blo\
                    ck.lodestone.place\x08\0\x0astep_sound\0\x1eminecraft:block.lode\
                    stone.step\0",
            },
            StaticRegistryEntry {
                name: "mangrove_roots",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0$minecraft:block.mangrove_roots.break\x08\0\x0afall\
                    _sound\0#minecraft:block.mangrove_roots.fall\x08\0\x09hit_sound\0\
                    \"minecraft:block.mangrove_roots.hit\x08\0\x0bplace_sound\0$minec\
                    raft:block.mangrove_roots.place\x08\0\x0astep_sound\0#minecraft:blo\
                    ck.mangrove_roots.step\0",
            },
            StaticRegistryEntry {
                name: "medium_amethyst_bud",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0)minecraft:block.medium_amethyst_bud.brea\
                    k\x08\0\x0afall_sound\0%minecraft:block.amethyst_cluster.fall\x08\
                    \0\x09hit_sound\0$minecraft:block.amethyst_cluster.hit\x08\0\x0bp\
                    lace_sound\0)minecraft:block.medium_amethyst_bud.place\x08\0\x0a\
                    step_sound\0%minecraft:block.amethyst_cluster.step\0",
            },
            StaticRegistryEntry {
                name: "metal",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1bminecraft:block.metal.break\x08\0\x0afall\
                    _sound\0\x1aminecraft:block.metal.fall\x08\0\x09hit_sound\0\x19min\
                    ecraft:block.metal.hit\x06\0\x05pitch?\xf8\0\0\0\0\0\0\x08\0\x0b\
                    place_sound\0\x1bminecraft:block.metal.place\x08\0\x0astep_sound\0\
                    \x1aminecraft:block.metal.step\0",
            },
            StaticRegistryEntry {
                name: "moss",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1aminecraft:block.moss.break\x08\0\x0afall\
                    _sound\0\x19minecraft:block.moss.fall\x08\0\x09hit_sound\0\x18min\
                    ecraft:block.moss.hit\x08\0\x0bplace_sound\0\x1aminecraft:block.moss.place\
                    \x08\0\x0astep_sound\0\x19minecraft:block.moss.step\0",
            },
            StaticRegistryEntry {
                name: "moss_carpet",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0!minecraft:block.moss_carpet.break\x08\0\x0afall\
                    _sound\0 minecraft:block.moss_carpet.fall\x08\0\x09hit_sound\0\x1fminec\
                    raft:block.moss_carpet.hit\x08\0\x0bplace_sound\0!minecraft:block.moss_ca\
                    rpet.place\x08\0\x0astep_sound\0 minecraft:block.moss_carpet.step\
                    \0",
            },
            StaticRegistryEntry {
                name: "mud",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x19minecraft:block.mud.break\x08\0\x0afall\
                    _sound\0\x18minecraft:block.mud.fall\x08\0\x09hit_sound\0\x17min\
                    ecraft:block.mud.hit\x08\0\x0bplace_sound\0\x19minecraft:block.mu\
                    d.place\x08\0\x0astep_sound\0\x18minecraft:block.mud.step\0",
            },
            StaticRegistryEntry {
                name: "mud_bricks",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0 minecraft:block.mud_bricks.break\x08\0\x0afall\
                    _sound\0\x1fminecraft:block.mud_bricks.fall\x08\0\x09hit_sound\0\
                    \x1eminecraft:block.mud_bricks.hit\x08\0\x0bplace_sound\0 minecraf\
                    t:block.mud_bricks.place\x08\0\x0astep_sound\0\x1fminecraft:block.mu\
                    d_bricks.step\0",
            },
            StaticRegistryEntry {
                name: "muddy_mangrove_roots",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0*minecraft:block.muddy_mangrove_roots.brea\
                    k\x08\0\x0afall_sound\0)minecraft:block.muddy_mangrove_roots.fall\
                    \x08\0\x09hit_sound\0(minecraft:block.muddy_mangrove_roots.hit\x08\0\x0bp\
                    lace_sound\0*minecraft:block.muddy_mangrove_roots.place\x08\0\x0a\
                    step_sound\0)minecraft:block.muddy_mangrove_roots.step\0",
            },
            StaticRegistryEntry {
                name: "nether_bricks",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0#minecraft:block.nether_bricks.break\x08\0\x0afall\
                    _sound\0\"minecraft:block.nether_bricks.fall\x08\0\x09hit_sound\0\
                    !minecraft:block.nether_bricks.hit\x08\0\x0bplace_sound\0#minecraf\
                    t:block.nether_bricks.place\x08\0\x0astep_sound\0\"minecraft:blo\
                    ck.nether_bricks.step\0",
            },
            StaticRegistryEntry {
                name: "nether_gold_ore",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0%minecraft:block.nether_gold_ore.brea\
                    k\x08\0\x0afall_sound\0$minecraft:block.nether_gold_ore.fall\x08\
                    \0\x09hit_sound\0#minecraft:block.nether_gold_ore.hit\x08\0\x0bp\
                    lace_sound\0%minecraft:block.nether_gold_ore.place\x08\0\x0astep\
                    _sound\0$minecraft:block.nether_gold_ore.step\0",
            },
            StaticRegistryEntry {
                name: "nether_ore",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0 minecraft:block.nether_ore.break\x08\0\x0afall\
                    _sound\0\x1fminecraft:block.nether_ore.fall\x08\0\x09hit_sound\0\
                    \x1eminecraft:block.nether_ore.hit\x08\0\x0bplace_sound\0 minecraf\
                    t:block.nether_ore.place\x08\0\x0astep_sound\0\x1fminecraft:block.nether_ore.\
                    step\0",
            },
            StaticRegistryEntry {
                name: "nether_sprouts",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0$minecraft:block.nether_sprouts.break\x08\0\x0afall\
                    _sound\0#minecraft:block.nether_sprouts.fall\x08\0\x09hit_sound\0\
                    \"minecraft:block.nether_sprouts.hit\x08\0\x0bplace_sound\0$minec\
                    raft:block.nether_sprouts.place\x08\0\x0astep_sound\0#minecraft:blo\
                    ck.nether_sprouts.step\0",
            },
            StaticRegistryEntry {
                name: "nether_wart",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0!minecraft:block.nether_wart.break\x08\0\x0afall\
                    _sound\0\x1aminecraft:block.stone.fall\x08\0\x09hit_sound\0\x19min\
                    ecraft:block.stone.hit\x08\0\x0bplace_sound\0 minecraft:item.nether_wart\
                    .plant\x08\0\x0astep_sound\0\x1aminecraft:block.stone.step\0",
            },
            StaticRegistryEntry {
                name: "nether_wood",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0!minecraft:block.nether_wood.break\x08\0\x0afall\
                    _sound\0 minecraft:block.nether_wood.fall\x08\0\x09hit_sound\0\x1fminec\
                    raft:block.nether_wood.hit\x08\0\x0bplace_sound\0!minecraft:block.nether_wood.place\
                    \x08\0\x0astep_sound\0 minecraft:block.nether_wood.step\0",
            },
            StaticRegistryEntry {
                name: "nether_wood_hanging_sign",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0.minecraft:block.nether_wood_hanging_s\
                    ign.break\x08\0\x0afall_sound\0-minecraft:block.nether_wood_hang\
                    ing_sign.fall\x08\0\x09hit_sound\0,minecraft:block.nether_wood_h\
                    anging_sign.hit\x08\0\x0bplace_sound\0.minecraft:block.nether_wood_h\
                    anging_sign.place\x08\0\x0astep_sound\0-minecraft:block.nether_wood_h\
                    anging_sign.step\0",
            },
            StaticRegistryEntry {
                name: "netherite_block",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0%minecraft:block.netherite_block.brea\
                    k\x08\0\x0afall_sound\0$minecraft:block.netherite_block.fall\x08\
                    \0\x09hit_sound\0#minecraft:block.netherite_block.hit\x08\0\x0bp\
                    lace_sound\0%minecraft:block.netherite_block.place\x08\0\x0astep\
                    _sound\0$minecraft:block.netherite_block.step\0",
            },
            StaticRegistryEntry {
                name: "netherrack",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0 minecraft:block.netherrack.break\x08\0\x0afall\
                    _sound\0\x1fminecraft:block.netherrack.fall\x08\0\x09hit_sound\0\
                    \x1eminecraft:block.netherrack.hit\x08\0\x0bplace_sound\0 minecraf\
                    t:block.netherrack.place\x08\0\x0astep_sound\0\x1fminecraft:block.netherrack.st\
                    ep\0",
            },
            StaticRegistryEntry {
                name: "nylium",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1cminecraft:block.nylium.break\x08\0\x0afall\
                    _sound\0\x1bminecraft:block.nylium.fall\x08\0\x09hit_sound\0\x1ami\
                    necraft:block.nylium.hit\x08\0\x0bplace_sound\0\x1cminecraft:blo\
                    ck.nylium.place\x08\0\x0astep_sound\0\x1bminecraft:block.nylium.st\
                    ep\0",
            },
            StaticRegistryEntry {
                name: "packed_ice",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0 minecraft:block.packed_ice.break\x08\0\x0afall\
                    _sound\0\x1fminecraft:block.packed_ice.fall\x08\0\x09hit_sound\0\
                    \x1eminecraft:block.packed_ice.hit\x08\0\x0bplace_sound\0 minecraf\
                    t:block.packed_ice.place\x08\0\x0astep_sound\0\x1fminecraft:block.packe\
                    d_ice.step\0",
            },
            StaticRegistryEntry {
                name: "packed_mud",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0 minecraft:block.packed_mud.break\x08\0\x0afall\
                    _sound\0\x1fminecraft:block.packed_mud.fall\x08\0\x09hit_sound\0\
                    \x1eminecraft:block.packed_mud.hit\x08\0\x0bplace_sound\0 minecraf\
                    t:block.packed_mud.place\x08\0\x0astep_sound\0\x1fminecraft:block.packe\
                    d_mud.step\0",
            },
            StaticRegistryEntry {
                name: "pink_petals",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0!minecraft:block.pink_petals.break\x08\0\x0afall\
                    _sound\0 minecraft:block.pink_petals.fall\x08\0\x09hit_sound\0\x1fminec\
                    raft:block.pink_petals.hit\x08\0\x0bplace_sound\0!minecraft:block.pink\
                    _petals.place\x08\0\x0astep_sound\0 minecraft:block.pink_petals.step\
                    \0",
            },
            StaticRegistryEntry {
                name: "pointed_dripstone",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0'minecraft:block.pointed_dripstone.brea\
                    k\x08\0\x0afall_sound\0&minecraft:block.pointed_dripstone.fall\x08\
                    \0\x09hit_sound\0%minecraft:block.pointed_dripstone.hit\x08\0\x0bp\
                    lace_sound\0'minecraft:block.pointed_dripstone.place\x08\0\x0astep\
                    _sound\0&minecraft:block.pointed_dripstone.step\0",
            },
            StaticRegistryEntry {
                name: "polished_deepslate",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0(minecraft:block.polished_deepslate.brea\
                    k\x08\0\x0afall_sound\0'minecraft:block.polished_deepslate.fall\x08\
                    \0\x09hit_sound\0&minecraft:block.polished_deepslate.hit\x08\0\x0bp\
                    lace_sound\0(minecraft:block.polished_deepslate.place\x08\0\x0astep\
                    _sound\0'minecraft:block.polished_deepslate.step\0",
            },
            StaticRegistryEntry {
                name: "polished_tuff",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0#minecraft:block.polished_tuff.break\x08\0\x0afall\
                    _sound\0\"minecraft:block.polished_tuff.fall\x08\0\x09hit_sound\0\
                    !minecraft:block.polished_tuff.hit\x08\0\x0bplace_sound\0#minecraf\
                    t:block.polished_tuff.place\x08\0\x0astep_sound\0\"minecraft:blo\
                    ck.polished_tuff.step\0",
            },
            StaticRegistryEntry {
                name: "poplar_leaves",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0#minecraft:block.poplar_leaves.break\x08\0\x0afall\
                    _sound\0\"minecraft:block.poplar_leaves.fall\x08\0\x09hit_sound\0\
                    !minecraft:block.poplar_leaves.hit\x08\0\x0bplace_sound\0#minecraf\
                    t:block.poplar_leaves.place\x08\0\x0astep_sound\0\"minecraft:blo\
                    ck.poplar_leaves.step\0",
            },
            StaticRegistryEntry {
                name: "potent_sulfur",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0#minecraft:block.potent_sulfur.break\x08\0\x0afall\
                    _sound\0\"minecraft:block.potent_sulfur.fall\x08\0\x09hit_sound\0\
                    !minecraft:block.potent_sulfur.hit\x08\0\x0bplace_sound\0#minecraf\
                    t:block.potent_sulfur.place\x08\0\x0astep_sound\0\"minecraft:blo\
                    ck.potent_sulfur.step\0",
            },
            StaticRegistryEntry {
                name: "powder_snow",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0!minecraft:block.powder_snow.break\x08\0\x0afall\
                    _sound\0 minecraft:block.powder_snow.fall\x08\0\x09hit_sound\0\x1fminec\
                    raft:block.powder_snow.hit\x08\0\x0bplace_sound\0!minecraft:block.powder\
                    _snow.place\x08\0\x0astep_sound\0 minecraft:block.powder_snow.step\
                    \0",
            },
            StaticRegistryEntry {
                name: "red_shrub",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1fminecraft:block.red_shrub.break\x08\0\x0bp\
                    lace_sound\0\x1fminecraft:block.red_shrub.place\0",
            },
            StaticRegistryEntry {
                name: "resin",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1bminecraft:block.resin.break\x08\0\x0afall\
                    _sound\0\x1aminecraft:block.resin.fall\x08\0\x0bplace_sound\0\x1bminec\
                    raft:block.resin.place\x08\0\x0astep_sound\0\x1aminecraft:block.re\
                    sin.step\0",
            },
            StaticRegistryEntry {
                name: "resin_bricks",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\"minecraft:block.resin_bricks.break\x08\0\x0afall\
                    _sound\0!minecraft:block.resin_bricks.fall\x08\0\x09hit_sound\0 minec\
                    raft:block.resin_bricks.hit\x08\0\x0bplace_sound\0\"minecraft:blo\
                    ck.resin_bricks.place\x08\0\x0astep_sound\0!minecraft:block.resin_\
                    bricks.step\0",
            },
            StaticRegistryEntry {
                name: "rooted_dirt",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0!minecraft:block.rooted_dirt.break\x08\0\x0afall\
                    _sound\0 minecraft:block.rooted_dirt.fall\x08\0\x09hit_sound\0\x1fminec\
                    raft:block.rooted_dirt.hit\x08\0\x0bplace_sound\0!minecraft:block.rooted_dirt\
                    .place\x08\0\x0astep_sound\0 minecraft:block.rooted_dirt.step\0",
            },
            StaticRegistryEntry {
                name: "roots",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1bminecraft:block.roots.break\x08\0\x0afall\
                    _sound\0\x1aminecraft:block.roots.fall\x08\0\x09hit_sound\0\x19min\
                    ecraft:block.roots.hit\x08\0\x0bplace_sound\0\x1bminecraft:block.roots.place\
                    \x08\0\x0astep_sound\0\x1aminecraft:block.roots.step\0",
            },
            StaticRegistryEntry {
                name: "sand",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1aminecraft:block.sand.break\x08\0\x0afall\
                    _sound\0\x19minecraft:block.sand.fall\x08\0\x09hit_sound\0\x18min\
                    ecraft:block.sand.hit\x08\0\x0bplace_sound\0\x1aminecraft:block.sa\
                    nd.place\x08\0\x0astep_sound\0\x19minecraft:block.sand.step\0",
            },
            StaticRegistryEntry {
                name: "scaffolding",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0!minecraft:block.scaffolding.break\x08\0\x0afall\
                    _sound\0 minecraft:block.scaffolding.fall\x08\0\x09hit_sound\0\x1fminec\
                    raft:block.scaffolding.hit\x08\0\x0bplace_sound\0!minecraft:block.sc\
                    affolding.place\x08\0\x0astep_sound\0 minecraft:block.scaffoldin\
                    g.step\0",
            },
            StaticRegistryEntry {
                name: "sculk",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1bminecraft:block.sculk.break\x08\0\x0afall\
                    _sound\0\x1aminecraft:block.sculk.fall\x08\0\x09hit_sound\0\x19min\
                    ecraft:block.sculk.hit\x08\0\x0bplace_sound\0\x1bminecraft:block.sc\
                    ulk.place\x08\0\x0astep_sound\0\x1aminecraft:block.sculk.step\0",
            },
            StaticRegistryEntry {
                name: "sculk_catalyst",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0$minecraft:block.sculk_catalyst.break\x08\0\x0afall\
                    _sound\0#minecraft:block.sculk_catalyst.fall\x08\0\x09hit_sound\0\
                    \"minecraft:block.sculk_catalyst.hit\x08\0\x0bplace_sound\0$minec\
                    raft:block.sculk_catalyst.place\x08\0\x0astep_sound\0#minecraft:blo\
                    ck.sculk_catalyst.step\0",
            },
            StaticRegistryEntry {
                name: "sculk_sensor",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\"minecraft:block.sculk_sensor.break\x08\0\x0afall\
                    _sound\0!minecraft:block.sculk_sensor.fall\x08\0\x09hit_sound\0 minec\
                    raft:block.sculk_sensor.hit\x08\0\x0bplace_sound\0\"minecraft:blo\
                    ck.sculk_sensor.place\x08\0\x0astep_sound\0!minecraft:block.scul\
                    k_sensor.step\0",
            },
            StaticRegistryEntry {
                name: "sculk_shrieker",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0$minecraft:block.sculk_shrieker.break\x08\0\x0afall\
                    _sound\0#minecraft:block.sculk_shrieker.fall\x08\0\x09hit_sound\0\
                    \"minecraft:block.sculk_shrieker.hit\x08\0\x0bplace_sound\0$minec\
                    raft:block.sculk_shrieker.place\x08\0\x0astep_sound\0#minecraft:blo\
                    ck.sculk_shrieker.step\0",
            },
            StaticRegistryEntry {
                name: "sculk_vein",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0 minecraft:block.sculk_vein.break\x08\0\x0afall\
                    _sound\0\x1fminecraft:block.sculk_vein.fall\x08\0\x09hit_sound\0\
                    \x1eminecraft:block.sculk_vein.hit\x08\0\x0bplace_sound\0 minecraf\
                    t:block.sculk_vein.place\x08\0\x0astep_sound\0\x1fminecraft:block.sc\
                    ulk_vein.step\0",
            },
            StaticRegistryEntry {
                name: "shelf",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1bminecraft:block.shelf.break\x08\0\x0afall\
                    _sound\0\x1aminecraft:block.shelf.fall\x08\0\x09hit_sound\0\x19min\
                    ecraft:block.shelf.hit\x08\0\x0bplace_sound\0\x1bminecraft:block.sh\
                    elf.place\x08\0\x0astep_sound\0\x1aminecraft:block.shelf.step\0",
            },
            StaticRegistryEntry {
                name: "shelf_mushroom",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0$minecraft:block.shelf_mushroom.break\x08\0\x0afall\
                    _sound\0#minecraft:block.shelf_mushroom.fall\x08\0\x0bplace_sound\0\
                    $minecraft:block.shelf_mushroom.place\x08\0\x0astep_sound\0#minec\
                    raft:block.shelf_mushroom.step\0",
            },
            StaticRegistryEntry {
                name: "shroomlight",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0!minecraft:block.shroomlight.break\x08\0\x0afall\
                    _sound\0 minecraft:block.shroomlight.fall\x08\0\x09hit_sound\0\x1fminec\
                    raft:block.shroomlight.hit\x08\0\x0bplace_sound\0!minecraft:block.sh\
                    roomlight.place\x08\0\x0astep_sound\0 minecraft:block.shroomlight\
                    .step\0",
            },
            StaticRegistryEntry {
                name: "slime_block",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0!minecraft:block.slime_block.break\x08\0\x0afall\
                    _sound\0 minecraft:block.slime_block.fall\x08\0\x09hit_sound\0\x1fminec\
                    raft:block.slime_block.hit\x08\0\x0bplace_sound\0!minecraft:block.sl\
                    ime_block.place\x08\0\x0astep_sound\0 minecraft:block.slime_block.st\
                    ep\0",
            },
            StaticRegistryEntry {
                name: "small_amethyst_bud",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0(minecraft:block.small_amethyst_bud.brea\
                    k\x08\0\x0afall_sound\0%minecraft:block.amethyst_cluster.fall\x08\
                    \0\x09hit_sound\0$minecraft:block.amethyst_cluster.hit\x08\0\x0bp\
                    lace_sound\0(minecraft:block.small_amethyst_bud.place\x08\0\x0astep\
                    _sound\0%minecraft:block.amethyst_cluster.step\0",
            },
            StaticRegistryEntry {
                name: "small_dripleaf",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0$minecraft:block.small_dripleaf.break\x08\0\x0afall\
                    _sound\0#minecraft:block.small_dripleaf.fall\x08\0\x09hit_sound\0\
                    \"minecraft:block.small_dripleaf.hit\x08\0\x0bplace_sound\0$minec\
                    raft:block.small_dripleaf.place\x08\0\x0astep_sound\0#minecraft:blo\
                    ck.small_dripleaf.step\0",
            },
            StaticRegistryEntry {
                name: "snow",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1aminecraft:block.snow.break\x08\0\x0afall\
                    _sound\0\x19minecraft:block.snow.fall\x08\0\x09hit_sound\0\x18min\
                    ecraft:block.snow.hit\x08\0\x0bplace_sound\0\x1aminecraft:block.sn\
                    ow.place\x08\0\x0astep_sound\0\x19minecraft:block.snow.step\0",
            },
            StaticRegistryEntry {
                name: "soul_sand",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1fminecraft:block.soul_sand.break\x08\0\x0afall\
                    _sound\0\x1eminecraft:block.soul_sand.fall\x08\0\x09hit_sound\0\x1dminec\
                    raft:block.soul_sand.hit\x08\0\x0bplace_sound\0\x1fminecraft:blo\
                    ck.soul_sand.place\x08\0\x0astep_sound\0\x1eminecraft:block.soul_s\
                    and.step\0",
            },
            StaticRegistryEntry {
                name: "soul_soil",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1fminecraft:block.soul_soil.break\x08\0\x0afall\
                    _sound\0\x1eminecraft:block.soul_soil.fall\x08\0\x09hit_sound\0\x1dminec\
                    raft:block.soul_soil.hit\x08\0\x0bplace_sound\0\x1fminecraft:blo\
                    ck.soul_soil.place\x08\0\x0astep_sound\0\x1eminecraft:block.soul_s\
                    oil.step\0",
            },
            StaticRegistryEntry {
                name: "spawner",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1dminecraft:block.spawner.break\x08\0\x0afall\
                    _sound\0\x1cminecraft:block.spawner.fall\x08\0\x09hit_sound\0\x1bminec\
                    raft:block.spawner.hit\x08\0\x0bplace_sound\0\x1dminecraft:block.sp\
                    awner.place\x08\0\x0astep_sound\0\x1cminecraft:block.spawner.step\
                    \0",
            },
            StaticRegistryEntry {
                name: "sponge",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1cminecraft:block.sponge.break\x08\0\x0afall\
                    _sound\0\x1bminecraft:block.sponge.fall\x08\0\x09hit_sound\0\x1ami\
                    necraft:block.sponge.hit\x08\0\x0bplace_sound\0\x1cminecraft:blo\
                    ck.sponge.place\x08\0\x0astep_sound\0\x1bminecraft:block.sponge.\
                    step\0",
            },
            StaticRegistryEntry {
                name: "spore_blossom",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0#minecraft:block.spore_blossom.break\x08\0\x0afall\
                    _sound\0\"minecraft:block.spore_blossom.fall\x08\0\x09hit_sound\0\
                    !minecraft:block.spore_blossom.hit\x08\0\x0bplace_sound\0#minecraf\
                    t:block.spore_blossom.place\x08\0\x0astep_sound\0\"minecraft:blo\
                    ck.spore_blossom.step\0",
            },
            StaticRegistryEntry {
                name: "stem",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1aminecraft:block.stem.break\x08\0\x0afall\
                    _sound\0\x19minecraft:block.stem.fall\x08\0\x09hit_sound\0\x18min\
                    ecraft:block.stem.hit\x08\0\x0bplace_sound\0\x1aminecraft:block.st\
                    em.place\x08\0\x0astep_sound\0\x19minecraft:block.stem.step\0",
            },
            StaticRegistryEntry {
                name: "stone",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1bminecraft:block.stone.break\x08\0\x0afall\
                    _sound\0\x1aminecraft:block.stone.fall\x08\0\x09hit_sound\0\x19min\
                    ecraft:block.stone.hit\x08\0\x0bplace_sound\0\x1bminecraft:block.st\
                    one.place\x08\0\x0astep_sound\0\x1aminecraft:block.stone.step\0",
            },
            StaticRegistryEntry {
                name: "straw_bed",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1fminecraft:block.straw_bed.break\x08\0\x0afall\
                    _sound\0\x1eminecraft:block.straw_bed.fall\x08\0\x09hit_sound\0\x1dminec\
                    raft:block.straw_bed.hit\x08\0\x0bplace_sound\0\x1fminecraft:blo\
                    ck.straw_bed.place\x08\0\x0astep_sound\0\x1eminecraft:block.straw_\
                    bed.step\0",
            },
            StaticRegistryEntry {
                name: "sulfur",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1cminecraft:block.sulfur.break\x08\0\x0afall\
                    _sound\0\x1bminecraft:block.sulfur.fall\x08\0\x09hit_sound\0\x1ami\
                    necraft:block.sulfur.hit\x08\0\x0bplace_sound\0\x1cminecraft:blo\
                    ck.sulfur.place\x08\0\x0astep_sound\0\x1bminecraft:block.sulfur.\
                    step\0",
            },
            StaticRegistryEntry {
                name: "sulfur_spike",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\"minecraft:block.sulfur_spike.break\x08\0\x0afall\
                    _sound\0!minecraft:block.sulfur_spike.fall\x08\0\x09hit_sound\0 minec\
                    raft:block.sulfur_spike.hit\x08\0\x0bplace_sound\0\"minecraft:blo\
                    ck.sulfur_spike.place\x08\0\x0astep_sound\0!minecraft:block.sulfur_s\
                    pike.step\0",
            },
            StaticRegistryEntry {
                name: "suspicious_gravel",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0'minecraft:block.suspicious_gravel.brea\
                    k\x08\0\x0afall_sound\0&minecraft:block.suspicious_gravel.fall\x08\
                    \0\x09hit_sound\0%minecraft:block.suspicious_gravel.hit\x08\0\x0bp\
                    lace_sound\0'minecraft:block.suspicious_gravel.place\x08\0\x0astep\
                    _sound\0&minecraft:block.suspicious_gravel.step\0",
            },
            StaticRegistryEntry {
                name: "suspicious_sand",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0%minecraft:block.suspicious_sand.brea\
                    k\x08\0\x0afall_sound\0$minecraft:block.suspicious_sand.fall\x08\
                    \0\x09hit_sound\0#minecraft:block.suspicious_sand.hit\x08\0\x0bp\
                    lace_sound\0%minecraft:block.suspicious_sand.place\x08\0\x0astep\
                    _sound\0$minecraft:block.suspicious_sand.step\0",
            },
            StaticRegistryEntry {
                name: "sweet_berry_bush",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0&minecraft:block.sweet_berry_bush.brea\
                    k\x08\0\x0afall_sound\0\x1aminecraft:block.grass.fall\x08\0\x09hi\
                    t_sound\0\x19minecraft:block.grass.hit\x08\0\x0bplace_sound\0&min\
                    ecraft:block.sweet_berry_bush.place\x08\0\x0astep_sound\0\x1aminec\
                    raft:block.grass.step\0",
            },
            StaticRegistryEntry {
                name: "trial_spawner",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0#minecraft:block.trial_spawner.break\x08\0\x0afall\
                    _sound\0\"minecraft:block.trial_spawner.fall\x08\0\x09hit_sound\0\
                    !minecraft:block.trial_spawner.hit\x08\0\x0bplace_sound\0#minecraf\
                    t:block.trial_spawner.place\x08\0\x0astep_sound\0\"minecraft:blo\
                    ck.trial_spawner.step\0",
            },
            StaticRegistryEntry {
                name: "tuff",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1aminecraft:block.tuff.break\x08\0\x0afall\
                    _sound\0\x19minecraft:block.tuff.fall\x08\0\x09hit_sound\0\x18min\
                    ecraft:block.tuff.hit\x08\0\x0bplace_sound\0\x1aminecraft:block.tuff.p\
                    lace\x08\0\x0astep_sound\0\x19minecraft:block.tuff.step\0",
            },
            StaticRegistryEntry {
                name: "tuff_bricks",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0!minecraft:block.tuff_bricks.break\x08\0\x0afall\
                    _sound\0 minecraft:block.tuff_bricks.fall\x08\0\x09hit_sound\0\x1fminec\
                    raft:block.tuff_bricks.hit\x08\0\x0bplace_sound\0!minecraft:block.tuff_\
                    bricks.place\x08\0\x0astep_sound\0 minecraft:block.tuff_bricks.s\
                    tep\0",
            },
            StaticRegistryEntry {
                name: "vault",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1bminecraft:block.vault.break\x08\0\x0afall\
                    _sound\0\x1aminecraft:block.vault.fall\x08\0\x09hit_sound\0\x19min\
                    ecraft:block.vault.hit\x08\0\x0bplace_sound\0\x1bminecraft:block.vault.\
                    place\x08\0\x0astep_sound\0\x1aminecraft:block.vault.step\0",
            },
            StaticRegistryEntry {
                name: "vine",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1aminecraft:block.vine.break\x08\0\x0afall\
                    _sound\0\x19minecraft:block.vine.fall\x08\0\x09hit_sound\0\x18min\
                    ecraft:block.vine.hit\x08\0\x0bplace_sound\0\x1aminecraft:block.vine\
                    .place\x08\0\x0astep_sound\0\x19minecraft:block.vine.step\0",
            },
            StaticRegistryEntry {
                name: "wart_block",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0 minecraft:block.wart_block.break\x08\0\x0afall\
                    _sound\0\x1fminecraft:block.wart_block.fall\x08\0\x09hit_sound\0\
                    \x1eminecraft:block.wart_block.hit\x08\0\x0bplace_sound\0 minecraf\
                    t:block.wart_block.place\x08\0\x0astep_sound\0\x1fminecraft:block.war\
                    t_block.step\0",
            },
            StaticRegistryEntry {
                name: "weeping_vines",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0#minecraft:block.weeping_vines.break\x08\0\x0afall\
                    _sound\0\"minecraft:block.weeping_vines.fall\x08\0\x09hit_sound\0\
                    !minecraft:block.weeping_vines.hit\x08\0\x0bplace_sound\0#minecraf\
                    t:block.weeping_vines.place\x08\0\x0astep_sound\0\"minecraft:blo\
                    ck.weeping_vines.step\0",
            },
            StaticRegistryEntry {
                name: "wet_grass",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1fminecraft:block.wet_grass.break\x08\0\x0afall\
                    _sound\0\x1eminecraft:block.wet_grass.fall\x08\0\x09hit_sound\0\x1dminec\
                    raft:block.wet_grass.hit\x08\0\x0bplace_sound\0\x1fminecraft:blo\
                    ck.wet_grass.place\x08\0\x0astep_sound\0\x1eminecraft:block.wet_\
                    grass.step\0",
            },
            StaticRegistryEntry {
                name: "wet_sponge",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0 minecraft:block.wet_sponge.break\x08\0\x0afall\
                    _sound\0\x1fminecraft:block.wet_sponge.fall\x08\0\x09hit_sound\0\
                    \x1eminecraft:block.wet_sponge.hit\x08\0\x0bplace_sound\0 minecraf\
                    t:block.wet_sponge.place\x08\0\x0astep_sound\0\x1fminecraft:block.wet_\
                    sponge.step\0",
            },
            StaticRegistryEntry {
                name: "wood",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1aminecraft:block.wood.break\x08\0\x0afall\
                    _sound\0\x19minecraft:block.wood.fall\x08\0\x09hit_sound\0\x18min\
                    ecraft:block.wood.hit\x08\0\x0bplace_sound\0\x1aminecraft:block.wood.place\
                    \x08\0\x0astep_sound\0\x19minecraft:block.wood.step\0",
            },
            StaticRegistryEntry {
                name: "wool",
                data: b"\
                    \x0a\x08\0\x0bbreak_sound\0\x1aminecraft:block.wool.break\x08\0\x0afall\
                    _sound\0\x19minecraft:block.wool.fall\x08\0\x09hit_sound\0\x18min\
                    ecraft:block.wool.hit\x08\0\x0bplace_sound\0\x1aminecraft:block.wool.p\
                    lace\x08\0\x0astep_sound\0\x19minecraft:block.wool.step\0",
            },
        ],
    },
    StaticRegistry {
        registry_id: "dispense_behavior",
        entries: &[
            StaticRegistryEntry {
                name: "armor_stand",
                data: b"\
                    \x09\x0a\0\0\0\x01\x08\0\x04type\0\x1bminecraft:place_armor_stand\
                    \0",
            },
            StaticRegistryEntry {
                name: "boat",
                data: b"\
                    \x09\x0a\0\0\0\x02\x08\0\x04type\0\x14minecraft:place_boat\0\x08\0\x04\
                    type\0\x13minecraft:drop_item\0",
            },
            StaticRegistryEntry {
                name: "bone_meal",
                data: b"\t\n\0\0\0\x01\x08\0\x04type\0\x14minecraft:grow_plant\0",
            },
            StaticRegistryEntry {
                name: "brush",
                data: b"\
                    \x09\x0a\0\0\0\x01\x08\0\x04type\0\x19minecraft:brush_armadillo\0",
            },
            StaticRegistryEntry {
                name: "carved_pumpkin",
                data: b"\
                    \x09\x0a\0\0\0\x03\x08\0\x04type\0)minecraft:spawn_golem_from_ca\
                    rved_pumpkin\0\x08\0\x04type\0\x1bminecraft:equip_sulfur_cube\0\x08\0\x04\
                    type\0\x0fminecraft:equip\0",
            },
            StaticRegistryEntry {
                name: "chest",
                data: b"\
                    \x09\x0a\0\0\0\x02\x08\0\x04type\0\x15minecraft:equip_chest\0\x08\0\x04\
                    type\0\x13minecraft:drop_item\0",
            },
            StaticRegistryEntry {
                name: "default",
                data: b"\
                    \x09\x0a\0\0\0\x02\x08\0\x04type\0\x1bminecraft:equip_sulfur_cube\0\
                    \x08\0\x04type\0\x13minecraft:drop_item\0",
            },
            StaticRegistryEntry {
                name: "default_projectile",
                data: b"\
                    \x09\x0a\0\0\0\x01\x09\0\x06offset\x06\0\0\0\x03\0\0\0\0\0\0\0\0?\xb9\x99\x99\x99\
                    \x99\x99\x9a\0\0\0\0\0\0\0\0\x06\0\x05power?\xf1\x99\x99\x99\x99\x99\x9a\x06\0\x05scal\
                    e?\xe6ff`\0\0\0\x08\0\x04type\0\x1aminecraft:shoot_projectile\x06\0\x0bunc\
                    ertainty@\x18\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "dropper",
                data: b"\
                    \x09\x0a\0\0\0\x02\x08\0\x04type\0\x1fminecraft:insert_into_cont\
                    ainer\0\x08\0\x04type\0\x13minecraft:drop_item\0",
            },
            StaticRegistryEntry {
                name: "empty_bucket",
                data: b"\
                    \x09\x0a\0\0\0\x02\x08\0\x04type\0\x15minecraft:fill_bucket\0\x08\0\x04\
                    type\0\x13minecraft:drop_item\0",
            },
            StaticRegistryEntry {
                name: "equipment",
                data: b"\
                    \x09\x0a\0\0\0\x02\x08\0\x04type\0\x0fminecraft:equip\0\x08\0\x04\
                    type\0\x13minecraft:drop_item\0",
            },
            StaticRegistryEntry {
                name: "filled_bucket",
                data: b"\
                    \x09\x0a\0\0\0\x02\x08\0\x04type\0\x16minecraft:empty_bucket\0\x08\0\x04\
                    type\0\x13minecraft:drop_item\0",
            },
            StaticRegistryEntry {
                name: "fire_charge",
                data: b"\
                    \x09\x0a\0\0\0\x01\x09\0\x06offset\x06\0\0\0\x03\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\
                    \0\0\x06\0\x05power?\xf0\0\0\0\0\0\0\x06\0\x05scale?\xf0\0\0\0\0\0\0\x0a\0\x05sound\x0a\
                    \0\x05pitch\x06\0\x03max?\xf3333333\x06\0\x03min?\xe9\x99\x99\x99\x99\x99\x9a\x06\0\x07p\
                    lateau\0\0\0\0\0\0\0\0\x08\0\x04type\0\x13minecraft:trapezoid\0\x08\0\x05\
                    sound\0\x1cminecraft:entity.blaze.shoot\x06\0\x06volume@\0\0\0\0\0\0\0\0\x08\
                    \0\x04type\0\x1aminecraft:shoot_projectile\x06\0\x0buncertainty@\x1a\
                    \xaa\xaa\x9f{Z\xea\0",
            },
            StaticRegistryEntry {
                name: "firework_rocket",
                data: b"\
                    \x09\x0a\0\0\0\x01\x09\0\x06offset\x06\0\0\0\x03\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\
                    \0\0\x06\0\x05power?\xe0\0\0\0\0\0\0\x06\0\x05scale?\xe0\0\x14\xf8\xb5\x80\0\x0a\0\x05sound\x06\
                    \0\x05pitch?\xf3333333\x08\0\x05sound\0&minecraft:entity.firework_ro\
                    cket.shoot\x06\0\x06volume?\xf0\0\0\0\0\0\0\0\x08\0\x04type\0\x1ami\
                    necraft:shoot_projectile\x06\0\x0buncertainty?\xf0\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "flint_and_steel",
                data: b"\t\n\0\0\0\x01\x08\0\x04type\0\x10minecraft:ignite\0",
            },
            StaticRegistryEntry {
                name: "glass_bottle",
                data: b"\
                    \x09\x0a\0\0\0\x02\x08\0\x04type\0\x15minecraft:fill_bottle\0\x08\
                    \0\x04type\0\x13minecraft:drop_item\0",
            },
            StaticRegistryEntry {
                name: "glowstone",
                data: b"\
                    \x09\x0a\0\0\0\x03\x08\0\x04type\0\x1fminecraft:charge_respawn_a\
                    nchor\0\x08\0\x04type\0\x1bminecraft:equip_sulfur_cube\0\x08\0\x04\
                    type\0\x13minecraft:drop_item\0",
            },
            StaticRegistryEntry {
                name: "honeycomb",
                data: b"\
                    \x09\x0a\0\0\0\x02\x08\0\x0btransformer\0\x13minecraft:honeycomb\x08\0\x04\
                    type\0\x19minecraft:transform_block\0\x08\0\x04type\0\x13minecraf\
                    t:drop_item\0",
            },
            StaticRegistryEntry {
                name: "minecart",
                data: b"\
                    \x09\x0a\0\0\0\x02\x08\0\x04type\0\x18minecraft:place_minecart\0\x08\0\x04\
                    type\0\x13minecraft:drop_item\0",
            },
            StaticRegistryEntry {
                name: "potion",
                data: b"\
                    \x09\x0a\0\0\0\x02\x08\0\x04type\0\x18minecraft:convert_to_mud\0\
                    \x08\0\x04type\0\x13minecraft:drop_item\0",
            },
            StaticRegistryEntry {
                name: "shears",
                data: b"\t\n\0\0\0\x01\x08\0\x04type\0\x0Fminecraft:shear\0",
            },
            StaticRegistryEntry {
                name: "shulker_box",
                data: b"\t\n\0\0\0\x01\x08\0\x04type\0\x15minecraft:place_block\0",
            },
            StaticRegistryEntry {
                name: "spawn_egg",
                data: b"\t\n\0\0\0\x01\x08\0\x04type\0\x13minecraft:spawn_mob\0",
            },
            StaticRegistryEntry {
                name: "thrown_potion",
                data: b"\
                    \x09\x0a\0\0\0\x01\x09\0\x06offset\x06\0\0\0\x03\0\0\0\0\0\0\0\0?\xb9\x99\x99\x99\
                    \x99\x99\x9a\0\0\0\0\0\0\0\0\x06\0\x05power?\xf6\0\0\0\0\0\0\x06\0\x05scal\
                    e?\xe6ff`\0\0\0\x08\0\x04type\0\x1aminecraft:shoot_projectile\x06\0\x0bunc\
                    ertainty@\x08\0\0\0\0\0\0\0",
            },
            StaticRegistryEntry {
                name: "tnt",
                data: b"\
                    \x09\x0a\0\0\0\x02\x08\0\x04type\0\x1bminecraft:equip_sulfur_cube\0\
                    \x08\0\x04type\0\x13minecraft:spawn_tnt\0",
            },
            StaticRegistryEntry {
                name: "wind_charge",
                data: b"\
                    \x09\x0a\0\0\0\x01\x09\0\x06offset\x06\0\0\0\x03\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\
                    \0\0\x06\0\x05power?\xf0\0\0\0\0\0\0\x06\0\x05scale?\xf0\0\0\0\0\0\0\x0a\0\x05sound\x0a\
                    \0\x05pitch\x06\0\x0dmax_exclusive?\xe0\0\0\0\0\0\0\x06\0\x0dmin_i\
                    nclusive?\xd5UU\\}\xdaK\x08\0\x04type\0\x11minecraft:uniform\0\x08\0\x05\
                    sound\0\"minecraft:entity.wind_charge.throw\x06\0\x06volume?\xe0\
                    \0\0\0\0\0\0\0\x08\0\x04type\0\x1aminecraft:shoot_projectile\x06\0\x0bunc\
                    ertainty@\x1a\xaa\xaa\x9f{Z\xea\0",
            },
            StaticRegistryEntry {
                name: "wither_skeleton_skull",
                data: b"\
                    \x09\x0a\0\0\0\x02\x08\0\x04type\01minecraft:spawn_wither_from_wi\
                    ther_skeleton_skull\0\x08\0\x04type\0\x0fminecraft:equip\0",
            },
        ],
    },
];
impl Registry {
    #[must_use]
    pub fn get_synced(_version: JavaMinecraftVersion) -> Vec<Self> {
        let static_regs = REGISTRY_V_26_4;
        static_regs
            .iter()
            .map(|static_reg| {
                let registry_id = if static_reg.registry_id.contains(':') {
                    static_reg.registry_id.to_string()
                } else {
                    format!("minecraft:{}", static_reg.registry_id)
                };
                let registry_entries = static_reg
                    .entries
                    .iter()
                    .map(|entry| {
                        let entry_id = format!("minecraft:{}", entry.name);
                        RegistryEntryData {
                            entry_id,
                            data: Some(entry.data.to_vec().into_boxed_slice()),
                        }
                    })
                    .collect();
                Self {
                    registry_id,
                    registry_entries,
                }
            })
            .collect()
    }
}
