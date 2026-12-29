/*
 * Pumpkin worldgen worker ABI (core wasm32, imports from module "pumpkin").
 *
 * x/z are 0..15 in the center chunk, dx/dz are -16..31 from its origin, y is world Y.
 * A pointer range outside linear memory traps. Functions taking (out, cap) return the full
 * length and write at most cap elements. Error statuses are negative and -(status + 1) bytes
 * of the message were written to err.
 */
#ifndef PUMPKIN_WORLDGEN_H
#define PUMPKIN_WORLDGEN_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#if defined(__wasm__)
#define PUMPKIN_IMPORT(name) __attribute__((import_module("pumpkin"), import_name(#name)))
#define PUMPKIN_EXPORT(name) __attribute__((export_name(#name)))
#else
#define PUMPKIN_IMPORT(name)
#define PUMPKIN_EXPORT(name)
#endif

typedef uint16_t pumpkin_block_state_t;

typedef enum {
    PUMPKIN_PHASE_BIOMES = 0,
    PUMPKIN_PHASE_NOISE = 1,
    PUMPKIN_PHASE_SURFACE = 2,
    PUMPKIN_PHASE_CARVERS = 3,
    PUMPKIN_PHASE_FEATURES = 4,
} pumpkin_phase;

typedef enum {
    PUMPKIN_HEIGHTMAP_WORLD_SURFACE = 0,
    PUMPKIN_HEIGHTMAP_OCEAN_FLOOR = 1,
    PUMPKIN_HEIGHTMAP_MOTION_BLOCKING = 2,
    PUMPKIN_HEIGHTMAP_MOTION_BLOCKING_NO_LEAVES = 3,
} pumpkin_heightmap_kind;

typedef enum {
    PUMPKIN_FEATURE_STEP_RAW_GENERATION = 0,
    PUMPKIN_FEATURE_STEP_LAKES = 1,
    PUMPKIN_FEATURE_STEP_LOCAL_MODIFICATIONS = 2,
    PUMPKIN_FEATURE_STEP_UNDERGROUND_STRUCTURES = 3,
    PUMPKIN_FEATURE_STEP_SURFACE_STRUCTURES = 4,
    PUMPKIN_FEATURE_STEP_STRONGHOLDS = 5,
    PUMPKIN_FEATURE_STEP_UNDERGROUND_ORES = 6,
    PUMPKIN_FEATURE_STEP_UNDERGROUND_DECORATION = 7,
    PUMPKIN_FEATURE_STEP_FLUID_SPRINGS = 8,
    PUMPKIN_FEATURE_STEP_VEGETAL_DECORATION = 9,
    PUMPKIN_FEATURE_STEP_TOP_LAYER_MODIFICATION = 10,
} pumpkin_feature_step;

#define PUMPKIN_FEATURE_STEP_BIT(step) (UINT32_C(1) << (step))

typedef enum {
    PUMPKIN_ROTATION_NONE = 0,
    PUMPKIN_ROTATION_CLOCKWISE_90 = 1,
    PUMPKIN_ROTATION_CLOCKWISE_180 = 2,
    PUMPKIN_ROTATION_COUNTERCLOCKWISE_90 = 3,
} pumpkin_rotation;

typedef enum {
    PUMPKIN_MIRROR_NONE = 0,
    PUMPKIN_MIRROR_LEFT_RIGHT = 1,
    PUMPKIN_MIRROR_FRONT_BACK = 2,
} pumpkin_mirror;

typedef enum {
    PUMPKIN_LOG_TRACE = 0,
    PUMPKIN_LOG_DEBUG = 1,
    PUMPKIN_LOG_INFO = 2,
    PUMPKIN_LOG_WARN = 3,
    PUMPKIN_LOG_ERROR = 4,
} pumpkin_log_level;

typedef struct {
    uint8_t x;
    uint8_t z;
    pumpkin_block_state_t state_id;
    int32_t y;
} pumpkin_block_entry;

typedef struct {
    int8_t dx;
    int8_t dz;
    pumpkin_block_state_t state_id;
    int32_t y;
} pumpkin_neighbor_block_entry;

typedef struct {
    int32_t x;
    int32_t y;
    int32_t z;
} pumpkin_spawn_position;

/* Vanilla's multi-noise climate at one biome cell, unquantized. */
typedef struct {
    float temperature;
    float humidity;
    float continentalness;
    float erosion;
    float depth;
    float weirdness;
} pumpkin_climate_point;

