/*
 * Prints pumpkin_worldgen_helpers.h results as "name hex-bits" lines over a fixed input set.
 * The pumpkin-worldgen-api example `helpers_header_parity` prints the same lines from Rust, and
 * .github/scripts/worldgen_header_parity.sh diffs the two for native and wasm32 builds. Only
 * helpers that never call the host are covered, so the wasm32 module has no imports.
 */
#include "pumpkin_worldgen_helpers.h"

#if defined(__clang__)
#pragma STDC FP_CONTRACT OFF
#endif

#include "driver.h"

#define SAMPLES 300u
#define MIN_Y (-64)
#define SEA_LEVEL 63
#define MIN_SECTION (-4)
#define SECTIONS 24u

#define FNV_OFFSET UINT64_C(0xCBF29CE484222325)
#define FNV_PRIME UINT64_C(0x00000100000001B3)

static pumpkin_section_writer sections[SECTIONS];
static pumpkin_point2i points[8192];
static pumpkin_neighbor_block_entry stamp_entries[1u << 16];

static void fnv(uint64_t *hash, uint64_t value) {
    *hash ^= value;
    *hash *= FNV_PRIME;
}

static uint64_t hash_sections(void) {
    uint64_t hash = FNV_OFFSET;
    for (size_t k = 0; k < SECTIONS; ++k) {
        for (size_t i = 0; i < PUMPKIN_SECTION_VOLUME; ++i) {
            fnv(&hash, sections[k].blocks.states[i]);
        }
        fnv(&hash, sections[k].dirty ? 1u : 0u);
    }
    return hash;
}

static uint64_t hash_points(size_t count) {
    uint64_t hash = FNV_OFFSET;
    for (size_t i = 0; i < count; ++i) {
        fnv(&hash, (uint32_t)points[i].x);
        fnv(&hash, (uint32_t)points[i].z);
    }
    return hash;
}

static int32_t chunk_coord(uint64_t s) {
    return (int32_t)((s >> 8) % 2001u) - 1000;
}

static void painted_surface(void *user, uint8_t x8, uint8_t z8, int32_t surface_y, double slope,
                            pumpkin_column_surface *out) {
    uint32_t i = *(const uint32_t *)user;
    uint32_t x = x8;
    uint32_t z = z8;
    (void)surface_y;
    (void)slope;
    out->top = (uint16_t)(10u + x % 3u);
    out->filler = 20u;
    out->filler_depth = (uint8_t)((x + z + i) % 6u);
    out->underwater = 30u;
    out->has_cliff = (x + z) % 2u == 0u;
    out->cliff_block = 40u;
    out->slope_threshold = (double)((x * 7u + z * 13u + i) % 200u);
    out->has_replaceable = i % 3u != 0u;
    out->replaceable = 1u;
}

static bool section_layer(void *user, uint8_t x8, uint8_t z8, int32_t surface_y, uint8_t offset,
                          uint16_t current, uint16_t *out) {
    uint32_t i = *(const uint32_t *)user;
    if ((uint32_t)offset > ((uint32_t)x8 + (uint32_t)z8 + i) % 20u) return false;
    if (current == 2u) {
        *out = current;
    } else {
        *out = (uint16_t)(50 + pumpkin__rem_euclid(surface_y - (int32_t)offset, 5));
    }
    return true;
}

static bool slice_layer(void *user, uint8_t offset, uint16_t current, uint16_t *out) {
    uint32_t i = *(const uint32_t *)user;
    if ((uint32_t)offset > i % 30u || current == 7u) return false;
    *out = current == 0u ? 0u : (uint16_t)(100u + offset % 3u + i % 2u);
    return true;
}

static bool stamp_state(void *user, int32_t x, int32_t y, int32_t z, uint16_t *out) {
    (void)user;
    if (pumpkin__rem_euclid(x + y + z, 3) == 0) return false;
    *out = (uint16_t)(10 + pumpkin__rem_euclid(y, 4));
    return true;
}

