/*
 * SPDX-License-Identifier: MIT OR Apache-2.0
 *
 * Freestanding C99 math, RNG, noise, shaping, and SDF helpers matching pumpkin-worldgen-math.
 *
 * Build with -ffp-contract=off (or strict -std=c99) on GCC for bit-identical float parity
 * (clang disables FP contraction per function via pragma). Uses compiler builtins on GCC/clang
 * (baseline x86_64 without SSE4.1 may need -lm for __builtin_floor) and falls back to <math.h>
 * elsewhere; exp in sigmoid may differ in the last ULP.
 */
#ifndef PUMPKIN_WORLDGEN_MATH_H
#define PUMPKIN_WORLDGEN_MATH_H

#include <float.h>
#include <stddef.h>
#include <stdint.h>

#if defined(__GNUC__) || defined(__clang__)
#define PUMPKIN_FLOOR(x) __builtin_floor(x)
#define PUMPKIN_FABS(x) __builtin_fabs(x)
#define PUMPKIN_SQRT(x) __builtin_sqrt(x)
#else
#include <math.h>
#include <string.h>
#define PUMPKIN_FLOOR(x) floor(x)
#define PUMPKIN_FABS(x) fabs(x)
#define PUMPKIN_SQRT(x) sqrt(x)
#endif

#if defined(FLT_EVAL_METHOD) && FLT_EVAL_METHOD != 0
#error "pumpkin_worldgen_math.h needs FLT_EVAL_METHOD == 0 (use SSE2 math on 32-bit x86)"
#endif

#if defined(__clang__)
#define PUMPKIN__NO_FMA _Pragma("STDC FP_CONTRACT OFF")
#else
#define PUMPKIN__NO_FMA
#endif