typedef struct {
    pumpkin_block_state_t from_state;
    pumpkin_block_state_t to_state;
} pumpkin_block_swap;

#define PUMPKIN_STRUCTURE_IGNORE_AIR UINT32_C(1)
#define PUMPKIN_STRUCTURE_IGNORE_ENTITIES (UINT32_C(1) << 1)

/* 256 values indexed x * 16 + z. */
typedef struct {
    int32_t y[256];
} pumpkin_heightmap;

/* 4096 states ordered local_y * 256 + z * 16 + x. */
typedef struct {
    pumpkin_block_state_t states[4096];
} pumpkin_section_blocks;

/* Exports. Only memory and wg_generate_phase are required. wg_alloc is only needed when the
 * worker receives non-empty config bytes.
 * A trap disables the worker until restart; running out of fuel only fails that phase of that
 * chunk. Phases with a vanilla generator fall back to it; the others are skipped and the chunks
 * are saved without them. */

PUMPKIN_EXPORT(wg_alloc) void *wg_alloc(size_t size, size_t align);
/* config comes from wg_alloc(len, 1), or is null when len is 0. The guest owns it. */
PUMPKIN_EXPORT(wg_init) void wg_init(int64_t seed, uint8_t *config, size_t len);
PUMPKIN_EXPORT(wg_generate_phase) void wg_generate_phase(pumpkin_phase phase);
/* Return a pointer to a static pumpkin_spawn_position (read immediately by the host),
 * or NULL for the default spawn. */
PUMPKIN_EXPORT(wg_find_spawn_position)
const pumpkin_spawn_position *wg_find_spawn_position(void);
/* INT64_MIN keeps vanilla's estimate. */
PUMPKIN_EXPORT(wg_structure_surface) int64_t wg_structure_surface(int32_t x, int32_t z);
/* -1 keeps the vanilla biome source. */
PUMPKIN_EXPORT(wg_structure_biome) int32_t wg_structure_biome(int32_t x, int32_t y, int32_t z);

/* Imports. Block state lookups return -1 when not found. */

PUMPKIN_IMPORT(log) void pumpkin_log(pumpkin_log_level level, const char *msg, size_t len);

PUMPKIN_IMPORT(get_default_block_state)
int32_t pumpkin_get_default_block_state(const char *name, size_t name_len);
/* props is "key=value,key=value". */
PUMPKIN_IMPORT(resolve_block_state)
int32_t pumpkin_resolve_block_state(const char *name, size_t name_len, const char *props,
                                    size_t props_len);
PUMPKIN_IMPORT(is_block_in_tag)
bool pumpkin_is_block_in_tag(pumpkin_block_state_t state_id, const char *tag, size_t tag_len);
PUMPKIN_IMPORT(rotate_block_state)
int32_t pumpkin_rotate_block_state(pumpkin_block_state_t state_id, pumpkin_rotation rotation);
PUMPKIN_IMPORT(mirror_block_state)
int32_t pumpkin_mirror_block_state(pumpkin_block_state_t state_id, pumpkin_mirror mirror);
/* Default states of every block in the tag, -1 for an unknown tag. Returns the full count. */
PUMPKIN_IMPORT(get_tag_block_states)
int32_t pumpkin_get_tag_block_states(const char *tag, size_t tag_len, pumpkin_block_state_t *out, size_t cap);
/* Vanilla or plugin-registered biome, -1 when not found. */
PUMPKIN_IMPORT(get_biome_id_by_name)
int32_t pumpkin_get_biome_id_by_name(const char *name, size_t name_len);

PUMPKIN_IMPORT(get_x) int32_t pumpkin_get_x(void);
PUMPKIN_IMPORT(get_z) int32_t pumpkin_get_z(void);
PUMPKIN_IMPORT(get_min_y) int32_t pumpkin_get_min_y(void);
PUMPKIN_IMPORT(get_height) uint32_t pumpkin_get_height(void);
PUMPKIN_IMPORT(get_sea_level) int32_t pumpkin_get_sea_level(void);
PUMPKIN_IMPORT(get_dimension) size_t pumpkin_get_dimension(char *out, size_t cap);

