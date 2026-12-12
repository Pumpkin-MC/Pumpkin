/*
 * Freestanding C99 chunk, surface, blending, scatter, and stamping helpers matching
 * pumpkin-worldgen-api's `helpers` module, built on the bulk calls of pumpkin_worldgen.h.
 *
 * No heap: functions that return a list write at most cap items into a caller buffer and return
 * the full count, like the core ABI. Callbacks take a `void *user` pointer next to the function.
 * Functions that do not touch the chunk never reference a host import, so they also build into
 * a module without imports. The Rust-only ChunkColumnCache and define_blocks! have no C version.
 * Float results match Rust bit for bit under the same rules as pumpkin_worldgen_math.h.
 */
#ifndef PUMPKIN_WORLDGEN_HELPERS_H
#define PUMPKIN_WORLDGEN_HELPERS_H

#include <stdbool.h>

#include "pumpkin_worldgen.h"
#include "pumpkin_worldgen_math.h"

#if defined(__clang__)
#pragma STDC FP_CONTRACT OFF
#endif

#ifdef __cplusplus
extern "C" {
#endif

/* Largest radius pumpkin_blend_grid accepts; it keeps (16 + 2 * radius)^2 doubles on the stack. */
#ifndef PUMPKIN_BLEND_MAX_RADIUS
#define PUMPKIN_BLEND_MAX_RADIUS 8
#endif

#define PUMPKIN_SECTION_VOLUME 4096u

/* Integer helpers mirroring Rust's saturating and Euclidean arithmetic. */

static inline int32_t pumpkin__sat_i32(int64_t v) {
    return v > INT32_MAX ? INT32_MAX : (v < INT32_MIN ? INT32_MIN : (int32_t)v);
}

static inline int32_t pumpkin__sat_add(int32_t a, int32_t b) {
    return pumpkin__sat_i32((int64_t)a + (int64_t)b);
}

static inline int32_t pumpkin__sat_sub(int32_t a, int32_t b) {
    return pumpkin__sat_i32((int64_t)a - (int64_t)b);
}

static inline int32_t pumpkin__sat_mul(int32_t a, int32_t b) {
    return pumpkin__sat_i32((int64_t)a * (int64_t)b);
}

/* Floor division and non-negative remainder for b > 0. */
static inline int32_t pumpkin__div_euclid(int32_t a, int32_t b) {
    int32_t q = a / b;
    return a % b < 0 ? q - 1 : q;
}

static inline int32_t pumpkin__rem_euclid(int32_t a, int32_t b) {
    int32_t r = a % b;
    return r < 0 ? r + b : r;
}

/* Rust's saturating `as i32` for a finite double. */
static inline int32_t pumpkin__f64_to_i32(double v) {
    if (v >= 2147483647.0) return INT32_MAX;
    if (v <= -2147483648.0) return INT32_MIN;
    return (int32_t)v;
}

static inline double pumpkin__ceil(double v) {
    return -PUMPKIN_FLOOR(-v);
}

static inline bool pumpkin__vec3_isfinite(pumpkin_vec3 v) {
    return pumpkin_isfinite(v.x) && pumpkin_isfinite(v.y) && pumpkin_isfinite(v.z);
}

/* Section buffer: 4096 states ordered local_y * 256 + z * 16 + x, flushed in one call. */

typedef struct {
    pumpkin_section_blocks blocks;
    bool dirty;
} pumpkin_section_writer;

/* A non-air fill_state marks the buffer dirty. */
static inline void pumpkin_section_writer_init(pumpkin_section_writer *w, uint16_t fill_state) {
    for (size_t i = 0; i < PUMPKIN_SECTION_VOLUME; ++i) w->blocks.states[i] = fill_state;
    w->dirty = fill_state != 0u;
}

/* Stores the index of (x, local_y, z) in *out. False when a coordinate is outside 0..15. */
static inline bool pumpkin_section_index(uint8_t x, uint8_t local_y, uint8_t z, size_t *out) {
    if (x >= 16u || local_y >= 16u || z >= 16u) return false;
    *out = ((size_t)local_y << 8) | ((size_t)z << 4) | (size_t)x;
    return true;
}

/* State at (x, local_y, z), or air (0) out of bounds. */
static inline uint16_t pumpkin_section_writer_get(const pumpkin_section_writer *w, uint8_t x,
                                                  uint8_t local_y, uint8_t z) {
    size_t idx;
    return pumpkin_section_index(x, local_y, z, &idx) ? w->blocks.states[idx] : (uint16_t)0u;
}

/* Sets (x, local_y, z), ignoring out-of-bounds coordinates. Only a change marks it dirty. */
static inline void pumpkin_section_writer_set(pumpkin_section_writer *w, uint8_t x,
                                              uint8_t local_y, uint8_t z, uint16_t state_id) {
    size_t idx;
    if (pumpkin_section_index(x, local_y, z, &idx) && w->blocks.states[idx] != state_id) {
        w->blocks.states[idx] = state_id;
        w->dirty = true;
    }
}

static inline void pumpkin_section_writer_fill(pumpkin_section_writer *w, uint16_t state_id) {
    for (size_t i = 0; i < PUMPKIN_SECTION_VOLUME; ++i) w->blocks.states[i] = state_id;
    w->dirty = true;
}

/* Clears to air and resets the dirty flag. */
static inline void pumpkin_section_writer_clear(pumpkin_section_writer *w) {
    pumpkin_section_writer_init(w, 0u);
}

static inline void pumpkin_section_writer_fill_layer(pumpkin_section_writer *w, uint8_t local_y,
                                                     uint16_t state_id) {
    if (local_y >= 16u) return;
    for (size_t i = 0; i < 256u; ++i) w->blocks.states[((size_t)local_y << 8) | i] = state_id;
    w->dirty = true;
}

/* Fills the inclusive local cuboid, clamping the max corner to 15. */
static inline void pumpkin_section_writer_fill_cuboid(pumpkin_section_writer *w, uint8_t min_x,
                                                      uint8_t min_y, uint8_t min_z,
                                                      uint8_t max_x, uint8_t max_y,
                                                      uint8_t max_z, uint16_t state_id) {
    if (min_x > max_x || min_y > max_y || min_z > max_z) return;
    if (max_x > 15u) max_x = 15u;
    if (max_y > 15u) max_y = 15u;
    if (max_z > 15u) max_z = 15u;
    if (min_x > max_x || min_y > max_y || min_z > max_z) return;
    for (size_t y = min_y; y <= max_y; ++y) {
        for (size_t z = min_z; z <= max_z; ++z) {
            for (size_t x = min_x; x <= max_x; ++x) {
                w->blocks.states[(y << 8) | (z << 4) | x] = state_id;
            }
        }
    }
    w->dirty = true;
}

static inline bool pumpkin_section_writer_is_empty(const pumpkin_section_writer *w) {
    for (size_t i = 0; i < PUMPKIN_SECTION_VOLUME; ++i) {
        if (w->blocks.states[i] != 0u) return false;
    }
    return true;
}

/* Loads a section from the host. A section the host does not fill stays air. */
static inline void pumpkin_section_writer_load(pumpkin_section_writer *w, int32_t section_y) {
    pumpkin_section_writer_init(w, 0u);
    (void)pumpkin_get_section_blocks(section_y, &w->blocks);
}

static inline void pumpkin_section_writer_flush(pumpkin_section_writer *w, int32_t section_y) {
    pumpkin_set_section_blocks(section_y, w->blocks.states, PUMPKIN_SECTION_VOLUME);
    w->dirty = false;
}

/* Returns true if it flushed (leaves dirty set if section_y is outside the chunk). */
static inline bool pumpkin_section_writer_flush_if_dirty(pumpkin_section_writer *w,
                                                         int32_t section_y) {
    if (!w->dirty) return false;
    uint32_t height = pumpkin_get_height();
    if (height == 0u) return false;
    int32_t min_y = pumpkin_get_min_y();
    int32_t max_y = pumpkin__sat_i32((int64_t)min_y + (int64_t)(height - 1u));
    if (section_y < pumpkin__div_euclid(min_y, 16) || section_y > pumpkin__div_euclid(max_y, 16)) {
        return false;
    }
    pumpkin_section_writer_flush(w, section_y);
    return true;
}

/* Heightmap and density terrain builders. */

/* State for (x, world_y, z) given the column's surface_y; 0 leaves air. */
typedef uint16_t (*pumpkin_column_block_fn)(void *user, uint8_t x, int32_t world_y, uint8_t z,
                                            int32_t surface_y);
/* State for (x, world_y, z), e.g. from a density sample; 0 leaves air. */
typedef uint16_t (*pumpkin_block_fn)(void *user, uint8_t x, int32_t world_y, uint8_t z);

/* Fills one section with stone for world_y <= height, fluid for height < world_y < sea_level,
 * and bedrock at world_y == min_y when has_bedrock. min_y must be a multiple of 16, as every
 * dimension's is. Returns true if any non-air block was written. */
static inline bool pumpkin_fill_section_from_heightmap(pumpkin_section_writer *section,
                                                      int32_t section_y,
                                                      const pumpkin_heightmap *heights, int32_t min_y,
                                                      int32_t sea_level, uint16_t stone,
                                                      uint16_t fluid, bool has_bedrock,
                                                      uint16_t bedrock) {
    pumpkin_section_writer_clear(section);
    int32_t base_y = pumpkin__sat_mul(section_y, 16);
    int32_t top_y = pumpkin__sat_add(base_y, 15);

    int32_t max_fill = heights->y[0];
    for (size_t i = 1; i < 256u; ++i) {
        if (heights->y[i] > max_fill) max_fill = heights->y[i];
    }
    if (fluid != 0u && sea_level > max_fill) max_fill = sea_level - 1;
    if (top_y < min_y || (base_y > max_fill && (!has_bedrock || base_y > min_y))) {
        return false;
    }

    int32_t fill_top = max_fill;
    if (has_bedrock && min_y > fill_top) fill_top = min_y;
    int32_t y_end = pumpkin__sat_sub(fill_top, base_y);
    if (y_end < 0) y_end = 0;
    if (y_end > 15) y_end = 15;

    bool any_non_air = false;
    for (int32_t local_y = 0; local_y <= y_end; ++local_y) {
        int32_t world_y = pumpkin__sat_add(base_y, local_y);
        size_t y_offset = (size_t)local_y << 8;
        if (has_bedrock && world_y == min_y) {
            if (bedrock != 0u) {
                for (size_t i = 0; i < 256u; ++i) section->blocks.states[y_offset | i] = bedrock;
                any_non_air = true;
            }
            continue;
        }
        bool below_sea = world_y < sea_level;
        for (size_t z = 0; z < 16u; ++z) {
            size_t row_offset = y_offset | (z << 4);
            for (size_t x = 0; x < 16u; ++x) {
                int32_t h = heights->y[(x << 4) | z];
                uint16_t state = world_y <= h ? stone : (below_sea ? fluid : (uint16_t)0u);
                if (state != 0u) {
                    section->blocks.states[row_offset | x] = state;
                    any_non_air = true;
                }
            }
        }
    }
    section->dirty = any_non_air;
    return any_non_air;
}

/* Fills one section from block_at(user, x, world_y, z, surface_y). Returns true if any non-air
 * block was written. */
static inline bool pumpkin_fill_section_from_heightmap_with(pumpkin_section_writer *section,
                                                           int32_t section_y,
                                                           const pumpkin_heightmap *heights,
                                                           pumpkin_column_block_fn block_at,
                                                           void *user) {
    pumpkin_section_writer_clear(section);
    int32_t base_y = pumpkin__sat_mul(section_y, 16);
    bool any_non_air = false;
    for (int32_t local_y = 0; local_y < 16; ++local_y) {
        int32_t world_y = pumpkin__sat_add(base_y, local_y);
        size_t y_offset = (size_t)local_y << 8;
        for (size_t z = 0; z < 16u; ++z) {
            size_t row_offset = y_offset | (z << 4);
            for (size_t x = 0; x < 16u; ++x) {
                uint16_t state = block_at(user, (uint8_t)x, world_y, (uint8_t)z,
                                          heights->y[(x << 4) | z]);
                if (state != 0u) {
                    section->blocks.states[row_offset | x] = state;
                    any_non_air = true;
                }
            }
        }
    }
    section->dirty = any_non_air;
    return any_non_air;
}

/* Fills one section from block_at(user, x, world_y, z), the C form of the Rust density
 * builders. Returns true if any non-air block was written. */
static inline bool pumpkin_fill_section_with(pumpkin_section_writer *section, int32_t section_y,
                                            pumpkin_block_fn block_at, void *user) {
    pumpkin_section_writer_clear(section);
    int32_t base_y = pumpkin__sat_mul(section_y, 16);
    bool any_non_air = false;
    for (int32_t local_y = 0; local_y < 16; ++local_y) {
        int32_t world_y = pumpkin__sat_add(base_y, local_y);
        size_t y_offset = (size_t)local_y << 8;
        for (size_t z = 0; z < 16u; ++z) {
            size_t row_offset = y_offset | (z << 4);
            for (size_t x = 0; x < 16u; ++x) {
                uint16_t state = block_at(user, (uint8_t)x, world_y, (uint8_t)z);
                if (state != 0u) {
                    section->blocks.states[row_offset | x] = state;
                    any_non_air = true;
                }
            }
        }
    }
    section->dirty = any_non_air;
    return any_non_air;
}

/* First and last section of the current chunk. False for a chunk without height. */
static inline bool pumpkin__chunk_section_range(int32_t *min_section, int32_t *max_section) {
    uint32_t height = pumpkin_get_height();
    if (height == 0u) return false;
    int32_t min_y = pumpkin_get_min_y();
    int32_t max_y = pumpkin__sat_i32((int64_t)min_y + (int64_t)(height - 1u));
    *min_section = pumpkin__div_euclid(min_y, 16);
    *max_section = pumpkin__div_euclid(max_y, 16);
    return true;
}

/* The pumpkin_fill_* chunk builders assume a fresh chunk and skip all-air sections. To
 * overwrite a populated chunk, fill a pumpkin_section_writer and flush every section. */

static inline void pumpkin_fill_from_heightmap(const pumpkin_heightmap *heights, int32_t sea_level,
                                               uint16_t stone, uint16_t fluid, bool has_bedrock,
                                               uint16_t bedrock) {
    int32_t lo;
    int32_t hi;
    if (!pumpkin__chunk_section_range(&lo, &hi)) return;
    int32_t min_y = pumpkin_get_min_y();
    pumpkin_section_writer section;
    for (int64_t s = lo; s <= hi; ++s) {
        if (pumpkin_fill_section_from_heightmap(&section, (int32_t)s, heights, min_y, sea_level,
                                                stone, fluid, has_bedrock, bedrock)) {
            pumpkin_section_writer_flush(&section, (int32_t)s);
        }
    }
}

static inline void pumpkin_fill_from_heightmap_with(const pumpkin_heightmap *heights,
                                                    pumpkin_column_block_fn block_at,
                                                    void *user) {
    int32_t lo;
    int32_t hi;
    if (!pumpkin__chunk_section_range(&lo, &hi)) return;
    pumpkin_section_writer section;
    for (int64_t s = lo; s <= hi; ++s) {
        if (pumpkin_fill_section_from_heightmap_with(&section, (int32_t)s, heights, block_at,
                                                     user)) {
            pumpkin_section_writer_flush(&section, (int32_t)s);
        }
    }
}

static inline void pumpkin_fill_chunk_with(pumpkin_block_fn block_at, void *user) {
    int32_t lo;
    int32_t hi;
    if (!pumpkin__chunk_section_range(&lo, &hi)) return;
    pumpkin_section_writer section;
    for (int64_t s = lo; s <= hi; ++s) {
        if (pumpkin_fill_section_with(&section, (int32_t)s, block_at, user)) {
            pumpkin_section_writer_flush(&section, (int32_t)s);
        }
    }
}

/* Surface painting. */

typedef struct {
    /* When has_cliff and slope >= slope_threshold, cliff_block replaces every other block. */
    double slope_threshold;
    /* Exposed surface block (e.g. grass block or sand). */
    uint16_t top;
    /* Subsurface block under top (e.g. dirt or sandstone). */
    uint16_t filler;
    /* Top and filler block when surface_y < sea_level (e.g. gravel). */
    uint16_t underwater;
    uint16_t cliff_block;
    /* When has_replaceable, only blocks equal to replaceable (typically stone) are replaced;
     * otherwise any non-air block is. */
    uint16_t replaceable;
    /* Number of filler blocks below top. */
    uint8_t filler_depth;
    bool has_cliff;
    bool has_replaceable;
} pumpkin_column_surface;

/* Fills *out with the surface for column (x, z). *out starts zeroed: air top, no cliff, any
 * non-air block replaceable. */
typedef void (*pumpkin_surface_fn)(void *user, uint8_t x, uint8_t z, int32_t surface_y,
                                   double slope, pumpkin_column_surface *out);

static inline pumpkin_column_surface pumpkin__surface_zero(void) {
    pumpkin_column_surface s;
    s.top = 0u;
    s.filler = 0u;
    s.filler_depth = 0u;
    s.underwater = 0u;
    s.has_cliff = false;
    s.cliff_block = 0u;
    s.slope_threshold = 0.0;
    s.has_replaceable = false;
    s.replaceable = 0u;
    return s;
}

static inline bool pumpkin__surface_can_replace(const pumpkin_column_surface *s,
                                               uint16_t current) {
    return s->has_replaceable ? current == s->replaceable : current != 0u;
}

typedef struct {
    int32_t surface_y;
    /* Next offset below surface_y to visit (0..=256). */
    uint16_t offset;
    /* Last offset below surface_y the walk may reach. */
    uint8_t max_offset;
    bool done;
} pumpkin__column_walk;

static inline pumpkin__column_walk pumpkin__column_walk_new(int32_t surface_y, uint8_t max_offset) {
    pumpkin__column_walk walk;
    walk.surface_y = surface_y;
    walk.max_offset = max_offset;
    walk.offset = 0u;
    walk.done = false;
    return walk;
}

/* Sets *next for the row offset blocks below the surface; returning false stops the walk. */
typedef bool (*pumpkin__step_fn)(void *ctx, uint8_t offset, uint16_t current, uint16_t *next);

typedef struct {
    const pumpkin_column_surface *surface;
    bool is_cliff;
    bool is_underwater;
} pumpkin__surface_step;

static inline pumpkin__surface_step pumpkin__surface_step_new(const pumpkin_column_surface *s,
                                                            int32_t surface_y, int32_t sea_level,
                                                            double slope) {
    pumpkin__surface_step step;
    step.surface = s;
    step.is_cliff = s->has_cliff && slope >= s->slope_threshold;
    step.is_underwater = surface_y < sea_level;
    return step;
}

static inline bool pumpkin__surface_step_fn(void *ctx, uint8_t offset, uint16_t current,
                                            uint16_t *next) {
    const pumpkin__surface_step *step = (const pumpkin__surface_step *)ctx;
    const pumpkin_column_surface *s = step->surface;
    if (!pumpkin__surface_can_replace(s, current)) return false;
    if (step->is_cliff) {
        *next = s->cliff_block;
    } else if (step->is_underwater) {
        *next = s->underwater;
    } else {
        *next = offset == 0u ? s->top : s->filler;
    }
    return true;
}

typedef enum {
    /* *slot points at the block, *dirty at the flag to raise when it changes (or NULL). */
    PUMPKIN__ROW_OK = 0,
    /* The row is outside the storage. */
    PUMPKIN__ROW_SKIP = 1,
    /* The row is not loaded yet; the walk resumes there later. */
    PUMPKIN__ROW_PAUSE = 2,
} pumpkin__row_status;

typedef pumpkin__row_status (*pumpkin__row_fn)(void *ctx, int32_t y, uint16_t **slot,
                                               bool **dirty);

/* Walks down from surface_y for 0..=max_offset, skipping rows outside the storage and asking step
 * for each row's new state. Returns true if any block changed. */
static inline bool pumpkin__walk_column(pumpkin__column_walk *walk, pumpkin__step_fn step,
                                        void *step_ctx, pumpkin__row_fn row, void *row_ctx) {
    bool changed = false;
    while (!walk->done && walk->offset <= walk->max_offset) {
        int64_t y = (int64_t)walk->surface_y - (int64_t)walk->offset;
        if (y < INT32_MIN) {
            walk->done = true;
            break;
        }
        uint16_t *slot = NULL;
        bool *dirty = NULL;
        pumpkin__row_status status = row(row_ctx, (int32_t)y, &slot, &dirty);
        if (status == PUMPKIN__ROW_PAUSE) return changed;
        if (status == PUMPKIN__ROW_OK) {
            uint16_t next = *slot;
            if (!step(step_ctx, (uint8_t)walk->offset, *slot, &next)) {
                walk->done = true;
                break;
            }
            if (*slot != next) {
                *slot = next;
                if (dirty != NULL) *dirty = true;
                changed = true;
            }
        }
        walk->offset += 1u;
    }
    walk->done = true;
    return changed;
}

typedef struct {
    uint16_t *column;
    size_t len;
    int32_t min_y;
} pumpkin__slice_rows;

static inline pumpkin__row_status pumpkin__slice_row(void *ctx, int32_t y, uint16_t **slot,
                                             bool **dirty) {
    pumpkin__slice_rows *rows = (pumpkin__slice_rows *)ctx;
    int64_t idx = (int64_t)y - (int64_t)rows->min_y;
    if (idx < 0 || (uint64_t)idx >= (uint64_t)rows->len) return PUMPKIN__ROW_SKIP;
    *slot = &rows->column[idx];
    *dirty = NULL;
    return PUMPKIN__ROW_OK;
}

typedef struct {
    pumpkin_section_writer *sections;
    size_t count;
    int32_t min_section_y;
    size_t x;
    size_t z;
} pumpkin__sections_rows;

static inline pumpkin__row_status pumpkin__sections_row(void *ctx, int32_t y, uint16_t **slot,
                                                bool **dirty) {
    pumpkin__sections_rows *rows = (pumpkin__sections_rows *)ctx;
    int64_t idx = (int64_t)pumpkin__div_euclid(y, 16) - (int64_t)rows->min_section_y;
    if (idx < 0 || (uint64_t)idx >= (uint64_t)rows->count) return PUMPKIN__ROW_SKIP;
    pumpkin_section_writer *section = &rows->sections[idx];
    size_t local = (size_t)pumpkin__rem_euclid(y, 16);
    *slot = &section->blocks.states[(local << 8) | (rows->z << 4) | rows->x];
    *dirty = &section->dirty;
    return PUMPKIN__ROW_OK;
}

/* Paints a column slice covering column_min_y..column_min_y + len. Returns true if it changed. */
static inline bool pumpkin_paint_column_slice(uint16_t *column, size_t len, int32_t column_min_y,
                                             int32_t surface_y, int32_t sea_level, double slope,
                                             const pumpkin_column_surface *surface) {
    pumpkin__slice_rows rows;
    rows.column = column;
    rows.len = len;
    rows.min_y = column_min_y;
    pumpkin__column_walk walk = pumpkin__column_walk_new(surface_y, surface->filler_depth);
    pumpkin__surface_step step = pumpkin__surface_step_new(surface, surface_y, sea_level, slope);
    return pumpkin__walk_column(&walk, pumpkin__surface_step_fn, &step, pumpkin__slice_row, &rows);
}

/* Paints every column of contiguous sections starting at min_section_y, with the surface from
 * surface_at(user, x, z, surface_y, slope). heights must be solid terrain heights (noise heights
 * or OCEAN_FLOOR), not WORLD_SURFACE, which includes water. */
static inline void pumpkin_paint_sections_from_heightmap(pumpkin_section_writer *sections,
                                                         size_t count, int32_t min_section_y,
                                                         const pumpkin_heightmap *heights,
                                                         int32_t sea_level,
                                                         pumpkin_surface_fn surface_at,
                                                         void *user) {
    if (count == 0u) return;
    pumpkin__sections_rows rows;
    rows.sections = sections;
    rows.count = count;
    rows.min_section_y = min_section_y;
    for (size_t x = 0; x < 16u; ++x) {
        for (size_t z = 0; z < 16u; ++z) {
            int32_t surface_y = heights->y[(x << 4) | z];
            double slope = pumpkin_heightmap_slope(heights->y, x, z);
            pumpkin_column_surface surface = pumpkin__surface_zero();
            surface_at(user, (uint8_t)x, (uint8_t)z, surface_y, slope, &surface);
            rows.x = x;
            rows.z = z;
            pumpkin__column_walk walk = pumpkin__column_walk_new(surface_y, surface.filler_depth);
            pumpkin__surface_step step =
                pumpkin__surface_step_new(&surface, surface_y, sea_level, slope);
            (void)pumpkin__walk_column(&walk, pumpkin__surface_step_fn, &step,
                                       pumpkin__sections_row, &rows);
        }
    }
}

typedef struct {
    pumpkin_section_writer *section;
    int32_t section_y;
    int32_t min_y;
    size_t x;
    size_t z;
} pumpkin__chunk_rows;

static inline pumpkin__row_status pumpkin__chunk_row(void *ctx, int32_t y, uint16_t **slot,
                                             bool **dirty) {
    pumpkin__chunk_rows *rows = (pumpkin__chunk_rows *)ctx;
    if (y < rows->min_y) return PUMPKIN__ROW_SKIP;
    if (pumpkin__div_euclid(y, 16) != rows->section_y) return PUMPKIN__ROW_PAUSE;
    size_t local = (size_t)pumpkin__rem_euclid(y, 16);
    *slot = &rows->section->blocks.states[(local << 8) | (rows->z << 4) | rows->x];
    *dirty = &rows->section->dirty;
    return PUMPKIN__ROW_OK;
}

typedef bool (*pumpkin__chunk_step_fn)(void *ctx, size_t col, int32_t surface_y, uint8_t offset,
                                       uint16_t current, uint16_t *next);

typedef struct {
    pumpkin__chunk_step_fn fn;
    void *ctx;
    size_t col;
    int32_t surface_y;
} pumpkin__chunk_step_adapter;

static inline bool pumpkin__chunk_step_adapter_fn(void *ctx, uint8_t offset, uint16_t current,
                                                  uint16_t *next) {
    pumpkin__chunk_step_adapter *a = (pumpkin__chunk_step_adapter *)ctx;
    return a->fn(a->ctx, a->col, a->surface_y, offset, current, next);
}

/* Finishes every column walk of the chunk top down with one 8 KiB section buffer: each section
 * is loaded once and flushed only if a block changed. */
static inline void pumpkin__walk_chunk(pumpkin__column_walk walks[256], int32_t min_y,
                                       pumpkin__chunk_step_fn step, void *step_ctx) {
    pumpkin_section_writer section;
    pumpkin__chunk_rows rows;
    rows.section = &section;
    rows.min_y = min_y;
    pumpkin__chunk_step_adapter adapter;
    adapter.fn = step;
    adapter.ctx = step_ctx;
    for (;;) {
        /* The highest section any unfinished column still has to reach. */
        bool have_next = false;
        int32_t next_section = 0;
        for (size_t i = 0; i < 256u; ++i) {
            pumpkin__column_walk *walk = &walks[i];
            if (walk->done || walk->offset > walk->max_offset) continue;
            int64_t y = (int64_t)walk->surface_y - (int64_t)walk->offset;
            if (y < min_y) {
                walk->done = true;
                continue;
            }
            int32_t s = pumpkin__div_euclid((int32_t)y, 16);
            if (!have_next || s > next_section) {
                next_section = s;
                have_next = true;
            }
        }
        if (!have_next) break;

        pumpkin_section_writer_load(&section, next_section);
        rows.section_y = next_section;
        for (size_t i = 0; i < 256u; ++i) {
            if (walks[i].done) continue;
            rows.x = i >> 4;
            rows.z = i & 15u;
            adapter.col = i;
            adapter.surface_y = walks[i].surface_y;
            (void)pumpkin__walk_column(&walks[i], pumpkin__chunk_step_adapter_fn, &adapter,
                                       pumpkin__chunk_row, &rows);
        }
        pumpkin_section_writer_flush_if_dirty(&section, next_section);
    }
}

static inline bool pumpkin__chunk_surface_step_fn(void *ctx, size_t col, int32_t surface_y,
                                                  uint8_t offset, uint16_t current,
                                                  uint16_t *next) {
    (void)surface_y;
    pumpkin__surface_step *steps = (pumpkin__surface_step *)ctx;
    return pumpkin__surface_step_fn(&steps[col], offset, current, next);
}

/* Paints the whole chunk from a heightmap, loading each touched section once and flushing it only
 * if a block changed. Columns outside the world are skipped. Callbacks must not write directly to
 * painted sections through the host. heights must be solid terrain heights (noise heights or
 * OCEAN_FLOOR), not WORLD_SURFACE. */
static inline void pumpkin_apply_surface_from_heightmap(const pumpkin_heightmap *heights,
                                                        int32_t sea_level,
                                                        pumpkin_surface_fn surface_at,
                                                        void *user) {
    uint32_t height = pumpkin_get_height();
    if (height == 0u) return;
    int32_t min_y = pumpkin_get_min_y();
    int32_t max_y = pumpkin__sat_i32((int64_t)min_y + (int64_t)(height - 1u));

    pumpkin_column_surface surfaces[256];
    pumpkin__surface_step steps[256];
    pumpkin__column_walk walks[256];
    for (size_t x = 0; x < 16u; ++x) {
        for (size_t z = 0; z < 16u; ++z) {
            size_t i = (x << 4) | z;
            int32_t surface_y = heights->y[i];
            if (surface_y < min_y || surface_y > max_y) {
                walks[i].done = true;
                continue;
            }
            double slope = pumpkin_heightmap_slope(heights->y, x, z);
            surfaces[i] = pumpkin__surface_zero();
            surface_at(user, (uint8_t)x, (uint8_t)z, surface_y, slope, &surfaces[i]);
            steps[i] = pumpkin__surface_step_new(&surfaces[i], surface_y, sea_level, slope);
            walks[i] = pumpkin__column_walk_new(surface_y, surfaces[i].filler_depth);
        }
    }
    pumpkin__walk_chunk(walks, min_y, pumpkin__chunk_surface_step_fn, steps);
}

/* Layered painting: any per-row rule, for strata bands, slope-deep cliffs or rules that read the
 * block already there. */

/* Sets *out to the state for the row offset blocks below surface_y, given its current state.
 * Returning false stops the walk; set *out = current to keep a row and go on. */
typedef bool (*pumpkin_slice_layer_fn)(void *user, uint8_t offset, uint16_t current,
                                       uint16_t *out);
/* As pumpkin_slice_layer_fn, for column (x, z) whose surface is at surface_y. */
typedef bool (*pumpkin_layer_fn)(void *user, uint8_t x, uint8_t z, int32_t surface_y,
                                 uint8_t offset, uint16_t current, uint16_t *out);

typedef struct {
    pumpkin_slice_layer_fn layer;
    void *user;
} pumpkin__slice_layer_step;

static inline bool pumpkin__slice_layer_step_fn(void *ctx, uint8_t offset, uint16_t current,
                                                uint16_t *next) {
    const pumpkin__slice_layer_step *step = (const pumpkin__slice_layer_step *)ctx;
    return step->layer(step->user, offset, current, next);
}

typedef struct {
    pumpkin_layer_fn layer;
    void *user;
    uint8_t x;
    uint8_t z;
    int32_t surface_y;
} pumpkin__layer_step;

static inline bool pumpkin__layer_step_fn(void *ctx, uint8_t offset, uint16_t current,
                                          uint16_t *next) {
    const pumpkin__layer_step *step = (const pumpkin__layer_step *)ctx;
    return step->layer(step->user, step->x, step->z, step->surface_y, offset, current, next);
}

static inline pumpkin__layer_step pumpkin__layer_step_new(pumpkin_layer_fn layer, void *user,
                                                        size_t i, int32_t surface_y) {
    pumpkin__layer_step step;
    step.layer = layer;
    step.user = user;
    step.x = (uint8_t)(i >> 4);
    step.z = (uint8_t)(i & 15u);
    step.surface_y = surface_y;
    return step;
}

/* Paints a column slice covering column_min_y..column_min_y + len with layer, walking down from
 * surface_y. Rows outside the slice are skipped and the walk ends after offset 255. Returns true
 * if any block changed. */
static inline bool pumpkin_paint_column_slice_with(uint16_t *column, size_t len,
                                                  int32_t column_min_y, int32_t surface_y,
                                                  pumpkin_slice_layer_fn layer, void *user) {
    pumpkin__slice_rows rows;
    rows.column = column;
    rows.len = len;
    rows.min_y = column_min_y;
    pumpkin__slice_layer_step step;
    step.layer = layer;
    step.user = user;
    pumpkin__column_walk walk = pumpkin__column_walk_new(surface_y, UINT8_MAX);
    return pumpkin__walk_column(&walk, pumpkin__slice_layer_step_fn, &step, pumpkin__slice_row,
                                &rows);
}

/* Paints layer down from every heights column of contiguous sections starting at min_section_y. */
static inline void pumpkin_paint_sections_with(pumpkin_section_writer *sections, size_t count,
                                               int32_t min_section_y,
                                               const pumpkin_heightmap *heights,
                                               pumpkin_layer_fn layer, void *user) {
    if (count == 0u) return;
    pumpkin__sections_rows rows;
    rows.sections = sections;
    rows.count = count;
    rows.min_section_y = min_section_y;
    for (size_t i = 0; i < 256u; ++i) {
        int32_t surface_y = heights->y[i];
        pumpkin__layer_step step = pumpkin__layer_step_new(layer, user, i, surface_y);
        rows.x = i >> 4;
        rows.z = i & 15u;
        pumpkin__column_walk walk = pumpkin__column_walk_new(surface_y, UINT8_MAX);
        (void)pumpkin__walk_column(&walk, pumpkin__layer_step_fn, &step, pumpkin__sections_row,
                                   &rows);
    }
}

typedef struct {
    pumpkin_layer_fn layer;
    void *user;
} pumpkin__chunk_layer_ctx;

static inline bool pumpkin__chunk_layer_step_fn(void *ctx, size_t col, int32_t surface_y,
                                                uint8_t offset, uint16_t current, uint16_t *next) {
    pumpkin__chunk_layer_ctx *c = (pumpkin__chunk_layer_ctx *)ctx;
    return c->layer(c->user, (uint8_t)(col >> 4), (uint8_t)(col & 15u), surface_y, offset, current,
                    next);
}

/* Paints layer down from every heights column of the chunk, loading each touched section once and
 * flushing it only if a block changed. Columns outside the world are skipped. Sections are visited
 * top down across all columns, so portable layer callbacks should not depend on cross-column call
 * order or issue direct host block writes to painted sections. */
static inline void pumpkin_apply_layers_from_heightmap(const pumpkin_heightmap *heights,
                                                       pumpkin_layer_fn layer, void *user) {
    uint32_t height = pumpkin_get_height();
    if (height == 0u) return;
    int32_t min_y = pumpkin_get_min_y();
    int32_t max_y = pumpkin__sat_i32((int64_t)min_y + (int64_t)(height - 1u));

    pumpkin__column_walk walks[256];
    for (size_t i = 0; i < 256u; ++i) {
        int32_t surface_y = heights->y[i];
        walks[i] = pumpkin__column_walk_new(surface_y, UINT8_MAX);
        walks[i].done = surface_y < min_y || surface_y > max_y;
    }
    pumpkin__chunk_layer_ctx ctx;
    ctx.layer = layer;
    ctx.user = user;
    pumpkin__walk_chunk(walks, min_y, pumpkin__chunk_layer_step_fn, &ctx);
}

/* Paints one column with a column read and, if anything changed, one column write. Prefer
 * pumpkin_apply_surface_from_heightmap for a whole chunk. */
static inline void pumpkin_apply_column_surface(uint8_t x, uint8_t z, int32_t surface_y,
                                                int32_t sea_level, double slope,
                                                const pumpkin_column_surface *surface) {
    int32_t min_y = pumpkin_get_min_y();
    if (surface_y < min_y) return;
    int32_t band_min = pumpkin__sat_sub(surface_y, (int32_t)surface->filler_depth);
    if (band_min < min_y) band_min = min_y;
    uint16_t column[256];
    size_t requested = (size_t)((int64_t)surface_y - (int64_t)band_min + 1);
    size_t count =
        pumpkin_get_column_blocks(x, z, band_min, surface_y, column, requested);
    if (count == 0) return;
    size_t len = count < requested ? count : requested;
    if (pumpkin_paint_column_slice(column, len, band_min, surface_y, sea_level, slope, surface)) {
        pumpkin_set_column_blocks(x, z, band_min, column, len);
    }
}

/* Bedrock over min_y..min_y + thickness: the bottom layer is solid and each higher layer is
 * placed with linearly falling chance. Pass a per-chunk seeded rng so chunks differ. */
static inline void pumpkin_apply_bedrock_floor(int32_t min_y, uint8_t thickness,
                                               uint16_t bedrock_state,
                                               pumpkin_xoroshiro128 *rng) {
    if (thickness == 0u) return;
    double denom = (double)thickness;
    pumpkin_block_entry layer[256];
    for (uint32_t offset = 0; offset < thickness; ++offset) {
        int32_t y = pumpkin__sat_add(min_y, (int32_t)offset);
        double chance = (double)(thickness - offset) / denom;
        size_t n = 0;
        for (uint32_t x = 0; x < 16u; ++x) {
            for (uint32_t z = 0; z < 16u; ++z) {
                if (offset == 0u || pumpkin_xoroshiro128_next_f64(rng) < chance) {
                    layer[n].x = (uint8_t)x;
                    layer[n].z = (uint8_t)z;
                    layer[n].state_id = bedrock_state;
                    layer[n].y = y;
                    n += 1u;
                }
            }
        }
        if (n != 0u) pumpkin_set_blocks_batch(layer, n);
    }
}

/* Places snow_layer on sky-exposed dry surfaces at or above snow_y and freezes sky-exposed
 * water_state at sea_level - 1 into ice_state when exposed above the snow line. heights must be solid
 * terrain heights (noise heights or OCEAN_FLOOR). */
static inline void pumpkin_apply_snow_and_ice(const pumpkin_heightmap *heights, int32_t sea_level,
                                              int32_t snow_y, uint16_t snow_layer,
                                              uint16_t ice_state, uint16_t water_state) {
    uint32_t height = pumpkin_get_height();
    if (height == 0u) return;
    int32_t min_y = pumpkin_get_min_y();
    int32_t max_y = pumpkin__sat_i32((int64_t)min_y + (int64_t)(height - 1u));
    int32_t water_y = pumpkin__sat_sub(sea_level, 1);
    bool can_freeze = water_y >= snow_y && water_y >= min_y && water_y <= max_y;

    pumpkin_section_writer sea_section;
    bool sea_loaded = false;
    pumpkin_block_entry entries[256];
    size_t n = 0;
    for (uint32_t x = 0; x < 16u; ++x) {
        for (uint32_t z = 0; z < 16u; ++z) {
            int32_t h = heights->y[(x << 4) | z];
            if (h >= snow_y && h >= sea_level && h >= min_y && h < max_y) {
                /* One column scan per candidate; a full heightmap read scans all 256. */
                if (pumpkin_get_top_y_by_kind((uint8_t)x, (uint8_t)z,
                                              PUMPKIN_HEIGHTMAP_WORLD_SURFACE) == h) {
                    entries[n].x = (uint8_t)x;
                    entries[n].z = (uint8_t)z;
                    entries[n].state_id = snow_layer;
                    entries[n].y = pumpkin__sat_add(h, 1);
                    n += 1u;
                }
            } else if (h < water_y && can_freeze) {
                if (!sea_loaded) {
                    pumpkin_section_writer_load(&sea_section, pumpkin__div_euclid(water_y, 16));
                    sea_loaded = true;
                }
                uint8_t local_y = (uint8_t)pumpkin__rem_euclid(water_y, 16);
                if (pumpkin_section_writer_get(&sea_section, (uint8_t)x, local_y, (uint8_t)z) ==
                        water_state &&
                    pumpkin_get_top_y_by_kind((uint8_t)x, (uint8_t)z,
                                              PUMPKIN_HEIGHTMAP_WORLD_SURFACE) == water_y) {
                    entries[n].x = (uint8_t)x;
                    entries[n].z = (uint8_t)z;
                    entries[n].state_id = ice_state;
                    entries[n].y = water_y;
                    n += 1u;
                }
            }
        }
    }
    if (n != 0u) pumpkin_set_blocks_batch(entries, n);
}

/* Padded column grids: per-column values for a chunk plus a pad-wide border, so slopes and
 * neighbour checks see the neighbouring chunks' columns at the chunk edge. The caller owns an
 * array of any element type with PUMPKIN_PADDED_SIDE(pad)^2 entries, laid out [x * side + z] over
 * chunk-local -pad..16 + pad. */

#define PUMPKIN_PADDED_SIDE(pad) (16u + 2u * (uint32_t)(pad))

static inline size_t pumpkin__padded_axis(uint8_t pad, int32_t v) {
    int64_t shifted = (int64_t)v + (int64_t)pad;
    int64_t last = (int64_t)PUMPKIN_PADDED_SIDE(pad) - 1;
    if (shifted < 0) shifted = 0;
    if (shifted > last) shifted = last;
    return (size_t)shifted;
}

/* Array index of chunk-local (x, z), clamped to the sampled range. */
static inline size_t pumpkin_padded_index(uint8_t pad, int32_t x, int32_t z) {
    return pumpkin__padded_axis(pad, x) * PUMPKIN_PADDED_SIDE(pad) + pumpkin__padded_axis(pad, z);
}

typedef void (*pumpkin_padded_visit_fn)(void *user, size_t index, int32_t world_x,
                                        int32_t world_z);

/* Calls visit for every column of chunk (chunk_x, chunk_z) and its pad-wide border, in index
 * order, so it can fill the caller's array. */
static inline void pumpkin_padded_for_each(int32_t chunk_x, int32_t chunk_z, uint8_t pad,
                                           pumpkin_padded_visit_fn visit, void *user) {
    uint32_t side = PUMPKIN_PADDED_SIDE(pad);
    int64_t base_x = (int64_t)pumpkin__sat_mul(chunk_x, 16);
    int64_t base_z = (int64_t)pumpkin__sat_mul(chunk_z, 16);
    int64_t pad64 = (int64_t)pad;
    size_t index = 0;
    for (uint32_t x = 0; x < side; ++x) {
        int32_t wx = pumpkin__sat_i32(base_x + (int64_t)x - pad64);
        for (uint32_t z = 0; z < side; ++z) {
            int32_t wz = pumpkin__sat_i32(base_z + (int64_t)z - pad64);
            visit(user, index++, wx, wz);
        }
    }
}

/* Largest absolute height difference between chunk-local (x, z) and its four direct neighbours in
 * a padded int32 grid. Neighbours outside the sampled range count as the nearest sampled one. */
static inline uint32_t pumpkin_padded_max_step(const int32_t *heights, uint8_t pad, int32_t x,
                                               int32_t z) {
    static const int32_t DX[4] = {1, -1, 0, 0};
    static const int32_t DZ[4] = {0, 0, 1, -1};
    int64_t here = heights[pumpkin_padded_index(pad, x, z)];
    uint32_t step = 0;
    for (size_t k = 0; k < 4u; ++k) {
        int64_t there =
            heights[pumpkin_padded_index(pad, pumpkin__sat_add(x, DX[k]), pumpkin__sat_add(z, DZ[k]))];
        int64_t diff = here > there ? here - there : there - here;
        if ((uint32_t)diff > step) step = (uint32_t)diff;
    }
    return step;
}

/* Copies the chunk's own 256 columns of a padded int32 grid into *out. */
static inline void pumpkin_padded_center(const int32_t *heights, uint8_t pad,
                                         pumpkin_heightmap *out) {
    for (size_t i = 0; i < 256u; ++i) {
        out->y[i] = heights[pumpkin_padded_index(pad, (int32_t)(i >> 4), (int32_t)(i & 15u))];
    }
}

/* Biome blending with a separable tent kernel w(d) = radius + 1 - |d|. */

/* 256 values indexed x * 16 + z. */
typedef struct {
    double value[256];
} pumpkin_column_values;

typedef double (*pumpkin_sample_2d_fn)(void *user, int32_t world_x, int32_t world_z);

static inline double pumpkin__kernel_weight(uint32_t radius, uint32_t index) {
    uint32_t dist = index > radius ? index - radius : radius - index;
    return (double)(radius + 1u - dist);
}

static inline double pumpkin__kernel_weight_sum(uint8_t radius) {
    double rp1 = (double)radius + 1.0;
    return rp1 * rp1;
}

/* Number of coordinates in start, start + 1, ... up to len of them, saturating at INT32_MAX. */
/* Blends chunk (chunk_x, chunk_z) into out, calling sample once per column of the
 * (16 + 2 * radius)^2 padded area. False when radius > PUMPKIN_BLEND_MAX_RADIUS. */
static inline bool pumpkin_blend_grid(int32_t chunk_x, int32_t chunk_z, uint8_t radius,
                                     pumpkin_sample_2d_fn sample, void *user,
                                     pumpkin_column_values *out) {
    int32_t base_x = pumpkin__sat_mul(chunk_x, 16);
    int32_t base_z = pumpkin__sat_mul(chunk_z, 16);
    if (radius == 0u) {
        for (int64_t x = 0; x < 16; ++x) {
            int32_t wx = pumpkin__sat_i32((int64_t)base_x + x);
            for (int64_t z = 0; z < 16; ++z) {
                int32_t wz = pumpkin__sat_i32((int64_t)base_z + z);
                out->value[(size_t)x * 16u + (size_t)z] = sample(user, wx, wz);
            }
        }
        return true;
    }
    if (radius > (PUMPKIN_BLEND_MAX_RADIUS)) return false;

    enum { PUMPKIN__MAX_SPAN = 16 + 2 * (PUMPKIN_BLEND_MAX_RADIUS) };
    uint32_t r = radius;
    uint32_t diameter = 2u * r + 1u;
    uint32_t span = 16u + 2u * r;
    double weight_sum = pumpkin__kernel_weight_sum(radius);

    double padded[PUMPKIN__MAX_SPAN * PUMPKIN__MAX_SPAN];
    for (uint32_t px = 0; px < span; ++px) {
        int32_t wx = pumpkin__sat_i32((int64_t)base_x + (int64_t)px - (int64_t)r);
        for (uint32_t pz = 0; pz < span; ++pz) {
            int32_t wz = pumpkin__sat_i32((int64_t)base_z + (int64_t)pz - (int64_t)r);
            padded[px * span + pz] = sample(user, wx, wz);
        }
    }

    double horiz[16 * PUMPKIN__MAX_SPAN];
    for (uint32_t x = 0; x < 16u; ++x) {
        for (uint32_t pz = 0; pz < span; ++pz) {
            double acc = 0.0;
            for (uint32_t k = 0; k < diameter; ++k) {
                acc += padded[(x + k) * span + pz] * pumpkin__kernel_weight(r, k);
            }
            horiz[x * span + pz] = acc / weight_sum;
        }
    }

    for (uint32_t x = 0; x < 16u; ++x) {
        for (uint32_t z = 0; z < 16u; ++z) {
            double acc = 0.0;
            for (uint32_t k = 0; k < diameter; ++k) {
                acc += horiz[x * span + (z + k)] * pumpkin__kernel_weight(r, k);
            }
            out->value[x * 16u + z] = acc / weight_sum;
        }
    }
    return true;
}

/* The pumpkin_blend_grid value at one world column, bit for bit, for any radius.
 * Bit-identical parity with pumpkin_blend_grid requires sample to return the same value for a
 * given coordinate regardless of call order or count. */
static inline double pumpkin_blend_value_at(int32_t world_x, int32_t world_z, uint8_t radius,
                                            pumpkin_sample_2d_fn sample, void *user) {
    if (radius == 0u) return sample(user, world_x, world_z);
    uint32_t r = radius;
    uint32_t diameter = 2u * r + 1u;
    double weight_sum = pumpkin__kernel_weight_sum(radius);

    /* Same reduction order as pumpkin_blend_grid: X first, then Z. */
    double total = 0.0;
    for (uint32_t kz = 0; kz < diameter; ++kz) {
        int32_t wz = pumpkin__sat_i32((int64_t)world_z + (int64_t)kz - (int64_t)r);
        double row = 0.0;
        for (uint32_t kx = 0; kx < diameter; ++kx) {
            int32_t wx = pumpkin__sat_i32((int64_t)world_x + (int64_t)kx - (int64_t)r);
            row += sample(user, wx, wz) * pumpkin__kernel_weight(r, kx);
        }
        total += (row / weight_sum) * pumpkin__kernel_weight(r, kz);
    }
    return total / weight_sum;
}

static inline bool pumpkin_blend_heights_3x3(int32_t chunk_x, int32_t chunk_z,
                                            pumpkin_sample_2d_fn sample, void *user,
                                            pumpkin_column_values *out) {
    return pumpkin_blend_grid(chunk_x, chunk_z, 1u, sample, user, out);
}

static inline bool pumpkin_blend_heights_5x5(int32_t chunk_x, int32_t chunk_z,
                                            pumpkin_sample_2d_fn sample, void *user,
                                            pumpkin_column_values *out) {
    return pumpkin_blend_grid(chunk_x, chunk_z, 2u, sample, user, out);
}

/* Chunk-border-consistent feature scatter. */

typedef struct {
    int32_t x;
    int32_t z;
} pumpkin_point2i;

static inline uint64_t pumpkin__mix_salt(uint64_t world_seed, uint64_t salt) {
    return world_seed ^ pumpkin_splitmix64_mix(salt);
}

typedef struct {
    int64_t x;
    int64_t z;
} pumpkin__point2i64;

static inline pumpkin__point2i64 pumpkin__cell_point(uint64_t seed, int32_t cell_x, int32_t cell_z,
                                                     int32_t cell_size) {
    uint64_t h1 = pumpkin_pos_hash_2d(seed, cell_x, cell_z);
    uint64_t h2 =
        pumpkin_pos_hash_2d(pumpkin__mix_salt(seed, UINT64_C(0x517CC1B727220A95)), cell_x, cell_z);
    int32_t ox = pumpkin__f64_to_i32(PUMPKIN_FLOOR(pumpkin_hash_to_unit_f64(h1) * (double)cell_size));
    int32_t oz = pumpkin__f64_to_i32(PUMPKIN_FLOOR(pumpkin_hash_to_unit_f64(h2) * (double)cell_size));
    if (ox < 0) ox = 0;
    if (ox > cell_size - 1) ox = cell_size - 1;
    if (oz < 0) oz = 0;
    if (oz > cell_size - 1) oz = cell_size - 1;
    pumpkin__point2i64 p;
    p.x = (int64_t)cell_x * (int64_t)cell_size + (int64_t)ox;
    p.z = (int64_t)cell_z * (int64_t)cell_size + (int64_t)oz;
    return p;
}

/* One jittered point per cell_size x cell_size world cell, for every cell whose point lands in
 * the chunk's square bounds grown by block_radius. Writes at most cap points and returns the
 * total count. Adjacent chunks agree on every cell. */
static inline size_t pumpkin_jittered_grid_in_radius(uint64_t world_seed, int32_t chunk_x,
                                                     int32_t chunk_z, int32_t cell_size,
                                                     int32_t block_radius, uint64_t salt,
                                                     pumpkin_point2i *out, size_t cap) {
    if (cell_size <= 0 || block_radius < 0) return 0u;
    int32_t min_x = pumpkin__sat_sub(pumpkin__sat_mul(chunk_x, 16), block_radius);
    int32_t min_z = pumpkin__sat_sub(pumpkin__sat_mul(chunk_z, 16), block_radius);
    int32_t max_x =
        pumpkin__sat_add(pumpkin__sat_add(pumpkin__sat_mul(chunk_x, 16), 15), block_radius);
    int32_t max_z =
        pumpkin__sat_add(pumpkin__sat_add(pumpkin__sat_mul(chunk_z, 16), 15), block_radius);
    int64_t cell_min_x = pumpkin__div_euclid(min_x, cell_size);
    int64_t cell_max_x = pumpkin__div_euclid(max_x, cell_size);
    int64_t cell_min_z = pumpkin__div_euclid(min_z, cell_size);
    int64_t cell_max_z = pumpkin__div_euclid(max_z, cell_size);

    uint64_t seed = pumpkin__mix_salt(world_seed, salt);
    size_t count = 0;
    for (int64_t cx = cell_min_x; cx <= cell_max_x; ++cx) {
        for (int64_t cz = cell_min_z; cz <= cell_max_z; ++cz) {
            pumpkin__point2i64 p = pumpkin__cell_point(seed, (int32_t)cx, (int32_t)cz, cell_size);
            if (p.x >= min_x && p.x <= max_x && p.z >= min_z && p.z <= max_z) {
                if (count < cap) {
                    out[count].x = (int32_t)p.x;
                    out[count].z = (int32_t)p.z;
                }
                count += 1u;
            }
        }
    }
    return count;
}

static inline size_t pumpkin_jittered_grid_in_chunk(uint64_t world_seed, int32_t chunk_x,
                                                    int32_t chunk_z, int32_t cell_size,
                                                    uint64_t salt, pumpkin_point2i *out,
                                                    size_t cap) {
    return pumpkin_jittered_grid_in_radius(world_seed, chunk_x, chunk_z, cell_size, 0, salt, out,
                                           cap);
}

/* Approximate Poisson-disk points inside the chunk, at least min_dist apart across chunk
 * borders and independent of generation order. Writes at most cap points and returns the total
 * count. */
static inline size_t pumpkin_poisson_disk_2d(uint64_t world_seed, int32_t chunk_x,
                                             int32_t chunk_z, double min_dist, uint64_t salt,
                                             pumpkin_point2i *out, size_t cap) {
    if (!pumpkin_isfinite(min_dist) || min_dist <= 0.0) return 0u;
    double raw_cell = PUMPKIN_FLOOR(min_dist / 1.4142135623730951);
    if (raw_cell > 2147483647.0) return 0u;
    int32_t cell_size = pumpkin__f64_to_i32(raw_cell < 1.0 ? 1.0 : raw_cell);
    double min_dist_sq = min_dist * min_dist;
    int32_t neighbor_radius = pumpkin__f64_to_i32(pumpkin__ceil(min_dist / (double)cell_size));

    int32_t min_x = pumpkin__sat_mul(chunk_x, 16);
    int32_t min_z = pumpkin__sat_mul(chunk_z, 16);
    int32_t max_x = pumpkin__sat_add(min_x, 15);
    int32_t max_z = pumpkin__sat_add(min_z, 15);
    int64_t cell_min_x = pumpkin__div_euclid(min_x, cell_size);
    int64_t cell_max_x = pumpkin__div_euclid(max_x, cell_size);
    int64_t cell_min_z = pumpkin__div_euclid(min_z, cell_size);
    int64_t cell_max_z = pumpkin__div_euclid(max_z, cell_size);

    uint64_t seed = pumpkin__mix_salt(world_seed, salt);
    uint64_t priority_seed = pumpkin__mix_salt(seed, UINT64_C(0x9E3779B97F4A7C15));
    size_t count = 0;
    for (int64_t cx64 = cell_min_x; cx64 <= cell_max_x; ++cx64) {
        for (int64_t cz64 = cell_min_z; cz64 <= cell_max_z; ++cz64) {
            int32_t cx = (int32_t)cx64;
            int32_t cz = (int32_t)cz64;
            pumpkin__point2i64 p = pumpkin__cell_point(seed, cx, cz, cell_size);
            if (p.x < min_x || p.x > max_x || p.z < min_z || p.z > max_z) continue;
            uint64_t my_priority = pumpkin_pos_hash_2d(priority_seed, cx, cz);
            bool blocked = false;
            int64_t nx_lo = pumpkin__sat_sub(cx, neighbor_radius);
            int64_t nx_hi = pumpkin__sat_add(cx, neighbor_radius);
            int64_t nz_lo = pumpkin__sat_sub(cz, neighbor_radius);
            int64_t nz_hi = pumpkin__sat_add(cz, neighbor_radius);
            for (int64_t nx64 = nx_lo; nx64 <= nx_hi && !blocked; ++nx64) {
                for (int64_t nz64 = nz_lo; nz64 <= nz_hi; ++nz64) {
                    int32_t nx = (int32_t)nx64;
                    int32_t nz = (int32_t)nz64;
                    if (nx == cx && nz == cz) continue;
                    uint64_t other_priority = pumpkin_pos_hash_2d(priority_seed, nx, nz);
                    bool other_wins = other_priority > my_priority ||
                                     (other_priority == my_priority &&
                                      (nx > cx || (nx == cx && nz > cz)));
                    if (!other_wins) continue;
                    pumpkin__point2i64 o = pumpkin__cell_point(seed, nx, nz, cell_size);
                    double dx = (double)(p.x - o.x);
                    double dz = (double)(p.z - o.z);
                    if (dx * dx + dz * dz < min_dist_sq) {
                        blocked = true;
                        break;
                    }
                }
            }
            if (!blocked) {
                if (count < cap) {
                    out[count].x = (int32_t)p.x;
                    out[count].z = (int32_t)p.z;
                }
                count += 1u;
            }
        }
    }
    return count;
}

typedef void (*pumpkin_surface_candidate_fn)(void *user, int32_t world_x, int32_t top_y,
                                             int32_t world_z);

/* Calls f(user, world_x, top_y, world_z) for each point inside the current chunk whose column
 * has a block matching kind. top_y is that block; place a feature on it at top_y + 1. */
static inline void pumpkin_for_each_surface_candidate(pumpkin_heightmap_kind kind,
                                                      const pumpkin_point2i *points,
                                                      size_t count,
                                                      pumpkin_surface_candidate_fn f,
                                                      void *user) {
    int32_t base_x = pumpkin__sat_mul(pumpkin_get_x(), 16);
    int32_t base_z = pumpkin__sat_mul(pumpkin_get_z(), 16);
    int32_t min_y = pumpkin_get_min_y();
    for (size_t i = 0; i < count; ++i) {
        int32_t lx = pumpkin__sat_sub(points[i].x, base_x);
        int32_t lz = pumpkin__sat_sub(points[i].z, base_z);
        if (lx < 0 || lx >= 16 || lz < 0 || lz >= 16) continue;
        /* One column scan per point; a full heightmap read scans all 256. */
        int32_t top_y = pumpkin_get_top_y_by_kind((uint8_t)lx, (uint8_t)lz, kind);
        if (top_y >= min_y) f(user, points[i].x, top_y, points[i].z);
    }
}

/* Shape stamping. Coordinates are relative to the center chunk origin, y is world Y. */

typedef enum {
    /* dx and dz in 0..15. */
    PUMPKIN_STAMP_CENTER = 0,
    /* dx and dz in -16..31, the 3x3 neighbor window of the features phase. */
    PUMPKIN_STAMP_NEIGHBORS = 1,
} pumpkin_stamp_window;

typedef struct {
    pumpkin_neighbor_block_entry *entries;
    size_t cap;
    size_t len;
    /* Placements refused because entries was full. Flush between stamps to avoid it. */
    size_t overflow;
    pumpkin_stamp_window window;
    int32_t min_y;
    int32_t max_y;
} pumpkin_stamp_builder;

/* DimensionType.MIN_Y / MAX_Y: no dimension extends past these. */
#define PUMPKIN_DIMENSION_MIN_Y (-2032)
#define PUMPKIN_DIMENSION_MAX_Y 2031

/* Bounding box padding factor over |amplitude| for noise-displaced boulders. */
#define PUMPKIN_NOISE_BOUND_PADDING 1.1

/* Queues into entries[0..cap). Y is bounded only by the dimension limits; prefer
 * pumpkin_stamp_builder_init_for_chunk, since a very tall shape over thousands of rows can
 * exhaust the phase fuel budget. */
static inline void pumpkin_stamp_builder_init(pumpkin_stamp_builder *b,
                                              pumpkin_neighbor_block_entry *entries, size_t cap,
                                              pumpkin_stamp_window window) {
    b->entries = entries;
    b->cap = cap;
    b->len = 0u;
    b->overflow = 0u;
    b->window = window;
    b->min_y = PUMPKIN_DIMENSION_MIN_Y;
    b->max_y = PUMPKIN_DIMENSION_MAX_Y;
}

static inline void pumpkin_stamp_builder_set_y_bounds(pumpkin_stamp_builder *b, int32_t min_y,
                                                      int32_t max_y) {
    b->min_y = min_y;
    b->max_y = max_y;
}

/* Like pumpkin_stamp_builder_init, with Y bounded to the current chunk. */
static inline void pumpkin_stamp_builder_init_for_chunk(pumpkin_stamp_builder *b,
                                                        pumpkin_neighbor_block_entry *entries,
                                                        size_t cap,
                                                        pumpkin_stamp_window window) {
    pumpkin_stamp_builder_init(b, entries, cap, window);
    uint32_t height = pumpkin_get_height();
    if (height == 0u) {
        pumpkin_stamp_builder_set_y_bounds(b, 0, -1);
    } else {
        int32_t min_y = pumpkin_get_min_y();
        int32_t max_y = pumpkin__sat_i32((int64_t)min_y + (int64_t)(height - 1u));
        pumpkin_stamp_builder_set_y_bounds(b, min_y, max_y);
    }
}

static inline void pumpkin_stamp_builder_bounds(const pumpkin_stamp_builder *b, int32_t *min_xz,
                                                int32_t *max_xz) {
    bool neighbors = b->window == PUMPKIN_STAMP_NEIGHBORS;
    *min_xz = neighbors ? -16 : 0;
    *max_xz = neighbors ? 31 : 15;
}

/* Queues one block inside the XZ window and Y bounds. Returns true if queued. */
static inline bool pumpkin_stamp_builder_set(pumpkin_stamp_builder *b, int32_t dx, int32_t y,
                                            int32_t dz, uint16_t state_id) {
    int32_t lo;
    int32_t hi;
    pumpkin_stamp_builder_bounds(b, &lo, &hi);
    if (dx < lo || dx > hi || dz < lo || dz > hi || y < b->min_y || y > b->max_y) return false;
    if (b->len >= b->cap) {
        b->overflow += 1u;
        return false;
    }
    pumpkin_neighbor_block_entry *e = &b->entries[b->len++];
    e->dx = (int8_t)dx;
    e->dz = (int8_t)dz;
    e->state_id = state_id;
    e->y = y;
    return true;
}

typedef double (*pumpkin_sdf_fn)(void *user, pumpkin_vec3 p);
/* Whether (dx, y, dz) may be overwritten. NULL allows every block. */
typedef bool (*pumpkin_replace_fn)(void *user, int32_t dx, int32_t y, int32_t dz);
typedef double (*pumpkin_noise_3d_fn)(void *user, double x, double y, double z);

/* Sets *out to the state for (dx, y, dz); returning false leaves the block alone. */
typedef bool (*pumpkin_state_fn)(void *user, int32_t dx, int32_t y, int32_t dz, uint16_t *out);

/* Stamps every block in min..max whose center (dx + 0.5, y + 0.5, dz + 0.5) has sdf <= 0, with
 * the state state_at picks for it. For shapes made of several blocks, such as mossy tops, ore
 * veins or striped rock. */
static inline void pumpkin_stamp_sdf_with(pumpkin_stamp_builder *b, pumpkin_vec3 min,
                                          pumpkin_vec3 max, pumpkin_sdf_fn sdf, void *sdf_user,
                                          pumpkin_state_fn state_at, void *state_user) {
    if (!pumpkin__vec3_isfinite(min) || !pumpkin__vec3_isfinite(max)) return;
    int32_t lo;
    int32_t hi;
    pumpkin_stamp_builder_bounds(b, &lo, &hi);
    int32_t x0 = pumpkin__f64_to_i32(pumpkin__ceil(pumpkin_fmin(min.x, max.x) - 0.5));
    int32_t x1 = pumpkin__f64_to_i32(PUMPKIN_FLOOR(pumpkin_fmax(min.x, max.x) - 0.5));
    int32_t y0 = pumpkin__f64_to_i32(pumpkin__ceil(pumpkin_fmin(min.y, max.y) - 0.5));
    int32_t y1 = pumpkin__f64_to_i32(PUMPKIN_FLOOR(pumpkin_fmax(min.y, max.y) - 0.5));
    int32_t z0 = pumpkin__f64_to_i32(pumpkin__ceil(pumpkin_fmin(min.z, max.z) - 0.5));
    int32_t z1 = pumpkin__f64_to_i32(PUMPKIN_FLOOR(pumpkin_fmax(min.z, max.z) - 0.5));
    if (x0 < lo) x0 = lo;
    if (x1 > hi) x1 = hi;
    if (y0 < b->min_y) y0 = b->min_y;
    if (y1 > b->max_y) y1 = b->max_y;
    if (z0 < lo) z0 = lo;
    if (z1 > hi) z1 = hi;
    if (x0 > x1 || y0 > y1 || z0 > z1) return;

    for (int64_t y = y0; y <= y1; ++y) {
        for (int64_t z = z0; z <= z1; ++z) {
            for (int64_t x = x0; x <= x1; ++x) {
                pumpkin_vec3 p;
                p.x = (double)x + 0.5;
                p.y = (double)y + 0.5;
                p.z = (double)z + 0.5;
                uint16_t state;
                if (sdf(sdf_user, p) <= 0.0 &&
                    state_at(state_user, (int32_t)x, (int32_t)y, (int32_t)z, &state)) {
                    (void)pumpkin_stamp_builder_set(b, (int32_t)x, (int32_t)y, (int32_t)z, state);
                }
            }
        }
    }
}

typedef struct {
    uint16_t state_id;
    pumpkin_replace_fn replace;
    void *replace_user;
} pumpkin__replace_state;

static inline bool pumpkin__replace_state_fn(void *user, int32_t dx, int32_t y, int32_t dz,
                                             uint16_t *out) {
    const pumpkin__replace_state *r = (const pumpkin__replace_state *)user;
    if (r->replace != NULL && !r->replace(r->replace_user, dx, y, dz)) return false;
    *out = r->state_id;
    return true;
}

/* Places state_id at every block in min..max whose center (dx + 0.5, y + 0.5, dz + 0.5) has
 * sdf <= 0 and that replace allows. */
static inline void pumpkin_stamp_sdf(pumpkin_stamp_builder *b, pumpkin_vec3 min, pumpkin_vec3 max,
                                     uint16_t state_id, pumpkin_sdf_fn sdf, void *sdf_user,
                                     pumpkin_replace_fn replace, void *replace_user) {
    pumpkin__replace_state r;
    r.state_id = state_id;
    r.replace = replace;
    r.replace_user = replace_user;
    pumpkin_stamp_sdf_with(b, min, max, sdf, sdf_user, pumpkin__replace_state_fn, &r);
}

typedef struct {
    pumpkin_vec3 center;
    pumpkin_vec3 radii;
} pumpkin__ellipsoid;

static inline double pumpkin__ellipsoid_sdf(void *user, pumpkin_vec3 p) {
    const pumpkin__ellipsoid *e = (const pumpkin__ellipsoid *)user;
    return pumpkin_sd_ellipsoid(pumpkin_vec3_sub(p, e->center), e->radii);
}

static inline void pumpkin_stamp_ellipsoid(pumpkin_stamp_builder *b, pumpkin_vec3 center,
                                           double rx, double ry, double rz, uint16_t state_id,
                                           pumpkin_replace_fn replace, void *replace_user) {
    if (!pumpkin__vec3_isfinite(center) || !pumpkin_isfinite(rx) || !pumpkin_isfinite(ry) ||
        !pumpkin_isfinite(rz) || rx <= 0.0 || ry <= 0.0 || rz <= 0.0) {
        return;
    }
    pumpkin__ellipsoid e;
    e.center = center;
    e.radii.x = rx;
    e.radii.y = ry;
    e.radii.z = rz;
    pumpkin_vec3 min = {center.x - rx, center.y - ry, center.z - rz};
    pumpkin_vec3 max = {center.x + rx, center.y + ry, center.z + rz};
    pumpkin_stamp_sdf(b, min, max, state_id, pumpkin__ellipsoid_sdf, &e, replace, replace_user);
}

typedef struct {
    pumpkin_vec3 p0;
    pumpkin_vec3 p1;
    double radius;
} pumpkin__capsule;

static inline double pumpkin__capsule_sdf(void *user, pumpkin_vec3 p) {
    const pumpkin__capsule *c = (const pumpkin__capsule *)user;
    return pumpkin_sd_capsule(p, c->p0, c->p1, c->radius);
}

static inline void pumpkin_stamp_capsule(pumpkin_stamp_builder *b, pumpkin_vec3 p0,
                                         pumpkin_vec3 p1, double radius, uint16_t state_id,
                                         pumpkin_replace_fn replace, void *replace_user) {
    if (!pumpkin__vec3_isfinite(p0) || !pumpkin__vec3_isfinite(p1) ||
        !pumpkin_isfinite(radius) || radius <= 0.0) {
        return;
    }
    pumpkin__capsule c;
    c.p0 = p0;
    c.p1 = p1;
    c.radius = radius;
    pumpkin_vec3 min = {pumpkin_fmin(p0.x, p1.x) - radius, pumpkin_fmin(p0.y, p1.y) - radius,
                        pumpkin_fmin(p0.z, p1.z) - radius};
    pumpkin_vec3 max = {pumpkin_fmax(p0.x, p1.x) + radius, pumpkin_fmax(p0.y, p1.y) + radius,
                        pumpkin_fmax(p0.z, p1.z) + radius};
    pumpkin_stamp_sdf(b, min, max, state_id, pumpkin__capsule_sdf, &c, replace, replace_user);
}

typedef struct {
    pumpkin_vec3 center;
    double radius;
    double frequency;
    double amplitude;
    pumpkin_noise_3d_fn noise;
    void *noise_user;
} pumpkin__boulder;

static inline double pumpkin__boulder_sdf(void *user, pumpkin_vec3 p) {
    const pumpkin__boulder *bd = (const pumpkin__boulder *)user;
    double disp = bd->noise(bd->noise_user, p.x * bd->frequency, p.y * bd->frequency,
                            p.z * bd->frequency) *
                  bd->amplitude;
    return pumpkin_sd_sphere(pumpkin_vec3_sub(p, bd->center), bd->radius) + disp;
}

/* Sphere of radius at center, displaced by noise(x * frequency, ...) * amplitude. Assumes the
 * noise stays roughly within [-1, 1]; values beyond +-1.1 get clipped flat at the bounds.
 * noise is sampled in chunk-relative coordinates, so use PUMPKIN_STAMP_NEIGHBORS in the features
 * phase to avoid seams across chunk borders. */
static inline void pumpkin_stamp_noisy_boulder(pumpkin_stamp_builder *b, pumpkin_vec3 center,
                                               double radius, pumpkin_noise_3d_fn noise,
                                               void *noise_user, double frequency,
                                               double amplitude, uint16_t state_id,
                                               pumpkin_replace_fn replace, void *replace_user) {
    if (!pumpkin__vec3_isfinite(center) || !pumpkin_isfinite(radius) || radius <= 0.0 ||
        !pumpkin_isfinite(frequency) || !pumpkin_isfinite(amplitude)) {
        return;
    }
    pumpkin__boulder bd;
    bd.center = center;
    bd.radius = radius;
    bd.frequency = frequency;
    bd.amplitude = amplitude;
    bd.noise = noise;
    bd.noise_user = noise_user;
    double extent = radius + PUMPKIN_FABS(amplitude) * PUMPKIN_NOISE_BOUND_PADDING;
    pumpkin_vec3 min = {center.x - extent, center.y - extent, center.z - extent};
    pumpkin_vec3 max = {center.x + extent, center.y + extent, center.z + extent};
    pumpkin_stamp_sdf(b, min, max, state_id, pumpkin__boulder_sdf, &bd, replace, replace_user);
}

/* Writes the queued blocks and empties the queue. Without neighbor access, a
 * PUMPKIN_STAMP_NEIGHBORS builder writes only the center chunk's blocks and logs that neighbor
 * blocks were dropped. */
static inline void pumpkin_stamp_builder_flush(pumpkin_stamp_builder *b) {
    if (b->len == 0u) return;
    if (b->window == PUMPKIN_STAMP_NEIGHBORS && pumpkin_has_neighbor_access()) {
        pumpkin_set_neighbor_blocks_batch(b->entries, b->len);
        b->len = 0u;
        return;
    }
    pumpkin_block_entry batch[256];
    size_t n = 0;
    size_t dropped = 0;
    for (size_t i = 0; i < b->len; ++i) {
        const pumpkin_neighbor_block_entry *e = &b->entries[i];
        if (e->dx < 0 || e->dx > 15 || e->dz < 0 || e->dz > 15) {
            dropped += 1u;
            continue;
        }
        batch[n].x = (uint8_t)e->dx;
        batch[n].z = (uint8_t)e->dz;
        batch[n].state_id = e->state_id;
        batch[n].y = e->y;
        if (++n == 256u) {
            pumpkin_set_blocks_batch(batch, n);
            n = 0;
        }
    }
    if (n != 0u) pumpkin_set_blocks_batch(batch, n);
    if (dropped != 0u) {
        static const char MSG[] =
            "stamp flush dropped neighbor blocks because host neighbor access is unavailable";
        pumpkin_log(PUMPKIN_LOG_DEBUG, MSG, sizeof(MSG) - 1u);
    }
    b->len = 0u;
}

#ifdef __cplusplus
}
#endif

#if defined(__clang__)
#pragma STDC FP_CONTRACT DEFAULT
#endif

#endif