static int32_t padded_values[PUMPKIN_PADDED_SIDE(4) * PUMPKIN_PADDED_SIDE(4)];

static void padded_sample(void *user, size_t index, int32_t wx, int32_t wz) {
    uint64_t s = *(const uint64_t *)user;
    padded_values[index] = (int32_t)(pumpkin_pos_hash_2d(s, wx, wz) % 200u) - 100;
}

static double blend_sample(void *user, int32_t wx, int32_t wz) {
    uint64_t s = *(const uint64_t *)user;
    return pumpkin_hash_to_unit_f64(pumpkin_pos_hash_2d(s, wx, wz)) * 100.0 - 50.0;
}

typedef struct {
    pumpkin_vec3 center;
    double radius;
} sphere;

static double sphere_sdf(void *user, pumpkin_vec3 p) {
    const sphere *sp = (const sphere *)user;
    pumpkin_vec3 d = pumpkin_vec3_sub(p, sp->center);
    return pumpkin_vec3_dot(d, d) - sp->radius * sp->radius;
}

static bool stamp_replace(void *user, int32_t x, int32_t y, int32_t z) {
    (void)user;
    return pumpkin__rem_euclid(x + y + z, 3) != 0;
}

static void terrain_case(pumpkin_xoroshiro128 *rng, uint32_t i) {
    pumpkin_heightmap heights;
    for (size_t k = 0; k < 256u; ++k) {
        heights.y[k] = (int32_t)(pumpkin_xoroshiro128_next_u64(rng) % 400u) - 100;
    }
    bool has_bedrock = i % 2u == 0u;
    uint64_t any_hash = FNV_OFFSET;
    for (uint32_t k = 0; k < SECTIONS; ++k) {
        bool any = pumpkin_fill_section_from_heightmap(&sections[k], MIN_SECTION + (int32_t)k,
                                                       &heights, MIN_Y, SEA_LEVEL, 1u, 2u,
                                                       has_bedrock, 7u);
        fnv(&any_hash, any ? 1u : 0u);
    }
    line("fill_any", any_hash);
    line("fill", hash_sections());

    pumpkin_paint_sections_from_heightmap(sections, SECTIONS, MIN_SECTION, &heights, SEA_LEVEL,
                                          painted_surface, &i);
    line("paint", hash_sections());

    pumpkin_paint_sections_with(sections, SECTIONS, MIN_SECTION, &heights, section_layer, &i);
    line("layers", hash_sections());
}

static void layer_case(pumpkin_xoroshiro128 *rng, uint32_t i) {
    static const uint16_t STATES[3] = {0u, 1u, 7u};
    uint16_t column[24];
    for (size_t k = 0; k < 24u; ++k) {
        column[k] = STATES[pumpkin_xoroshiro128_next_u64(rng) % 3u];
    }
    int32_t column_min_y = (int32_t)(pumpkin_xoroshiro128_next_u64(rng) % 100u) - 50;
    int32_t surface_y = column_min_y + (int32_t)(pumpkin_xoroshiro128_next_u64(rng) % 40u) - 8;
    bool changed =
        pumpkin_paint_column_slice_with(column, 24u, column_min_y, surface_y, slice_layer, &i);
    uint64_t hash = FNV_OFFSET;
    for (size_t k = 0; k < 24u; ++k) fnv(&hash, column[k]);
    line("layer_slice", hash);
    line("layer_changed", changed ? 1u : 0u);
}

static void padded_case(uint32_t i, uint64_t s, int32_t cx, int32_t cz) {
    uint8_t pad = (uint8_t)(i % 5u);
    pumpkin_padded_for_each(cx, cz, pad, padded_sample, &s);
    uint64_t hash = FNV_OFFSET;
    for (int32_t x = -6; x < 22; ++x) {
        for (int32_t z = -6; z < 22; ++z) {
            fnv(&hash, (uint32_t)padded_values[pumpkin_padded_index(pad, x, z)]);
            fnv(&hash, pumpkin_padded_max_step(padded_values, pad, x, z));
        }
    }
    pumpkin_heightmap center;
    pumpkin_padded_center(padded_values, pad, &center);
    for (size_t k = 0; k < 256u; ++k) fnv(&hash, (uint32_t)center.y[k]);
    line("padded", hash);
}

