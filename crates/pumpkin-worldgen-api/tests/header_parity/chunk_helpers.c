/*
 * Native-only check of the pumpkin_worldgen_helpers.h functions that call the host. The host
 * imports are backed by an in-memory chunk, and each chunk-level helper must leave the same
 * blocks as the pure section functions that helpers_parity.c compares against Rust.
 */
#include <stdio.h>
#include <string.h>

#include "pumpkin_worldgen_helpers.h"

#define MIN_Y (-64)
#define HEIGHT 384u
#define MIN_SECTION (-4)
#define SECTIONS 24u
#define SEA_LEVEL 63
#define CASES 200u

static pumpkin_section_blocks chunk[SECTIONS];

int32_t pumpkin_get_min_y(void) {
    return MIN_Y;
}

uint32_t pumpkin_get_height(void) {
    return HEIGHT;
}

size_t pumpkin_get_section_blocks(int32_t section_y, pumpkin_section_blocks *out) {
    int32_t idx = section_y - MIN_SECTION;
    if (idx < 0 || idx >= (int32_t)SECTIONS) return 0;
    *out = chunk[idx];
    return PUMPKIN_SECTION_VOLUME;
}

void pumpkin_set_section_blocks(int32_t section_y, const uint16_t *states, size_t count) {
    int32_t idx = section_y - MIN_SECTION;
    if (idx < 0 || idx >= (int32_t)SECTIONS || count != PUMPKIN_SECTION_VOLUME) return;
    memcpy(chunk[idx].states, states, sizeof(chunk[idx].states));
}

static pumpkin_section_writer expected[SECTIONS];

static void surface_at(void *user, uint8_t x, uint8_t z, int32_t surface_y, double slope,
                       pumpkin_column_surface *out) {
    uint32_t i = *(const uint32_t *)user;
    (void)slope;
    out->top = (uint16_t)(10u + (uint32_t)x % 3u);
    out->filler = 20u;
    /* Deep fillers cross section boundaries, which is what the chunk walk resumes over. */
    out->filler_depth = (uint8_t)(((uint32_t)x * 5u + (uint32_t)z + i) % 40u);
    out->underwater = 30u;
    out->has_cliff = ((uint32_t)z + i) % 3u == 0u;
    out->cliff_block = 40u;
    out->slope_threshold = (double)(((uint32_t)surface_y + i) % 50u);
    out->has_replaceable = i % 2u == 0u;
    out->replaceable = 1u;
}

static bool layer_at(void *user, uint8_t x, uint8_t z, int32_t surface_y, uint8_t offset,
                     uint16_t current, uint16_t *out) {
    uint32_t i = *(const uint32_t *)user;
    if ((uint32_t)offset > ((uint32_t)x * 3u + (uint32_t)z + i) % 45u) return false;
    if (current == 2u) {
        *out = current;
        return true;
    }
    *out = (uint16_t)(60 + ((surface_y - (int32_t)offset) & 7));
    return true;
}

static int compare(const char *what, uint32_t i) {
    for (size_t k = 0; k < SECTIONS; ++k) {
        if (memcmp(chunk[k].states, expected[k].blocks.states, sizeof(chunk[k].states)) != 0) {
            fprintf(stderr, "%s differs in case %u, section %d\n", what, i,
                    MIN_SECTION + (int)k);
            return 0;
        }
    }
    return 1;
}

int main(void) {
    pumpkin_xoroshiro128 rng = pumpkin_xoroshiro128_from_seed(UINT64_C(0xC4A11));
    for (uint32_t i = 0; i < CASES; ++i) {
        pumpkin_heightmap heights;
        for (size_t k = 0; k < 256u; ++k) {
            /* Within the world: a surface above the top skips the column in the chunk walk. */
            heights.y[k] = (int32_t)(pumpkin_xoroshiro128_next_u64(&rng) % 390u) - 70;
        }
        bool has_bedrock = i % 2u == 0u;

        memset(chunk, 0, sizeof(chunk));
        pumpkin_fill_from_heightmap(&heights, SEA_LEVEL, 1u, 2u, has_bedrock, 7u);
        for (uint32_t k = 0; k < SECTIONS; ++k) {
            (void)pumpkin_fill_section_from_heightmap(&expected[k], MIN_SECTION + (int32_t)k,
                                                      &heights, MIN_Y, SEA_LEVEL, 1u, 2u,
                                                      has_bedrock, 7u);
        }
        if (!compare("fill_from_heightmap", i)) return 1;

        pumpkin_apply_surface_from_heightmap(&heights, SEA_LEVEL, surface_at, &i);
        pumpkin_paint_sections_from_heightmap(expected, SECTIONS, MIN_SECTION, &heights,
                                              SEA_LEVEL, surface_at, &i);
        if (!compare("apply_surface_from_heightmap", i)) return 1;

        pumpkin_apply_layers_from_heightmap(&heights, layer_at, &i);
        pumpkin_paint_sections_with(expected, SECTIONS, MIN_SECTION, &heights, layer_at, &i);
        if (!compare("apply_layers_from_heightmap", i)) return 1;
    }
    pumpkin_section_writer writer;
    chunk[0].states[0] = 1u;
    pumpkin_section_writer_load(&writer, MIN_SECTION);
    pumpkin_section_writer_clear(&writer);
    pumpkin_section_writer_flush(&writer, MIN_SECTION - 1);
    if (!pumpkin_section_writer_flush_if_dirty(&writer, MIN_SECTION) || chunk[0].states[0] != 0u) {
        fprintf(stderr, "section erase lost after an out-of-bounds flush\n");
        return 1;
    }

    int exp = 0;
    double mant = pumpkin_frexp(-3.0, &exp);
    if (mant != -0.75 || exp != 2) {
        fprintf(stderr, "pumpkin_frexp(-3.0) = %g * 2^%d\n", mant, exp);
        return 1;
    }

    printf("chunk helpers: identical (%u cases)\n", CASES);
    return 0;
}