/* Runs at most once per phase. */
PUMPKIN_IMPORT(run_vanilla) bool pumpkin_run_vanilla(void);
/* run_vanilla for PUMPKIN_PHASE_FEATURES that only places the features of the steps in
 * step_mask (PUMPKIN_FEATURE_STEP_BIT). Structures are still placed. Unknown bits trap. Shares
 * run_vanilla's once per phase, and what it placed stays if the worker traps later. */
PUMPKIN_IMPORT(run_vanilla_feature_steps)
bool pumpkin_run_vanilla_feature_steps(uint32_t step_mask);
/* Run the placed feature's placement modifiers instead of placing at the origin. */
#define PUMPKIN_PLACE_FEATURE_WITH_MODIFIERS UINT32_C(1)
/* Places a vanilla placed feature during PUMPKIN_PHASE_FEATURES with its origin at (dx, y, dz)
 * from the chunk origin. Returns 1 if a block state changed, 0 if not, -1 for an unknown name.
 * Unknown flag bits trap. */
PUMPKIN_IMPORT(place_feature)
int32_t pumpkin_place_feature(const char *name, size_t name_len, int32_t dx, int32_t y,
                              int32_t dz, uint64_t seed, uint32_t flags);
PUMPKIN_IMPORT(sample_vanilla_biome_id)
int32_t pumpkin_sample_vanilla_biome_id(int32_t x, int32_t y, int32_t z);
/* INT64_MIN without a vanilla generator. */
PUMPKIN_IMPORT(sample_vanilla_height) int64_t pumpkin_sample_vanilla_height(int32_t x, int32_t z);
/* Every column of the chunk. Returns 256, or 0 without a vanilla generator. */
PUMPKIN_IMPORT(sample_vanilla_heightmap)
size_t pumpkin_sample_vanilla_heightmap(pumpkin_heightmap *out);
/* Every biome cell of the chunk, ordered like pumpkin_get_biomes_grid. Returns the full count,
 * 0 without a vanilla generator. */
PUMPKIN_IMPORT(sample_vanilla_climate_grid)
size_t pumpkin_sample_vanilla_climate_grid(pumpkin_climate_point *out, size_t cap);

PUMPKIN_IMPORT(get_block_state_id)
pumpkin_block_state_t pumpkin_get_block_state_id(uint8_t x, int32_t y, uint8_t z);
PUMPKIN_IMPORT(set_block_state_id)
void pumpkin_set_block_state_id(uint8_t x, int32_t y, uint8_t z, pumpkin_block_state_t state_id);
PUMPKIN_IMPORT(is_air) bool pumpkin_is_air(uint8_t x, int32_t y, uint8_t z);
PUMPKIN_IMPORT(is_solid) bool pumpkin_is_solid(uint8_t x, int32_t y, uint8_t z);
PUMPKIN_IMPORT(is_liquid) bool pumpkin_is_liquid(uint8_t x, int32_t y, uint8_t z);
PUMPKIN_IMPORT(replace_block)
bool pumpkin_replace_block(uint8_t x, int32_t y, uint8_t z, pumpkin_block_state_t expected,
                           pumpkin_block_state_t new_state);
PUMPKIN_IMPORT(get_top_y) int32_t pumpkin_get_top_y(uint8_t x, uint8_t z);
PUMPKIN_IMPORT(get_top_y_by_kind)
int32_t pumpkin_get_top_y_by_kind(uint8_t x, uint8_t z, pumpkin_heightmap_kind kind);
PUMPKIN_IMPORT(fill_layer) void pumpkin_fill_layer(int32_t y, pumpkin_block_state_t state_id);
PUMPKIN_IMPORT(fill_cuboid)
void pumpkin_fill_cuboid(uint8_t min_x, int32_t min_y, uint8_t min_z, uint8_t max_x, int32_t max_y,
                         uint8_t max_z, pumpkin_block_state_t state_id);

PUMPKIN_IMPORT(get_heightmap_by_kind)
size_t pumpkin_get_heightmap_by_kind(pumpkin_heightmap_kind kind, pumpkin_heightmap *out);
/* Ranges taller than the chunk return 0. */
PUMPKIN_IMPORT(get_column_blocks)
size_t pumpkin_get_column_blocks(uint8_t x, uint8_t z, int32_t min_y, int32_t max_y,
                                 pumpkin_block_state_t *out, size_t cap);
PUMPKIN_IMPORT(set_column_blocks)
void pumpkin_set_column_blocks(uint8_t x, uint8_t z, int32_t min_y,
                               const pumpkin_block_state_t *states, size_t count);