static void column_case(pumpkin_xoroshiro128 *rng, uint32_t i) {
    static const uint16_t STATES[3] = {0u, 1u, 7u};
    uint16_t column[24];
    for (size_t k = 0; k < 24u; ++k) {
        column[k] = STATES[pumpkin_xoroshiro128_next_u64(rng) % 3u];
    }
    int32_t column_min_y = (int32_t)(pumpkin_xoroshiro128_next_u64(rng) % 100u) - 50;
    int32_t surface_y = column_min_y + (int32_t)(pumpkin_xoroshiro128_next_u64(rng) % 30u) - 3;
    int32_t sea_level = column_min_y + (int32_t)(pumpkin_xoroshiro128_next_u64(rng) % 30u);
    double slope = pumpkin_xoroshiro128_next_f64(rng) * 4.0;
    pumpkin_column_surface surface;
    surface.top = 10u;
    surface.filler = 20u;
    surface.filler_depth = (uint8_t)(pumpkin_xoroshiro128_next_u64(rng) % 8u);
    surface.underwater = 30u;
    surface.has_cliff = i % 2u == 0u;
    surface.cliff_block = 40u;
    surface.slope_threshold = 2.0;
    surface.has_replaceable = i % 4u != 0u;
    surface.replaceable = 1u;
    bool changed = pumpkin_paint_column_slice(column, 24u, column_min_y, surface_y, sea_level,
                                              slope, &surface);
    uint64_t hash = FNV_OFFSET;
    for (size_t k = 0; k < 24u; ++k) fnv(&hash, column[k]);
    line("slice", hash);
    line("slice_changed", changed ? 1u : 0u);
}

static void blend_case(uint32_t i, uint64_t s, int32_t cx, int32_t cz) {
    pumpkin_column_values grid;
    (void)pumpkin_blend_grid(cx, cz, (uint8_t)(i % 9u), blend_sample, &s, &grid);
    uint64_t hash = FNV_OFFSET;
    for (size_t k = 0; k < 256u; ++k) fnv(&hash, f64_bits(grid.value[k]));
    line("blend_grid", hash);
    int32_t px = pumpkin__sat_add(pumpkin__sat_mul(cx, 16), (int32_t)(s % 16u));
    int32_t pz = pumpkin__sat_add(pumpkin__sat_mul(cz, 16), (int32_t)((s >> 4) % 16u));
    line("blend_point",
         f64_bits(pumpkin_blend_value_at(px, pz, (uint8_t)(i % 21u), blend_sample, &s)));
}

static void scatter_case(pumpkin_xoroshiro128 *rng, uint32_t i, uint64_t s, int32_t cx,
                         int32_t cz) {
    size_t cap = sizeof(points) / sizeof(points[0]);
    size_t count = pumpkin_jittered_grid_in_radius(s, cx, cz, 1 + (int32_t)(i % 40u),
                                                   (int32_t)(i % 33u), s >> 3, points, cap);
    if (count > cap) __builtin_trap();
    line("jitter_count", count);
    line("jitter", hash_points(count));

    double min_dist = 0.5 + pumpkin_xoroshiro128_next_f64(rng) * 12.0;
    count = pumpkin_poisson_disk_2d(s, cx, cz, min_dist, s >> 5, points, cap);
    if (count > cap) __builtin_trap();
    line("poisson_count", count);
    line("poisson", hash_points(count));
}