#ifdef __cplusplus
extern "C" {
#endif

/* Hashing and PRNGs. */

static inline uint64_t pumpkin_splitmix64_mix(uint64_t z) {
    z = (z ^ (z >> 30)) * UINT64_C(0xBF58476D1CE4E5B9);
    z = (z ^ (z >> 27)) * UINT64_C(0x94D049BB133111EB);
    return z ^ (z >> 31);
}

typedef struct {
    uint64_t state;
} pumpkin_splitmix64;

static inline pumpkin_splitmix64 pumpkin_splitmix64_new(uint64_t seed) {
    pumpkin_splitmix64 rng;
    rng.state = seed;
    return rng;
}

static inline uint64_t pumpkin_splitmix64_next_u64(pumpkin_splitmix64 *rng) {
    rng->state += UINT64_C(0x9E3779B97F4A7C15);
    return pumpkin_splitmix64_mix(rng->state);
}

static inline uint64_t pumpkin_pos_hash_2d(uint64_t seed, int32_t x, int32_t z) {
    uint64_t h = pumpkin_splitmix64_mix(
        seed ^ ((uint64_t)(int64_t)x * UINT64_C(0x9E3779B97F4A7C15))
    );
    return pumpkin_splitmix64_mix(h ^ ((uint64_t)(int64_t)z * UINT64_C(0xBF58476D1CE4E5B9)));
}

static inline uint64_t pumpkin_pos_hash_3d(uint64_t seed, int32_t x, int32_t y, int32_t z) {
    uint64_t h = pumpkin_splitmix64_mix(
        seed ^ ((uint64_t)(int64_t)x * UINT64_C(0x9E3779B97F4A7C15))
    );
    h = pumpkin_splitmix64_mix(h ^ ((uint64_t)(int64_t)y * UINT64_C(0x94D049BB133111EB)));
    return pumpkin_splitmix64_mix(h ^ ((uint64_t)(int64_t)z * UINT64_C(0xBF58476D1CE4E5B9)));
}

static inline double pumpkin_hash_to_unit_f64(uint64_t hash) {
    return (double)(hash >> 11) * (1.0 / (double)(UINT64_C(1) << 53));
}

static inline float pumpkin_hash_to_unit_f32(uint64_t hash) {
    return (float)(hash >> 40) * (1.0f / (float)(UINT32_C(1) << 24));
}

static inline uint64_t pumpkin_rotl64(uint64_t x, unsigned int k) {
    unsigned int s = k & 63u;
    return (x << s) | (x >> ((0u - s) & 63u));
}

typedef struct {
    uint64_t lo;
    uint64_t hi;
} pumpkin_xoroshiro128;

static inline pumpkin_xoroshiro128 pumpkin_xoroshiro128_from_state(uint64_t lo, uint64_t hi) {
    pumpkin_xoroshiro128 rng;
    if (lo == 0 && hi == 0) {
        rng.lo = UINT64_C(0x9E3779B97F4A7C15);
        rng.hi = UINT64_C(0x6A09E667F3BCC909);
    } else {
        rng.lo = lo;
        rng.hi = hi;
    }
    return rng;
}

static inline pumpkin_xoroshiro128 pumpkin_xoroshiro128_from_seed(uint64_t seed) {
    uint64_t unmixed_lo = seed ^ UINT64_C(0x6A09E667F3BCC909);
    uint64_t unmixed_hi = unmixed_lo + UINT64_C(0x9E3779B97F4A7C15);
    return pumpkin_xoroshiro128_from_state(
        pumpkin_splitmix64_mix(unmixed_lo),
        pumpkin_splitmix64_mix(unmixed_hi)
    );
}

static inline uint64_t pumpkin_xoroshiro128_next_u64(pumpkin_xoroshiro128 *rng) {
    uint64_t s0 = rng->lo;
    uint64_t s1 = rng->hi;
    uint64_t result = pumpkin_rotl64(s0 + s1, 17u) + s0;

    s1 ^= s0;
    rng->lo = pumpkin_rotl64(s0, 49u) ^ s1 ^ (s1 << 21);
    rng->hi = pumpkin_rotl64(s1, 28u);
    return result;
}

static inline double pumpkin_xoroshiro128_next_f64(pumpkin_xoroshiro128 *rng) {
    return pumpkin_hash_to_unit_f64(pumpkin_xoroshiro128_next_u64(rng));
}

/* Float helpers that need no libm. */

static inline int pumpkin_isfinite(double x) {
    return x - x == 0.0;
}

static inline int pumpkin_isinf(double x) {
    return x > DBL_MAX || x < -DBL_MAX;
}

static inline uint64_t pumpkin__f64_to_bits(double x) {
    uint64_t u;
#if defined(__GNUC__) || defined(__clang__)
    __builtin_memcpy(&u, &x, sizeof(u));
#else
    memcpy(&u, &x, sizeof(u));
#endif
    return u;
}

static inline double pumpkin__bits_to_f64(uint64_t u) {
    double x;
#if defined(__GNUC__) || defined(__clang__)
    __builtin_memcpy(&x, &u, sizeof(x));
#else
    memcpy(&x, &u, sizeof(x));
#endif
    return x;
}

/* NaN-ignoring like fmin/fmax and Rust's f64::min/max, preserving signed zero. */
static inline double pumpkin_fmin(double a, double b) {
    if (a != a) return b;
    if (b != b) return a;
    if (a == 0.0 && b == 0.0) return (pumpkin__f64_to_bits(a) >> 63) ? a : b;
    return a < b ? a : b;
}

static inline double pumpkin_fmax(double a, double b) {
    if (a != a) return b;
    if (b != b) return a;
    if (a == 0.0 && b == 0.0) return (pumpkin__f64_to_bits(a) >> 63) ? b : a;
    return a > b ? a : b;
}

static inline double pumpkin_hypot(double x, double y) {
    PUMPKIN__NO_FMA
    double ax = PUMPKIN_FABS(x);
    double ay = PUMPKIN_FABS(y);
    if (pumpkin_isinf(ax)) return ax;
    if (pumpkin_isinf(ay)) return ay;
    if (ax != ax || ay != ay) return ax + ay;
    double big = ax > ay ? ax : ay;
    double small = ax > ay ? ay : ax;
    if (big == 0.0) return 0.0;
    double r = small / big;
    return big * PUMPKIN_SQRT(1.0 + r * r);
}

/* 2^k for -1074 <= k <= 1023, exact. */
static inline double pumpkin_pow2i(int k) {
    double result = 1.0;
    double base = k < 0 ? 0.5 : 2.0;
    unsigned int n = k < 0 ? (0u - (unsigned int)k) : (unsigned int)k;
    while (n != 0u) {
        if (n & 1u) result *= base;
        base *= base;
        n >>= 1;
    }
    return result;
}

/*
 * exp(x) for x <= 0, adapted from fdlibm's e_exp.c:
 *
 * ====================================================
 * Copyright (C) 1993 by Sun Microsystems, Inc. All rights reserved.
 *
 * Developed at SunSoft, a Sun Microsystems, Inc. business.
 * Permission to use, copy, modify, and distribute this
 * software is freely granted, provided that this notice
 * is preserved.
 * ====================================================
 */
static inline double pumpkin_exp_nonpositive(double x) {
    PUMPKIN__NO_FMA
    static const double LN2_HI = 6.93147180369123816490e-01;
    static const double LN2_LO = 1.90821492927058770002e-10;
    static const double INV_LN2 = 1.44269504088896338700e+00;
    static const double P1 = 1.66666666666666019037e-01;
    static const double P2 = -2.77777777770155933842e-03;
    static const double P3 = 6.61375632143793436117e-05;
    static const double P4 = -1.65339022054652515390e-06;
    static const double P5 = 4.13813679705723846039e-08;
    if (x != x) return x;
    if (x >= 0.0) return 1.0;
    if (x < -746.0) return 0.0;
    int k = (int)PUMPKIN_FLOOR(x * INV_LN2 + 0.5);
    double hi = x - (double)k * LN2_HI;
    double lo = (double)k * LN2_LO;
    double r = hi - lo;
    double t = r * r;
    double c = r - t * (P1 + t * (P2 + t * (P3 + t * (P4 + t * P5))));
    double y = 1.0 - ((lo - (r * c) / (2.0 - c)) - hi);
    if (k < -1021) {
        /* Scale in two steps so a subnormal result is rounded only once. */
        return (y * pumpkin_pow2i(k + 54)) * pumpkin_pow2i(-54);
    }
    return y * pumpkin_pow2i(k);
}

/* Shaping. */

static inline double pumpkin_clamp_f64(double x, double lo, double hi) {
    return x < lo ? lo : (x > hi ? hi : x);
}

static inline double pumpkin_lerp(double a, double b, double t) {
    PUMPKIN__NO_FMA
    if (t == 0.0) return a;
    if (t == 1.0) return b;
    if ((a < 0.0 && b > 0.0) || (a > 0.0 && b < 0.0)) {
        return t * b + (1.0 - t) * a;
    }
    return a + t * (b - a);
}

static inline double pumpkin_inverse_lerp(double a, double b, double x) {
    PUMPKIN__NO_FMA
    double span = b - a;
    double offset = x - a;
    if (pumpkin_isfinite(a) && pumpkin_isfinite(b) && pumpkin_isfinite(x)
        && (!pumpkin_isfinite(span) || !pumpkin_isfinite(offset))) {
        return (0.5 * x - 0.5 * a) / (0.5 * b - 0.5 * a);
    }
    return offset / span;
}

static inline double pumpkin_smoothstep(double edge0, double edge1, double x) {
    PUMPKIN__NO_FMA
    if (edge0 == edge1) {
        if (x != x) return x;
        return x < edge0 ? 0.0 : 1.0;
    }
    double t = pumpkin_clamp_f64(pumpkin_inverse_lerp(edge0, edge1, x), 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

static inline double pumpkin_smootherstep(double edge0, double edge1, double x) {
    PUMPKIN__NO_FMA
    if (edge0 == edge1) {
        if (x != x) return x;
        return x < edge0 ? 0.0 : 1.0;
    }
    double t = pumpkin_clamp_f64(pumpkin_inverse_lerp(edge0, edge1, x), 0.0, 1.0);
    return pumpkin_clamp_f64(t * t * t * (t * (t * 6.0 - 15.0) + 10.0), 0.0, 1.0);
}

static inline double pumpkin_remap(
    double x,
    double in_min,
    double in_max,
    double out_min,
    double out_max
) {
    PUMPKIN__NO_FMA
    if (in_min == in_max) {
        if (x != x) return x;
        return out_min;
    }
    return pumpkin_lerp(out_min, out_max, pumpkin_inverse_lerp(in_min, in_max, x));
}

static inline double pumpkin_remap_clamped(
    double x,
    double in_min,
    double in_max,
    double out_min,
    double out_max
) {
    PUMPKIN__NO_FMA
    if (in_min == in_max) {
        if (x != x) return x;
        return out_min;
    }
    double t = pumpkin_clamp_f64(pumpkin_inverse_lerp(in_min, in_max, x), 0.0, 1.0);
    return pumpkin_lerp(out_min, out_max, t);
}

static inline double pumpkin_sigmoid(double x, double steepness) {
    PUMPKIN__NO_FMA
    double v = steepness * x;
    double e = pumpkin_exp_nonpositive(-PUMPKIN_FABS(v));
    return v < 0.0 ? e / (1.0 + e) : 1.0 / (1.0 + e);
}

static inline double pumpkin_bias(double x, double b) {
    PUMPKIN__NO_FMA
    x = pumpkin_clamp_f64(x, 0.0, 1.0);
    b = pumpkin_clamp_f64(b, 1e-6, 1.0 - 1e-6);
    return x / (((1.0 / b) - 2.0) * (1.0 - x) + 1.0);
}

static inline double pumpkin_gain(double x, double g) {
    PUMPKIN__NO_FMA
    x = pumpkin_clamp_f64(x, 0.0, 1.0);
    if (x < 0.5) {
        return 0.5 * pumpkin_bias(2.0 * x, 1.0 - g);
    }
    return 1.0 - 0.5 * pumpkin_bias(2.0 - 2.0 * x, 1.0 - g);
}

/* Perlin noise and fractals. */

typedef struct {
    uint8_t perm[256];
    double origin_x;
    double origin_y;
    double origin_z;
} pumpkin_perlin;

static inline double pumpkin_fade(double t) {
    PUMPKIN__NO_FMA
    return t * t * t * (t * (t * 6.0 - 15.0) + 10.0);
}

/* Interpolation for bounded noise values, where b - a cannot overflow. */
static inline double pumpkin_noise_lerp(double a, double b, double t) {
    PUMPKIN__NO_FMA
    return a + t * (b - a);
}

/* Low 32 bits of floor(x), wrapping every 2^32 cells, and the local offset x - floor(x). */
static inline uint32_t pumpkin_lattice_axis(double x, double *frac) {
    PUMPKIN__NO_FMA
    double base = PUMPKIN_FLOOR(x);
    *frac = x - base;
    if (base >= -2147483648.0 && base <= 2147483647.0) {
        return (uint32_t)(int32_t)base;
    }
    if (pumpkin_isfinite(base)) {
        /* Exact: base / 2^32 only shifts the exponent and the remainder is a small integer. */
        double wrapped = base - PUMPKIN_FLOOR(base / 4294967296.0) * 4294967296.0;
        return (uint32_t)wrapped;
    }
    return 0u;
}

/* Reduces x to the 256-cell Perlin period before adding the origin, so precision stays local. */
static inline uint32_t pumpkin_perlin_axis(double x, double origin, double *frac) {
    double local;
    uint32_t index = pumpkin_lattice_axis(x, &local);
    return pumpkin_lattice_axis((double)(index & 255u) + local + origin, frac);
}

static inline double pumpkin_grad_dot_2d(uint32_t hash, double x, double z) {
    PUMPKIN__NO_FMA
    static const double G2[8][2] = {
        { 1.0,  0.0},
        {-1.0,  0.0},
        { 0.0,  1.0},
        { 0.0, -1.0},
        { 0.70710678118654752440,  0.70710678118654752440},
        {-0.70710678118654752440,  0.70710678118654752440},
        { 0.70710678118654752440, -0.70710678118654752440},
        {-0.70710678118654752440, -0.70710678118654752440}
    };
    const double *g = G2[hash & 7u];
    return g[0] * x + g[1] * z;
}

static inline double pumpkin_grad_dot_3d(uint32_t hash, double x, double y, double z) {
    PUMPKIN__NO_FMA
    static const double G3[16][3] = {
        { 1.0,  1.0,  0.0}, {-1.0,  1.0,  0.0}, { 1.0, -1.0,  0.0}, {-1.0, -1.0,  0.0},
        { 1.0,  0.0,  1.0}, {-1.0,  0.0,  1.0}, { 1.0,  0.0, -1.0}, {-1.0,  0.0, -1.0},
        { 0.0,  1.0,  1.0}, { 0.0, -1.0,  1.0}, { 0.0,  1.0, -1.0}, { 0.0, -1.0, -1.0},
        { 1.0,  1.0,  0.0}, { 0.0, -1.0,  1.0}, {-1.0,  1.0,  0.0}, { 0.0, -1.0, -1.0}
    };
    const double *g = G3[hash & 15u];
    return g[0] * x + g[1] * y + g[2] * z;
}

/* The table repeats every 256 entries, so lattice sums up to 511 wrap. */
static inline uint32_t pumpkin_perlin_perm(const pumpkin_perlin *p, uint32_t index) {
    return p->perm[index & 255u];
}

static inline void pumpkin_perlin_init(pumpkin_perlin *p, uint64_t seed) {
    pumpkin_splitmix64 sm = pumpkin_splitmix64_new(seed);
    p->origin_x = pumpkin_hash_to_unit_f64(pumpkin_splitmix64_next_u64(&sm)) * 256.0;
    p->origin_y = pumpkin_hash_to_unit_f64(pumpkin_splitmix64_next_u64(&sm)) * 256.0;
    p->origin_z = pumpkin_hash_to_unit_f64(pumpkin_splitmix64_next_u64(&sm)) * 256.0;

    for (int i = 0; i < 256; ++i) {
        p->perm[i] = (uint8_t)i;
    }
    for (int i = 255; i >= 1; --i) {
        uint64_t bound = (uint64_t)(i + 1);
        uint64_t threshold = (0u - bound) % bound;
        uint64_t bits;
        do {
            bits = pumpkin_splitmix64_next_u64(&sm);
        } while (bits < threshold);
        uint64_t j = bits % bound;
        uint8_t tmp = p->perm[i];
        p->perm[i] = p->perm[j];
        p->perm[j] = tmp;
    }
}

/* Unit 2D gradients peak at sqrt(0.5); the rescale moves the peak to 1 (within an ulp). */
static inline double pumpkin_perlin_2d(const pumpkin_perlin *p, double x, double z) {
    double fx, fz;
    uint32_t x0 = pumpkin_perlin_axis(x, p->origin_x, &fx);
    uint32_t z0 = pumpkin_perlin_axis(z, p->origin_z, &fz);
    double u = pumpkin_fade(fx);
    double v = pumpkin_fade(fz);

    uint32_t a = pumpkin_perlin_perm(p, x0) + (z0 & 255u);
    uint32_t b = pumpkin_perlin_perm(p, x0 + 1u) + (z0 & 255u);

    double n00 = pumpkin_grad_dot_2d(pumpkin_perlin_perm(p, a), fx, fz);
    double n10 = pumpkin_grad_dot_2d(pumpkin_perlin_perm(p, b), fx - 1.0, fz);
    double n01 = pumpkin_grad_dot_2d(pumpkin_perlin_perm(p, a + 1u), fx, fz - 1.0);
    double n11 = pumpkin_grad_dot_2d(pumpkin_perlin_perm(p, b + 1u), fx - 1.0, fz - 1.0);

    return 1.41421356237309504880 * pumpkin_noise_lerp(
        pumpkin_noise_lerp(n00, n10, u),
        pumpkin_noise_lerp(n01, n11, u),
        v
    );
}

static inline double pumpkin_perlin_3d(const pumpkin_perlin *p, double x, double y, double z) {
    double fx, fy, fz;
    uint32_t x0 = pumpkin_perlin_axis(x, p->origin_x, &fx);
    uint32_t y0 = pumpkin_perlin_axis(y, p->origin_y, &fy);
    uint32_t z0 = pumpkin_perlin_axis(z, p->origin_z, &fz);
    double u = pumpkin_fade(fx);
    double v = pumpkin_fade(fy);
    double w = pumpkin_fade(fz);

    uint32_t a = pumpkin_perlin_perm(p, x0) + (y0 & 255u);
    uint32_t aa = pumpkin_perlin_perm(p, a) + (z0 & 255u);
    uint32_t ab = pumpkin_perlin_perm(p, a + 1u) + (z0 & 255u);
    uint32_t b = pumpkin_perlin_perm(p, x0 + 1u) + (y0 & 255u);
    uint32_t ba = pumpkin_perlin_perm(p, b) + (z0 & 255u);
    uint32_t bb = pumpkin_perlin_perm(p, b + 1u) + (z0 & 255u);

    double c00 = pumpkin_noise_lerp(
        pumpkin_grad_dot_3d(pumpkin_perlin_perm(p, aa), fx, fy, fz),
        pumpkin_grad_dot_3d(pumpkin_perlin_perm(p, ba), fx - 1.0, fy, fz),
        u
    );
    double c10 = pumpkin_noise_lerp(
        pumpkin_grad_dot_3d(pumpkin_perlin_perm(p, ab), fx, fy - 1.0, fz),
        pumpkin_grad_dot_3d(pumpkin_perlin_perm(p, bb), fx - 1.0, fy - 1.0, fz),
        u
    );
    double c01 = pumpkin_noise_lerp(
        pumpkin_grad_dot_3d(pumpkin_perlin_perm(p, aa + 1u), fx, fy, fz - 1.0),
        pumpkin_grad_dot_3d(pumpkin_perlin_perm(p, ba + 1u), fx - 1.0, fy, fz - 1.0),
        u
    );
    double c11 = pumpkin_noise_lerp(
        pumpkin_grad_dot_3d(pumpkin_perlin_perm(p, ab + 1u), fx, fy - 1.0, fz - 1.0),
        pumpkin_grad_dot_3d(pumpkin_perlin_perm(p, bb + 1u), fx - 1.0, fy - 1.0, fz - 1.0),
        u
    );

    return pumpkin_noise_lerp(
        pumpkin_noise_lerp(c00, c10, v),
        pumpkin_noise_lerp(c01, c11, v),
        w
    );
}

/*
 * Octave accumulator: the weighted sum divided by the sum of absolute amplitudes. Gains above
 * 1 in magnitude rescale the running totals instead of growing the amplitude, so they cannot
 * overflow.
 */
typedef struct {
    double freq;
    double amp;
    double sum;
    double mass;
    double multiplier;
    double shrink;
} pumpkin_octaves;

static inline pumpkin_octaves pumpkin_octaves_new(double gain) {
    pumpkin_octaves o;
    int growing = PUMPKIN_FABS(gain) > 1.0;
    o.freq = 1.0;
    o.amp = 1.0;
    o.sum = 0.0;
    o.mass = 0.0;
    o.multiplier = growing ? (gain < 0.0 ? -1.0 : 1.0) : gain;
    o.shrink = growing ? PUMPKIN_FABS(gain) : 1.0;
    return o;
}

static inline void pumpkin_octaves_add(pumpkin_octaves *o, double signal, double lacunarity) {
    PUMPKIN__NO_FMA
    o->sum = o->sum / o->shrink + signal * o->amp;
    o->mass = o->mass / o->shrink + PUMPKIN_FABS(o->amp);
    o->freq *= lacunarity;
    o->amp *= o->multiplier;
}

static inline double pumpkin_octaves_result(const pumpkin_octaves *o) {
    return o->mass == 0.0 ? 0.0 : o->sum / o->mass;
}

static inline double pumpkin__scale_coord(double coord, double freq) {
    return (coord == 0.0 && freq == freq) ? 0.0 : coord * freq;
}

static inline double pumpkin_fbm_perlin_2d(
    const pumpkin_perlin *p,
    double x,
    double z,
    uint32_t octaves,
    double lacunarity,
    double gain
) {
    PUMPKIN__NO_FMA
    pumpkin_octaves o = pumpkin_octaves_new(gain);
    for (uint32_t i = 0; i < octaves && o.amp != 0.0; ++i) {
        pumpkin_octaves_add(
            &o,
            pumpkin_perlin_2d(p, pumpkin__scale_coord(x, o.freq), pumpkin__scale_coord(z, o.freq)),
            lacunarity
        );
    }
    return pumpkin_octaves_result(&o);
}

/* Ridged multifractal in [0, 1] with weight strength 2. Uses the magnitude of gain. */
static inline double pumpkin_ridged_perlin_2d(
    const pumpkin_perlin *p,
    double x,
    double z,
    uint32_t octaves,
    double lacunarity,
    double gain
) {
    PUMPKIN__NO_FMA
    pumpkin_octaves o = pumpkin_octaves_new(PUMPKIN_FABS(gain));
    double weight = 1.0;
    for (uint32_t i = 0; i < octaves && o.amp != 0.0; ++i) {
        double sample = PUMPKIN_FABS(
            pumpkin_perlin_2d(p, pumpkin__scale_coord(x, o.freq), pumpkin__scale_coord(z, o.freq))
        );
        double ridge = 1.0 - pumpkin_clamp_f64(sample, 0.0, 1.0);
        double signal = ridge * ridge * weight;
        weight = pumpkin_clamp_f64(signal * 2.0, 0.0, 1.0);
        pumpkin_octaves_add(&o, signal, lacunarity);
    }
    return pumpkin_octaves_result(&o);
}

/* Signed distance fields. */

typedef struct {
    double x;
    double y;
    double z;
} pumpkin_vec3;

static inline double pumpkin_sd_sphere(pumpkin_vec3 p, double radius) {
    return pumpkin_hypot(pumpkin_hypot(p.x, p.y), p.z) - radius;
}

static inline double pumpkin_sd_box(pumpkin_vec3 p, pumpkin_vec3 half_extents) {
    double qx = PUMPKIN_FABS(p.x) - half_extents.x;
    double qy = PUMPKIN_FABS(p.y) - half_extents.y;
    double qz = PUMPKIN_FABS(p.z) - half_extents.z;
    double outside = pumpkin_hypot(
        pumpkin_hypot(pumpkin_fmax(qx, 0.0), pumpkin_fmax(qy, 0.0)),
        pumpkin_fmax(qz, 0.0)
    );
    double inside = pumpkin_fmin(pumpkin_fmax(qx, pumpkin_fmax(qy, qz)), 0.0);
    return outside + inside;
}

static inline double pumpkin_sd_smooth_union(double d1, double d2, double k) {
    PUMPKIN__NO_FMA
    if (d1 != d1 || d2 != d2 || k != k) {
        return d1 + d2 + k;
    }
    double d = pumpkin_fmin(d1, d2);
    if (k <= 0.0) {
        return d;
    }
    if (d1 == d2 && pumpkin_isinf(d1)) {
        return d1;
    }
    double gap = PUMPKIN_FABS(d1 - d2);
    if (gap >= k) {
        return d;
    }
    if (pumpkin_isinf(k)) {
        return -k;
    }
    double overlap = k - gap;
    return d - 0.25 * (overlap / k) * overlap;
}

static inline double pumpkin_vec3_dot(pumpkin_vec3 a, pumpkin_vec3 b) {
    PUMPKIN__NO_FMA
    return a.x * b.x + a.y * b.y + a.z * b.z;
}

static inline double pumpkin_vec3_length(pumpkin_vec3 v) {
    return pumpkin_hypot(pumpkin_hypot(v.x, v.y), v.z);
}

static inline pumpkin_vec3 pumpkin_vec3_sub(pumpkin_vec3 a, pumpkin_vec3 b) {
    pumpkin_vec3 r;
    r.x = a.x - b.x;
    r.y = a.y - b.y;
    r.z = a.z - b.z;
    return r;
}

static inline pumpkin_vec3 pumpkin_vec3_scale(pumpkin_vec3 v, double s) {
    pumpkin_vec3 r;
    r.x = v.x * s;
    r.y = v.y * s;
    r.z = v.z * s;
    return r;
}

static inline int pumpkin_isnormal(double x) {
    double a = PUMPKIN_FABS(x);
    return a >= DBL_MIN && a <= DBL_MAX;
}

/* x = m * 2^e with |m| in [0.5, 1), for finite nonzero x. */
static inline double pumpkin_frexp(double x, int *e) {
    uint64_t sign = pumpkin__f64_to_bits(x) & UINT64_C(0x8000000000000000);
    int scale = 0;
    double a = PUMPKIN_FABS(x);
    if (a < DBL_MIN) {
        a *= pumpkin_pow2i(54);
        scale = -54;
    }
    uint64_t u = pumpkin__f64_to_bits(a);
    *e = (int)((u >> 52) & 0x7FFu) - 1022 + scale;
    u = sign | (u & UINT64_C(0x000FFFFFFFFFFFFF)) | UINT64_C(0x3FE0000000000000);
    return pumpkin__bits_to_f64(u);
}

/* Approximate signed distance to an axis-aligned ellipsoid with radii r (NaN unless all > 0). */
static inline double pumpkin_sd_ellipsoid(pumpkin_vec3 p, pumpkin_vec3 r) {
    if (!(r.x > 0.0 && r.y > 0.0 && r.z > 0.0)) {
        return pumpkin__bits_to_f64(UINT64_C(0x7FF8000000000000));
    }
    p.x = PUMPKIN_FABS(p.x);
    p.y = PUMPKIN_FABS(p.y);
    p.z = PUMPKIN_FABS(p.z);
    if (p.x == 0.0 && p.y == 0.0 && p.z == 0.0) {
        return -pumpkin_fmin(pumpkin_fmin(r.x, r.y), r.z);
    }
    pumpkin_vec3 q = {p.x / r.x, p.y / r.y, p.z / r.z};
    pumpkin_vec3 q2 = {q.x / r.x, q.y / r.y, q.z / r.z};
    double k0 = pumpkin_vec3_length(q);
    double k1 = pumpkin_vec3_length(q2);
    if (pumpkin_isnormal(k0) && pumpkin_isnormal(k1)) {
        return (k0 / k1) * (k0 - 1.0);
    }
    if ((pumpkin_isinf(p.x) || pumpkin_isinf(p.y) || pumpkin_isinf(p.z)) &&
        pumpkin_isfinite(r.x) && pumpkin_isfinite(r.y) && pumpkin_isfinite(r.z) &&
        p.x == p.x && p.y == p.y && p.z == p.z) {
        return pumpkin__bits_to_f64(UINT64_C(0x7FF0000000000000));
    }
    if (!pumpkin_isfinite(p.x) || !pumpkin_isfinite(p.y) || !pumpkin_isfinite(p.z) ||
        !pumpkin_isfinite(r.x) || !pumpkin_isfinite(r.y) || !pumpkin_isfinite(r.z)) {
        return pumpkin__bits_to_f64(UINT64_C(0x7FF8000000000000));
    }

    /* The estimate is the distance to the supporting plane with normal p / r^2. When a squared
     * inverse radius leaves the double range, rebuild that direction from split exponents
     * (numerically equivalent to Rust's ln/exp fallback rather than bit-exact). */
    double pc[3] = {p.x, p.y, p.z};
    double rc[3] = {r.x, r.y, r.z};
    double mant[3];
    int exps[3];
    int max_exp = 0;
    int have_max = 0;
    for (int i = 0; i < 3; ++i) {
        if (pc[i] == 0.0) {
            mant[i] = 0.0;
            exps[i] = 0;
            continue;
        }
        int ep;
        int er;
        double mp = pumpkin_frexp(pc[i], &ep);
        double mr = pumpkin_frexp(rc[i], &er);
        mant[i] = mp / (mr * mr);
        exps[i] = ep - 2 * er;
        if (!have_max || exps[i] > max_exp) {
            max_exp = exps[i];
            have_max = 1;
        }
    }
    double nc[3];
    for (int i = 0; i < 3; ++i) {
        int k = exps[i] - max_exp;
        nc[i] = mant[i] == 0.0 ? 0.0 : mant[i] * pumpkin_pow2i(k < -1080 ? -1080 : k);
    }
    pumpkin_vec3 normal = {nc[0], nc[1], nc[2]};
    pumpkin_vec3 unit = pumpkin_vec3_scale(normal, 1.0 / pumpkin_vec3_length(normal));
    pumpkin_vec3 extent = {r.x * unit.x, r.y * unit.y, r.z * unit.z};
    return pumpkin_vec3_dot(p, unit) - pumpkin_vec3_length(extent);
}

static inline double pumpkin_segment_parameter(pumpkin_vec3 offset, pumpkin_vec3 segment) {
    PUMPKIN__NO_FMA
    double scale = pumpkin_fmax(
        pumpkin_fmax(PUMPKIN_FABS(segment.x), PUMPKIN_FABS(segment.y)), PUMPKIN_FABS(segment.z)
    );
    if (scale == 0.0) {
        return 0.0;
    }
    pumpkin_vec3 direction = {segment.x / scale, segment.y / scale, segment.z / scale};
    double offset_scale = pumpkin_fmax(
        pumpkin_fmax(PUMPKIN_FABS(offset.x), PUMPKIN_FABS(offset.y)), PUMPKIN_FABS(offset.z)
    );
    if (offset_scale == 0.0) {
        return 0.0;
    }
    pumpkin_vec3 scaled_offset = {
        offset.x / offset_scale, offset.y / offset_scale, offset.z / offset_scale
    };
    double proj = pumpkin_vec3_dot(scaled_offset, direction) /
                  pumpkin_vec3_dot(direction, direction);
    if (proj <= 0.0) {
        return 0.0;
    }
    double ratio = offset_scale / scale;
    if (ratio >= 1.0 / proj) {
        return 1.0;
    }
    return pumpkin_clamp_f64(ratio * proj, 0.0, 1.0);
}

/* Signed distance to a capsule segment from a to b with radius. */
static inline double pumpkin_sd_capsule(pumpkin_vec3 p, pumpkin_vec3 a, pumpkin_vec3 b,
                                        double radius) {
    PUMPKIN__NO_FMA
    pumpkin_vec3 pa = pumpkin_vec3_sub(p, a);
    pumpkin_vec3 ba = pumpkin_vec3_sub(b, a);
    if (!(pumpkin_isfinite(ba.x) && pumpkin_isfinite(ba.y) && pumpkin_isfinite(ba.z)) &&
        pumpkin_isfinite(a.x) && pumpkin_isfinite(a.y) && pumpkin_isfinite(a.z) &&
        pumpkin_isfinite(b.x) && pumpkin_isfinite(b.y) && pumpkin_isfinite(b.z) &&
        pumpkin_isfinite(p.x) && pumpkin_isfinite(p.y) && pumpkin_isfinite(p.z)) {
        pumpkin_vec3 a2 = pumpkin_vec3_scale(a, 0.5);
        pumpkin_vec3 b2 = pumpkin_vec3_scale(b, 0.5);
        pumpkin_vec3 p2 = pumpkin_vec3_scale(p, 0.5);
        pumpkin_vec3 pa2 = pumpkin_vec3_sub(p2, a2);
        pumpkin_vec3 ba2 = pumpkin_vec3_sub(b2, a2);
        double h = pumpkin_segment_parameter(pa2, ba2);
        if (h == 1.0) {
            return 2.0 * pumpkin_vec3_length(pumpkin_vec3_sub(p2, b2)) - radius;
        }
        return 2.0 * pumpkin_vec3_length(pumpkin_vec3_sub(pa2, pumpkin_vec3_scale(ba2, h))) -
               radius;
    }
    double h = pumpkin_segment_parameter(pa, ba);
    if (h == 1.0) {
        return pumpkin_vec3_length(pumpkin_vec3_sub(p, b)) - radius;
    }
    return pumpkin_vec3_length(pumpkin_vec3_sub(pa, pumpkin_vec3_scale(ba, h))) - radius;
}

/* Heightmaps (indexed x * 16 + z). */

static inline double pumpkin__heightmap_first_difference(const int32_t heights[256], size_t i,
                                                         size_t fixed, int along_x) {
#define PUMPKIN__H(k) ((double)heights[along_x ? (k) * 16u + fixed : fixed * 16u + (k)])
    if (i == 0u) {
        return -1.5 * PUMPKIN__H(0u) + 2.0 * PUMPKIN__H(1u) - 0.5 * PUMPKIN__H(2u);
    }
    if (i == 15u) {
        return 1.5 * PUMPKIN__H(15u) - 2.0 * PUMPKIN__H(14u) + 0.5 * PUMPKIN__H(13u);
    }
    return (PUMPKIN__H(i + 1u) - PUMPKIN__H(i - 1u)) * 0.5;
#undef PUMPKIN__H
}

/* Slope magnitude sqrt((dh/dx)^2 + (dh/dz)^2) at (x, z), x and z clamped to 0..15. */
static inline double pumpkin_heightmap_slope(const int32_t heights[256], size_t x, size_t z) {
    if (x > 15u) x = 15u;
    if (z > 15u) z = 15u;
    double dx = pumpkin__heightmap_first_difference(heights, x, z, 1);
    double dz = pumpkin__heightmap_first_difference(heights, z, x, 0);
    return pumpkin_hypot(dx, dz);
}

#ifdef __cplusplus
}
#endif

#undef PUMPKIN__NO_FMA

#endif