PUMPKIN_IMPORT(set_blocks_batch)
void pumpkin_set_blocks_batch(const pumpkin_block_entry *entries, size_t count);
PUMPKIN_IMPORT(get_section_blocks)
size_t pumpkin_get_section_blocks(int32_t section_y, pumpkin_section_blocks *out);
PUMPKIN_IMPORT(set_section_blocks)
void pumpkin_set_section_blocks(int32_t section_y, const pumpkin_block_state_t *states,
                                size_t count);

PUMPKIN_IMPORT(get_biome_id) uint8_t pumpkin_get_biome_id(uint8_t x, int32_t y, uint8_t z);
PUMPKIN_IMPORT(set_biome_id)
void pumpkin_set_biome_id(uint8_t x, int32_t y, uint8_t z, uint8_t biome_id);
PUMPKIN_IMPORT(fill_biome_id) void pumpkin_fill_biome_id(uint8_t biome_id);
PUMPKIN_IMPORT(get_biomes_grid) size_t pumpkin_get_biomes_grid(uint8_t *out, size_t cap);
PUMPKIN_IMPORT(set_biomes_grid) void pumpkin_set_biomes_grid(const uint8_t *biomes, size_t len);

PUMPKIN_IMPORT(set_block_entity_nbt)
int32_t pumpkin_set_block_entity_nbt(uint8_t x, int32_t y, uint8_t z, const uint8_t *nbt,
                                     size_t nbt_len, char *err, size_t err_cap);
/* Pass (NULL, 0) for no NBT. */
PUMPKIN_IMPORT(spawn_initial_entity)
int32_t pumpkin_spawn_initial_entity(const char *entity_type, size_t entity_type_len, double x,
                                     double y, double z, const uint8_t *nbt, size_t nbt_len,
                                     char *err, size_t err_cap);
/* Returns the number of blocks placed. */
PUMPKIN_IMPORT(place_structure_nbt)
int32_t pumpkin_place_structure_nbt(int32_t dx, int32_t y, int32_t dz, const uint8_t *nbt,
                                    size_t nbt_len, pumpkin_rotation rotation,
                                    pumpkin_mirror mirror, char *err, size_t err_cap);
/* flags: PUMPKIN_STRUCTURE_*, unknown bits or invalid swap states trap. Each block is kept with
 * chance integrity (0..1), rolled per position from seed. Swaps replace resolved states; a block
 * swapped to another block loses the template's block entity. */
PUMPKIN_IMPORT(place_structure_nbt_ex)
int32_t pumpkin_place_structure_nbt_ex(int32_t dx, int32_t y, int32_t dz, const uint8_t *nbt,
                                       size_t nbt_len, pumpkin_rotation rotation,
                                       pumpkin_mirror mirror, uint32_t flags, float integrity,
                                       uint64_t seed, const pumpkin_block_swap *swaps,
                                       size_t swap_count, char *err, size_t err_cap);
/* Fails when the block at (x, y, z) has no block entity. */
PUMPKIN_IMPORT(set_block_entity_loot_table)
int32_t pumpkin_set_block_entity_loot_table(uint8_t x, int32_t y, uint8_t z, const char *table,
                                            size_t table_len, int64_t seed, char *err,
                                            size_t err_cap);

/* Neighbor access exists only during PUMPKIN_PHASE_FEATURES. */
PUMPKIN_IMPORT(has_neighbor_access) bool pumpkin_has_neighbor_access(void);
PUMPKIN_IMPORT(get_neighbor_block)
pumpkin_block_state_t pumpkin_get_neighbor_block(int8_t dx, int32_t y, int8_t dz);
/* INT32_MIN outside the region the phase can read. */
PUMPKIN_IMPORT(get_neighbor_top_y)
int32_t pumpkin_get_neighbor_top_y(int8_t dx, int8_t dz, pumpkin_heightmap_kind kind);
PUMPKIN_IMPORT(set_neighbor_block)
void pumpkin_set_neighbor_block(int8_t dx, int32_t y, int8_t dz, pumpkin_block_state_t state_id);
PUMPKIN_IMPORT(set_neighbor_blocks_batch)
void pumpkin_set_neighbor_blocks_batch(const pumpkin_neighbor_block_entry *entries,
                                       size_t count);

#undef PUMPKIN_IMPORT
#undef PUMPKIN_EXPORT

#ifdef __cplusplus
}
#endif

#endif