static void stamp_case(pumpkin_xoroshiro128 *rng, uint32_t i, uint64_t s) {
    pumpkin_stamp_builder stamp;
    pumpkin_stamp_builder_init(&stamp, stamp_entries,
                               sizeof(stamp_entries) / sizeof(stamp_entries[0]),
                               i % 2u == 0u ? PUMPKIN_STAMP_CENTER : PUMPKIN_STAMP_NEIGHBORS);
    pumpkin_stamp_builder_set_y_bounds(&stamp, MIN_Y, 319);
    sphere sp;
    sp.center.x = (double)(s % 24u) - 4.0 + 0.25;
    sp.center.y = (double)(60 + (int32_t)((s >> 20) % 30u));
    sp.center.z = (double)((s >> 30) % 24u) - 4.0 + 0.75;
    sp.radius = 1.0 + pumpkin_xoroshiro128_next_f64(rng) * 6.0;
    pumpkin_vec3 min = {sp.center.x - sp.radius, sp.center.y - sp.radius,
                        sp.center.z - sp.radius};
    pumpkin_vec3 max = {sp.center.x + sp.radius, sp.center.y + sp.radius,
                        sp.center.z + sp.radius};
    pumpkin_stamp_sdf(&stamp, min, max, 5u, sphere_sdf, &sp, stamp_replace, NULL);
    uint64_t hash = FNV_OFFSET;
    for (size_t k = 0; k < stamp.len; ++k) {
        const pumpkin_neighbor_block_entry *e = &stamp_entries[k];
        fnv(&hash, (uint8_t)e->dx);
        fnv(&hash, (uint8_t)e->dz);
        fnv(&hash, e->state_id);
        fnv(&hash, (uint32_t)e->y);
    }
    line("stamp_count", stamp.len + stamp.overflow);
    line("stamp", hash);

    stamp.len = 0;
    stamp.overflow = 0;
    pumpkin_stamp_sdf_with(&stamp, min, max, sphere_sdf, &sp, stamp_state, NULL);
    hash = FNV_OFFSET;
    for (size_t k = 0; k < stamp.len; ++k) {
        const pumpkin_neighbor_block_entry *e = &stamp_entries[k];
        fnv(&hash, (uint8_t)e->dx);
        fnv(&hash, (uint8_t)e->dz);
        fnv(&hash, e->state_id);
        fnv(&hash, (uint32_t)e->y);
    }
    line("stamp_with", hash);

    stamp.len = 0;
    stamp.overflow = 0;
    pumpkin_stamp_ellipsoid(&stamp, sp.center, sp.radius, sp.radius * 0.6, sp.radius * 1.2, 6u,
                            stamp_replace, NULL);
    pumpkin_vec3 cap_end = {sp.center.x + 2.5, sp.center.y - 1.5, sp.center.z + 1.0};
    pumpkin_stamp_capsule(&stamp, sp.center, cap_end, 1.5, 7u, stamp_replace, NULL);
    hash = FNV_OFFSET;
    for (size_t k = 0; k < stamp.len; ++k) {
        const pumpkin_neighbor_block_entry *e = &stamp_entries[k];
        fnv(&hash, (uint8_t)e->dx);
        fnv(&hash, (uint8_t)e->dz);
        fnv(&hash, e->state_id);
        fnv(&hash, (uint32_t)e->y);
    }
    line("stamp_shapes", hash);
}

static void run(void) {
    pumpkin_xoroshiro128 rng = pumpkin_xoroshiro128_from_seed(UINT64_C(0x4E1F));
    len = 0;
    for (uint32_t i = 0; i < SAMPLES; ++i) {
        uint64_t s = pumpkin_xoroshiro128_next_u64(&rng);
        int32_t cx;
        int32_t cz;
        if (i == 0u) {
            cx = INT32_MAX;
            cz = INT32_MIN;
        } else if (i == 1u) {
            cx = -134217728;
            cz = 134217727;
        } else {
            cx = chunk_coord(s);
            cz = chunk_coord(s >> 21);
        }
        terrain_case(&rng, i);
        column_case(&rng, i);
        blend_case(i, s, cx, cz);
        scatter_case(&rng, i, s, cx, cz);
        stamp_case(&rng, i, s);
        layer_case(&rng, i);
        padded_case(i, s, cx, cz);
    }
}
