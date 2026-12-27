/* Double.toString and Float.toString as the JDK writes them (JDK 19+): the shortest decimal
 * that rounds to the value, the closest of those, and when one digit is enough, the closest
 * decimal of one or two digits. The C library rounds printf correctly, so trying 1, 2, ...
 * significant digits with "%.*e" until strtod reads the value back finds that decimal. */

#define _GNU_SOURCE /* pthread_getattr_np */
#include <math.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

static int put(uint16_t *out, int at, const char *text) {
    for (; *text; text++) out[at++] = (uint16_t)*text;
    return at;
}

static int reads_back(const char *text, double value, int is_float) {
    return is_float ? strtof(text, NULL) == (float)value : strtod(text, NULL) == value;
}

/* The decimal of `count` digits one unit away from `digits` (up or down), in "%e" form. */
static void neighbour(const char *digits, int count, int exponent, int up, char *text) {
    char next[24];
    memcpy(next, digits, (size_t)count);
    int i = count - 1;
    if (up) {
        while (i >= 0 && next[i] == '9') next[i--] = '0';
        if (i < 0) {
            next[0] = '1';
            exponent++;
        } else {
            next[i]++;
        }
    } else {
        while (i >= 0 && next[i] == '0') next[i--] = '9';
        next[i]--;
        if (next[0] == '0') {
            memset(next, '9', (size_t)count);
            exponent--;
        }
    }
    int at = 0;
    text[at++] = next[0];
    text[at++] = '.';
    for (int k = 1; k < count; k++) text[at++] = next[k];
    snprintf(text + at, 16, "e%d", exponent);
}

/* The closest decimal of `count` digits that reads back as value, if there is one. Next to a
 * power of two the interval below is half the one above, so the closest candidate may miss
 * while its upper neighbour reads back. */
static int closest(double value, int is_float, int count, char *best) {
    char candidates[3][40];
    snprintf(candidates[0], 40, "%.*e", count - 1, value);
    char digits[24];
    int found = 0;
    char *mark = strchr(candidates[0], 'e');
    int exponent = atoi(mark + 1);
    for (char *c = candidates[0]; c < mark; c++) {
        if (*c >= '0' && *c <= '9') digits[found++] = *c;
    }
    neighbour(digits, count, exponent, 1, candidates[1]);
    neighbour(digits, count, exponent, 0, candidates[2]);
    long double target = (long double)value;
    int chosen = -1;
    long double distance = 0;
    for (int k = 0; k < 3; k++) {
        if (!reads_back(candidates[k], value, is_float)) continue;
        long double away = fabsl(strtold(candidates[k], NULL) - target);
        if (chosen < 0 || away < distance) {
            chosen = k;
            distance = away;
        }
    }
    if (chosen < 0) return 0;
    strcpy(best, candidates[chosen]);
    return 1;
}

/* Significant digits (no point, no trailing zeros) and the decimal exponent of value. */
static void shortest(double value, int is_float, char *digits, int *exponent) {
    char text[40];
    int count = 1;
    while (count < 17 && !closest(value, is_float, count, text)) count++;
    if (count == 17) closest(value, is_float, 17, text);
    /* One digit reads back: the closest decimal of one or two digits has two at most. */
    if (count == 1) {
        char two[40];
        if (closest(value, is_float, 2, two)) memcpy(text, two, sizeof two);
    }
    char *mark = strchr(text, 'e');
    *exponent = atoi(mark + 1);
    int length = 0;
    for (char *c = text; c < mark; c++) {
        if (*c >= '0' && *c <= '9') digits[length++] = *c;
    }
    while (length > 1 && digits[length - 1] == '0') length--;
    digits[length] = 0;
}

static int format(double value, int is_float, uint16_t *out) {
    if (isnan(value)) return put(out, 0, "NaN");
    if (isinf(value)) return put(out, 0, value > 0 ? "Infinity" : "-Infinity");
    if (value == 0) return put(out, 0, signbit(value) ? "-0.0" : "0.0");
    int at = 0;
    if (value < 0) {
        at = put(out, at, "-");
        value = -value;
    }
    char digits[24];
    int exponent;
    shortest(value, is_float, digits, &exponent);
    int count = (int)strlen(digits);
    if (exponent >= -3 && exponent < 7) {
        if (exponent < 0) {
            at = put(out, at, "0.");
            for (int i = 0; i < -exponent - 1; i++) out[at++] = '0';
            at = put(out, at, digits);
        } else {
            for (int i = 0; i <= exponent; i++) out[at++] = i < count ? (uint16_t)digits[i] : '0';
            out[at++] = '.';
            if (count > exponent + 1) {
                at = put(out, at, digits + exponent + 1);
            } else {
                out[at++] = '0';
            }
        }
        return at;
    }
    out[at++] = (uint16_t)digits[0];
    out[at++] = '.';
    at = put(out, at, count > 1 ? digits + 1 : "0");
    char power[8];
    snprintf(power, sizeof power, "E%d", exponent);
    return put(out, at, power);
}

/* Writes the units into out, which holds at least 32, and returns how many. */
int pumpkin_java_double_to_string(double value, uint16_t *out) {
    return format(value, 0, out);
}

int pumpkin_java_float_to_string(float value, uint16_t *out) {
    return format((double)value, 1, out);
}

/* asin, acos and atan, the same as Java's StrictMath and Math, which run fdlibm 5.3. Ported
 * from the Rust libm crate (MIT), from musl and FreeBSD msun:
 * ====================================================
 * Copyright (C) 1993 by Sun Microsystems, Inc. All rights reserved.
 *
 * Developed at SunSoft, a Sun Microsystems, Inc. business.
 * Permission to use, copy, modify, and distribute this
 * software is freely granted, provided that this notice
 * is preserved.
 * ====================================================
 */

static uint32_t high_word(double x) {
    uint64_t bits;
    memcpy(&bits, &x, 8);
    return (uint32_t)(bits >> 32);
}

static uint32_t low_word(double x) {
    uint64_t bits;
    memcpy(&bits, &x, 8);
    return (uint32_t)bits;
}

static double from_bits(uint64_t bits) {
    double x;
    memcpy(&x, &bits, 8);
    return x;
}

static double without_low_word(double x) {
    uint64_t bits;
    memcpy(&bits, &x, 8);
    return from_bits(bits & 0xffffffff00000000ULL);
}

static const double PIO2_HI = 1.57079632679489655800e+00;
static const double PIO2_LO = 6.12323399573676603587e-17;
static const double PS0 = 1.66666666666666657415e-01;
static const double PS1 = -3.25565818622400915405e-01;
static const double PS2 = 2.01212532134862925881e-01;
static const double PS3 = -4.00555345006794114027e-02;
static const double PS4 = 7.91534994289814532176e-04;
static const double PS5 = 3.47933107596021167570e-05;
static const double QS1 = -2.40339491173441421878e+00;
static const double QS2 = 2.02094576023350569471e+00;
static const double QS3 = -6.88283971605453293030e-01;
static const double QS4 = 7.70381505559019352791e-02;

static double rational(double z) {
    double p = z * (PS0 + z * (PS1 + z * (PS2 + z * (PS3 + z * (PS4 + z * PS5)))));
    double q = 1.0 + z * (QS1 + z * (QS2 + z * (QS3 + z * QS4)));
    return p / q;
}

double pumpkin_fdlibm_asin(double x) {
    uint32_t hx = high_word(x);
    uint32_t ix = hx & 0x7fffffff;
    if (ix >= 0x3ff00000) {
        uint32_t lx = low_word(x);
        if (((ix - 0x3ff00000) | lx) == 0) return x * PIO2_HI + from_bits(0x3870000000000000ULL);
        return 0.0 / (x - x);
    }
    if (ix < 0x3fe00000) {
        if (ix >= 0x00100000 && ix < 0x3e500000) return x;
        return x + x * rational(x * x);
    }
    double z = (1.0 - fabs(x)) * 0.5;
    double s = sqrt(z);
    double r = rational(z);
    if (ix >= 0x3fef3333) {
        x = PIO2_HI - (2. * (s + s * r) - PIO2_LO);
    } else {
        double f = without_low_word(s);
        double c = (z - f * f) / (s + f);
        x = 0.5 * PIO2_HI - (2.0 * s * r - (PIO2_LO - 2.0 * c) - (0.5 * PIO2_HI - 2.0 * f));
    }
    return (hx >> 31) != 0 ? -x : x;
}

double pumpkin_fdlibm_acos(double x) {
    double tiny = from_bits(0x3870000000000000ULL);
    uint32_t hx = high_word(x);
    uint32_t ix = hx & 0x7fffffff;
    if (ix >= 0x3ff00000) {
        uint32_t lx = low_word(x);
        if (((ix - 0x3ff00000) | lx) == 0) {
            if ((hx >> 31) != 0) return 2. * PIO2_HI + tiny;
            return 0.;
        }
        return 0. / (x - x);
    }
    if (ix < 0x3fe00000) {
        if (ix <= 0x3c600000) return PIO2_HI + tiny;
        return PIO2_HI - (x - (PIO2_LO - x * rational(x * x)));
    }
    if ((hx >> 31) != 0) {
        double z = (1.0 + x) * 0.5;
        double s = sqrt(z);
        double w = rational(z) * s - PIO2_LO;
        return 2. * (PIO2_HI - (s + w));
    }
    double z = (1.0 - x) * 0.5;
    double s = sqrt(z);
    double df = without_low_word(s);
    double c = (z - df * df) / (s + df);
    double w = rational(z) * s + c;
    return 2. * (df + w);
}

static const double ATANHI[4] = {
    4.63647609000806093515e-01, 7.85398163397448278999e-01,
    9.82793723247329054082e-01, 1.57079632679489655800e+00,
};
static const double ATANLO[4] = {
    2.26987774529616870924e-17, 3.06161699786838301793e-17,
    1.39033110312309984516e-17, 6.12323399573676603587e-17,
};
static const double AT[11] = {
    3.33333333333329318027e-01,  -1.99999999998764832476e-01, 1.42857142725034663711e-01,
    -1.11111104054623557880e-01, 9.09088713343650656196e-02,  -7.69187620504482999495e-02,
    6.66107313738753120669e-02,  -5.83357013379057348645e-02, 4.97687799461593236017e-02,
    -3.65315727442169155270e-02, 1.62858201153657823623e-02,
};

double pumpkin_fdlibm_atan(double x) {
    uint32_t ix = high_word(x);
    uint32_t sign = ix >> 31;
    ix &= 0x7fffffff;
    if (ix >= 0x44100000) {
        if (isnan(x)) return x;
        double z = ATANHI[3] + from_bits(0x03800000ULL);
        return sign != 0 ? -z : z;
    }
    int id;
    if (ix < 0x3fdc0000) {
        if (ix < 0x3e400000) return x;
        id = -1;
    } else {
        x = fabs(x);
        if (ix < 0x3ff30000) {
            if (ix < 0x3fe60000) {
                x = (2. * x - 1.) / (2. + x);
                id = 0;
            } else {
                x = (x - 1.) / (x + 1.);
                id = 1;
            }
        } else if (ix < 0x40038000) {
            x = (x - 1.5) / (1. + 1.5 * x);
            id = 2;
        } else {
            x = -1. / x;
            id = 3;
        }
    }
    double z = x * x;
    double w = z * z;
    double s1 = z * (AT[0] + w * (AT[2] + w * (AT[4] + w * (AT[6] + w * (AT[8] + w * AT[10])))));
    double s2 = w * (AT[1] + w * (AT[3] + w * (AT[5] + w * (AT[7] + w * AT[9]))));
    if (id < 0) return x - x * (s1 + s2);
    z = ATANHI[id] - (x * (s1 + s2) - ATANLO[id] - x);
    return sign != 0 ? -z : z;
}

/* exp, expm1, log1p, sinh, cosh, hypot and atan2 of fdlibm 5.3, as StrictMath runs them. On
 * HotSpot Math.sinh, cosh, expm1, log1p, hypot and atan2 give the same bits; Math.exp does
 * not (its intrinsic stub differs), so only StrictMath.exp maps here. Same Sun notice as
 * above. Words are Java's: signed 32-bit, with shifts done on unsigned values. */

static int32_t hi_of(double x) { return (int32_t)high_word(x); }
static int32_t lo_of(double x) { return (int32_t)low_word(x); }

static double with_high(double x, int32_t high) {
    uint64_t bits;
    memcpy(&bits, &x, 8);
    bits = (bits & 0xffffffffULL) | ((uint64_t)(uint32_t)high << 32);
    return from_bits(bits);
}

static int32_t shifted(int32_t k, int by) { return (int32_t)((uint32_t)k << by); }

double pumpkin_fdlibm_exp(double x) {
    static const double half[2] = {0.5, -0.5};
    static const double huge = 1.0e+300, twom1000 = 0x1.0p-1000;
    static const double o_threshold = 0x1.62e42fefa39efp9, u_threshold = -0x1.74910d52d3051p9;
    static const double ln2HI[2] = {0x1.62e42feep-1, -0x1.62e42feep-1};
    static const double ln2LO[2] = {0x1.a39ef35793c76p-33, -0x1.a39ef35793c76p-33};
    static const double invln2 = 0x1.71547652b82fep0;
    static const double P1 = 0x1.555555555553ep-3, P2 = -0x1.6c16c16bebd93p-9,
                        P3 = 0x1.1566aaf25de2cp-14, P4 = -0x1.bbd41c5d26bf1p-20,
                        P5 = 0x1.6376972bea4d0p-25;
    double y, hi = 0.0, lo = 0.0, c, t;
    int32_t k = 0, hx = hi_of(x);
    int xsb = (hx >> 31) & 1;
    hx &= 0x7fffffff;
    if (hx >= 0x40862E42) {
        if (hx >= 0x7ff00000) {
            if (((hx & 0xfffff) | lo_of(x)) != 0) return x + x;
            return xsb == 0 ? x : 0.0;
        }
        if (x > o_threshold) return huge * huge;
        if (x < u_threshold) return twom1000 * twom1000;
    }
    if (hx > 0x3fd62e42) {
        if (hx < 0x3FF0A2B2) {
            hi = x - ln2HI[xsb];
            lo = ln2LO[xsb];
            k = 1 - xsb - xsb;
        } else {
            k = (int32_t)(invln2 * x + half[xsb]);
            t = k;
            hi = x - t * ln2HI[0];
            lo = t * ln2LO[0];
        }
        x = hi - lo;
    } else if (hx < 0x3e300000) {
        if (huge + x > 1.0) return 1.0 + x;
    } else {
        k = 0;
    }
    t = x * x;
    c = x - t * (P1 + t * (P2 + t * (P3 + t * (P4 + t * P5))));
    if (k == 0) return 1.0 - ((x * c) / (c - 2.0) - x);
    y = 1.0 - ((lo - (x * c) / (2.0 - c)) - hi);
    if (k >= -1021) return with_high(y, hi_of(y) + shifted(k, 20));
    y = with_high(y, hi_of(y) + shifted(k + 1000, 20));
    return y * twom1000;
}

double pumpkin_fdlibm_expm1(double x) {
    static const double huge = 1.0e+300, tiny = 1.0e-300, o_threshold = 0x1.62e42fefa39efp9;
    static const double ln2_hi = 0x1.62e42feep-1, ln2_lo = 0x1.a39ef35793c76p-33;
    static const double invln2 = 0x1.71547652b82fep0;
    static const double Q1 = -0x1.11111111110f4p-5, Q2 = 0x1.a01a019fe5585p-10,
                        Q3 = -0x1.4ce199eaadbb7p-14, Q4 = 0x1.0cfca86e65239p-18,
                        Q5 = -0x1.afdb76e09c32dp-23;
    double y, hi, lo, c = 0, t, e, hxs, hfx, r1;
    int32_t k, hx = hi_of(x);
    int32_t xsb = hx & (int32_t)0x80000000;
    hx &= 0x7fffffff;
    if (hx >= 0x4043687A) {
        if (hx >= 0x40862E42) {
            if (hx >= 0x7ff00000) {
                if (((hx & 0xfffff) | lo_of(x)) != 0) return x + x;
                return xsb == 0 ? x : -1.0;
            }
            if (x > o_threshold) return huge * huge;
        }
        if (xsb != 0) {
            if (x + tiny < 0.0) return tiny - 1.0;
        }
    }
    if (hx > 0x3fd62e42) {
        if (hx < 0x3FF0A2B2) {
            if (xsb == 0) {
                hi = x - ln2_hi;
                lo = ln2_lo;
                k = 1;
            } else {
                hi = x + ln2_hi;
                lo = -ln2_lo;
                k = -1;
            }
        } else {
            k = (int32_t)(invln2 * x + (xsb == 0 ? 0.5 : -0.5));
            t = k;
            hi = x - t * ln2_hi;
            lo = t * ln2_lo;
        }
        x = hi - lo;
        c = (hi - x) - lo;
    } else if (hx < 0x3c900000) {
        t = huge + x;
        return x - (t - (huge + x));
    } else {
        k = 0;
    }
    hfx = 0.5 * x;
    hxs = x * hfx;
    r1 = 1.0 + hxs * (Q1 + hxs * (Q2 + hxs * (Q3 + hxs * (Q4 + hxs * Q5))));
    t = 3.0 - r1 * hfx;
    e = hxs * ((r1 - t) / (6.0 - x * t));
    if (k == 0) return x - (x * e - hxs);
    e = (x * (e - c) - c);
    e -= hxs;
    if (k == -1) return 0.5 * (x - e) - 0.5;
    if (k == 1) {
        if (x < -0.25) return -2.0 * (e - (x + 0.5));
        return 1.0 + 2.0 * (x - e);
    }
    if (k <= -2 || k > 56) {
        y = 1.0 - (e - x);
        y = with_high(y, hi_of(y) + shifted(k, 20));
        return y - 1.0;
    }
    t = 1.0;
    if (k < 20) {
        t = with_high(t, 0x3ff00000 - (0x200000 >> k));
        y = t - (e - x);
        y = with_high(y, hi_of(y) + shifted(k, 20));
    } else {
        t = with_high(t, shifted(0x3ff - k, 20));
        y = x - (e + t);
        y += 1.0;
        y = with_high(y, hi_of(y) + shifted(k, 20));
    }
    return y;
}

double pumpkin_fdlibm_log1p(double x) {
    static const double ln2_hi = 0x1.62e42feep-1, ln2_lo = 0x1.a39ef35793c76p-33;
    static const double Lp1 = 0x1.5555555555593p-1, Lp2 = 0x1.999999997fa04p-2,
                        Lp3 = 0x1.2492494229359p-2, Lp4 = 0x1.c71c51d8e78afp-3,
                        Lp5 = 0x1.7466496cb03dep-3, Lp6 = 0x1.39a09d078c69fp-3,
                        Lp7 = 0x1.2f112df3e5244p-3;
    static const double TWO54 = 0x1.0p54;
    double hfsq, f = 0, c = 0, s, z, R, u;
    int32_t k, hx = hi_of(x), hu = 0, ax;
    ax = hx & 0x7fffffff;
    k = 1;
    if (hx < 0x3FDA827A) {
        if (ax >= 0x3ff00000) {
            if (x == -1.0) return -INFINITY;
            return NAN;
        }
        if (ax < 0x3e200000) {
            if (TWO54 + x > 0.0 && ax < 0x3c900000) return x;
            return x - x * x * 0.5;
        }
        if (hx > 0 || hx <= (int32_t)0xbfd2bec3) {
            k = 0;
            f = x;
            hu = 1;
        }
    }
    if (hx >= 0x7ff00000) return x + x;
    if (k != 0) {
        if (hx < 0x43400000) {
            u = 1.0 + x;
            hu = hi_of(u);
            k = (hu >> 20) - 1023;
            c = (k > 0) ? 1.0 - (u - x) : x - (u - 1.0);
            c /= u;
        } else {
            u = x;
            hu = hi_of(u);
            k = (hu >> 20) - 1023;
            c = 0;
        }
        hu &= 0x000fffff;
        if (hu < 0x6a09e) {
            u = with_high(u, hu | 0x3ff00000);
        } else {
            k += 1;
            u = with_high(u, hu | 0x3fe00000);
            hu = (0x00100000 - hu) >> 2;
        }
        f = u - 1.0;
    }
    hfsq = 0.5 * f * f;
    if (hu == 0) {
        if (f == 0.0) {
            if (k == 0) return 0.0;
            c += k * ln2_lo;
            return k * ln2_hi + c;
        }
        R = hfsq * (1.0 - 0.66666666666666666 * f);
        if (k == 0) return f - R;
        return k * ln2_hi - ((R - (k * ln2_lo + c)) - f);
    }
    s = f / (2.0 + f);
    z = s * s;
    R = z * (Lp1 + z * (Lp2 + z * (Lp3 + z * (Lp4 + z * (Lp5 + z * (Lp6 + z * Lp7))))));
    if (k == 0) return f - (hfsq - s * (hfsq + R));
    return k * ln2_hi - ((hfsq - (s * (hfsq + R) + (k * ln2_lo + c))) - f);
}

double pumpkin_fdlibm_sinh(double x) {
    static const double shuge = 1.0e307;
    double t, w, h;
    int32_t jx = hi_of(x), ix = jx & 0x7fffffff;
    if (ix >= 0x7ff00000) return x + x;
    h = 0.5;
    if (jx < 0) h = -h;
    if (ix < 0x40360000) {
        if (ix < 0x3e300000)
            if (shuge + x > 1.0) return x;
        t = pumpkin_fdlibm_expm1(fabs(x));
        if (ix < 0x3ff00000) return h * (2.0 * t - t * t / (t + 1.0));
        return h * (t + t / (t + 1.0));
    }
    if (ix < 0x40862E42) return h * pumpkin_fdlibm_exp(fabs(x));
    uint32_t lx = low_word(x);
    if (ix < 0x408633CE || (ix == 0x408633ce && lx <= 0x8fb9f87dU)) {
        w = pumpkin_fdlibm_exp(0.5 * fabs(x));
        t = h * w;
        return t * w;
    }
    return x * shuge;
}

double pumpkin_fdlibm_cosh(double x) {
    static const double huge = 1.0e300;
    double t, w;
    int32_t ix = hi_of(x) & 0x7fffffff;
    if (ix >= 0x7ff00000) return x * x;
    if (ix < 0x3fd62e43) {
        t = pumpkin_fdlibm_expm1(fabs(x));
        w = 1.0 + t;
        if (ix < 0x3c800000) return w;
        return 1.0 + (t * t) / (w + w);
    }
    if (ix < 0x40360000) {
        t = pumpkin_fdlibm_exp(fabs(x));
        return 0.5 * t + 0.5 / t;
    }
    if (ix < 0x40862E42) return 0.5 * pumpkin_fdlibm_exp(fabs(x));
    uint32_t lx = low_word(x);
    if (ix < 0x408633CE || (ix == 0x408633ce && lx <= 0x8fb9f87dU)) {
        w = pumpkin_fdlibm_exp(0.5 * fabs(x));
        t = 0.5 * w;
        return t * w;
    }
    return huge * huge;
}

double pumpkin_fdlibm_hypot(double x, double y) {
    double a = fabs(x), b = fabs(y);
    if (!isfinite(a) || !isfinite(b)) {
        if (a == INFINITY || b == INFINITY) return INFINITY;
        return a + b;
    }
    if (b > a) {
        double tmp = a;
        a = b;
        b = tmp;
    }
    int32_t ha = hi_of(a), hb = hi_of(b);
    if ((ha - hb) > 0x3c00000) return a + b;
    int k = 0;
    if (a > 0x1.00000ffffffffp500) {
        ha -= 0x25800000;
        hb -= 0x25800000;
        a = a * 0x1.0p-600;
        b = b * 0x1.0p-600;
        k += 600;
    }
    double t1, t2;
    if (b < 0x1.0p-500) {
        if (b < 0x1.0p-1022) {
            if (b == 0.0) return a;
            t1 = 0x1.0p1022;
            b *= t1;
            a *= t1;
            k -= 1022;
        } else {
            ha += 0x25800000;
            hb += 0x25800000;
            a = a * 0x1.0p600;
            b = b * 0x1.0p600;
            k -= 600;
        }
    }
    double w = a - b;
    if (w > b) {
        t1 = with_high(0.0, ha);
        t2 = a - t1;
        w = sqrt(t1 * t1 - (b * (-b) - t2 * (a + t1)));
    } else {
        double y1, y2;
        a = a + a;
        y1 = with_high(0.0, hb);
        y2 = b - y1;
        t1 = with_high(0.0, ha + 0x00100000);
        t2 = a - t1;
        w = sqrt(t1 * y1 - (w * (-w) - (t1 * y2 + t2 * b)));
    }
    /* Math.powerOfTwoD(k): k stays within the normal exponents here. */
    if (k != 0) return from_bits((uint64_t)(k + 1023) << 52) * w;
    return w;
}

double pumpkin_fdlibm_atan2(double y, double x) {
    static const double tiny = 1.0e-300, pi_o_4 = 0x1.921fb54442d18p-1,
                        pi_o_2 = 0x1.921fb54442d18p0, pi_lo = 0x1.1a62633145c07p-53,
                        pi = 0x1.921fb54442d18p1;
    double z;
    int32_t hx = hi_of(x), ix = hx & 0x7fffffff, lx = lo_of(x);
    int32_t hy = hi_of(y), iy = hy & 0x7fffffff, ly = lo_of(y);
    if (isnan(x) || isnan(y)) return x + y;
    if (((hx - 0x3ff00000) | lx) == 0) return pumpkin_fdlibm_atan(y);
    int m = ((hy >> 31) & 1) | ((hx >> 30) & 2);
    if ((iy | ly) == 0) {
        switch (m) {
        case 0:
        case 1: return y;
        case 2: return pi + tiny;
        case 3: return -pi - tiny;
        }
    }
    if ((ix | lx) == 0) return hy < 0 ? -pi_o_2 - tiny : pi_o_2 + tiny;
    if (ix == 0x7ff00000) {
        if (iy == 0x7ff00000) {
            switch (m) {
            case 0: return pi_o_4 + tiny;
            case 1: return -pi_o_4 - tiny;
            case 2: return 3.0 * pi_o_4 + tiny;
            case 3: return -3.0 * pi_o_4 - tiny;
            }
        } else {
            switch (m) {
            case 0: return 0.0;
            case 1: return -0.0;
            case 2: return pi + tiny;
            case 3: return -pi - tiny;
            }
        }
    }
    if (iy == 0x7ff00000) return hy < 0 ? -pi_o_2 - tiny : pi_o_2 + tiny;
    int32_t k = (iy - ix) >> 20;
    if (k > 60) {
        z = pi_o_2 + 0.5 * pi_lo;
    } else if (hx < 0 && k < -60) {
        z = 0.0;
    } else {
        z = pumpkin_fdlibm_atan(fabs(y / x));
    }
    switch (m) {
    case 0: return z;
    case 1: return -z;
    case 2: return pi - (z - pi_lo);
    default: return (z - pi_lo) - pi;
    }
}

double pumpkin_fdlibm_log(double x) {
    static const double ln2_hi = 0x1.62e42feep-1, ln2_lo = 0x1.a39ef35793c76p-33;
    static const double Lg1 = 0x1.5555555555593p-1, Lg2 = 0x1.999999997fa04p-2,
                        Lg3 = 0x1.2492494229359p-2, Lg4 = 0x1.c71c51d8e78afp-3,
                        Lg5 = 0x1.7466496cb03dep-3, Lg6 = 0x1.39a09d078c69fp-3,
                        Lg7 = 0x1.2f112df3e5244p-3, TWO54 = 0x1.0p54;
    double hfsq, f, s, z, R, w, t1, t2, dk;
    int32_t k = 0, hx = hi_of(x), i, j, lx = lo_of(x);
    if (hx < 0x00100000) {
        if (((hx & 0x7fffffff) | lx) == 0) return -TWO54 / 0.0;
        if (hx < 0) return (x - x) / 0.0;
        k -= 54;
        x *= TWO54;
        hx = hi_of(x);
    }
    if (hx >= 0x7ff00000) return x + x;
    k += (hx >> 20) - 1023;
    hx &= 0x000fffff;
    i = (hx + 0x95f64) & 0x100000;
    x = with_high(x, hx | (i ^ 0x3ff00000));
    k += (i >> 20);
    f = x - 1.0;
    if ((0x000fffff & (2 + hx)) < 3) {
        if (f == 0.0) {
            if (k == 0) return 0.0;
            dk = (double)k;
            return dk * ln2_hi + dk * ln2_lo;
        }
        R = f * f * (0.5 - 0.33333333333333333 * f);
        if (k == 0) return f - R;
        dk = (double)k;
        return dk * ln2_hi - ((R - dk * ln2_lo) - f);
    }
    s = f / (2.0 + f);
    dk = (double)k;
    z = s * s;
    i = hx - 0x6147a;
    w = z * z;
    j = 0x6b851 - hx;
    t1 = w * (Lg2 + w * (Lg4 + w * Lg6));
    t2 = z * (Lg1 + w * (Lg3 + w * (Lg5 + w * Lg7)));
    i |= j;
    R = t2 + t1;
    if (i > 0) {
        hfsq = 0.5 * f * f;
        if (k == 0) return f - (hfsq - s * (hfsq + R));
        return dk * ln2_hi - ((hfsq - (s * (hfsq + R) + dk * ln2_lo)) - f);
    }
    if (k == 0) return f - s * (f - R);
    return dk * ln2_hi - ((s * (f - R) - dk * ln2_lo) - f);
}

/* An arena's header: the free block [next, end), the exception a call threw and what gives it
 * another block (0 for a call's arena, which has one). The permanent arena's goes on with the
 * run being tracked (`general_heap.rs`): where its current block starts (0 when none), whether
 * all it made stays, the older objects it stored into (`roots`; a value with its low bit set
 * went to a static) and the blocks it filled; then the free holes, `hole`, the part no object
 * used yet, `stored`, the bytes taken since the last collection and the first bin a small object's
 * block comes from while it has any. The holes are in `BINS` buffers [words, count, room], by the
 * power of two in their size. */
enum {
    NEXT, END, THROWN, REFILL, MARK, ESCAPED, STORED, ROOTS, ROOT_COUNT, ROOT_ROOM, RANGES,
    RANGE_COUNT, RANGE_ROOM, HOLES, HOLE, FRONT, FRONT_END, SEEN, TAKEN, FIRST_BIN
};
enum { BLOCK = 1 << 20, LARGE = 4096, SEEN_WORDS = 1024, MOST_ROOTS = 1 << 20 };
/* The words a search looks at in each bin and the smallest hole. */
enum { SEARCHED = 32, LEAST_HOLE = 128, BINS = 40 };

/* Room for `add` more words in the buffer [words, count, room], or null. What it leaves is
 * zeroed: a collection would take an old address there for one in use. */
static int64_t *room(int64_t *buffer, int64_t add) {
    int64_t *words = (int64_t *)(intptr_t)buffer[0];
    if (buffer[1] + add > buffer[2]) {
        int64_t size = buffer[2] ? buffer[2] * 2 : 1024;
        int64_t *more = calloc((size_t)size, 8);
        if (!more) return 0;
        for (int64_t i = 0; i < buffer[1]; i++) {
            more[i] = words[i];
            ((volatile int64_t *)words)[i] = 0;
        }
        free(words);
        buffer[0] = (int64_t)(intptr_t)(words = more);
        buffer[2] = size;
    }
    return words;
}

/* The tracked run filled [from, to). */
static void filled(int64_t *a, int64_t from, int64_t to) {
    if (from == to) return;
    int64_t *ranges = room(a + RANGES, 2);
    if (!ranges) {
        a[ESCAPED] = 1;
        return;
    }
    int64_t *last = ranges + a[RANGE_COUNT];
    if (a[RANGE_COUNT] && last[-1] == from) {
        last[-1] = to;
        return;
    }
    last[0] = from;
    last[1] = to;
    a[RANGE_COUNT] += 2;
}

static int bin_of(int64_t size) { return 63 - __builtin_clzll((unsigned long long)size); }

/* Keeps the free, zeroed [from, to) for later objects, unless it is too small. */
static void hole(int64_t *a, int64_t from, int64_t to) {
    if (to - from < LEAST_HOLE) return;
    int64_t *bin = (int64_t *)(intptr_t)a[HOLES] + 3 * bin_of(to - from);
    int64_t *holes = room(bin, 2);
    if (!holes) return;
    holes[bin[1]++] = from;
    holes[bin[1]++] = to;
    a[TAKEN] -= to - from;
}

/* Takes a hole of at least `size` bytes from the bins from `first` on; whether there was one. */
static int take_hole(int64_t *a, int64_t size, int first, int64_t *start, int64_t *end) {
    for (int at = first; at < BINS; at++) {
        int64_t *bin = (int64_t *)(intptr_t)a[HOLES] + 3 * at;
        int64_t *holes = (int64_t *)(intptr_t)bin[0], last = bin[1] - 2;
        /* Only in the first bin may one not fit. */
        for (int64_t i = last; i >= 0 && i > last - SEARCHED; i -= 2) {
            if (holes[i + 1] - holes[i] < size) continue;
            *start = holes[i];
            *end = holes[i + 1];
            holes[i] = holes[last];
            holes[i + 1] = holes[last + 1];
            holes[last] = holes[last + 1] = 0;
            bin[1] = last;
            a[TAKEN] += *end - *start;
            return 1;
        }
    }
    return 0;
}

/* `size` bytes for an object the current block has no room for, or 0. They come from a hole
 * that has them: a large object takes its part, a small one makes it the current block, a block
 * at most, and what is left of the one before is a hole. With none the block grows while nothing
 * was taken after it; else a large object goes after all others and a small one starts a new
 * block. */
static int64_t refill(int64_t *a, int64_t size) {
    int64_t left = a[FRONT_END] - a[FRONT], at, start = 0, end = 0;
    int bin = bin_of(size);
    int found = (size <= LARGE && a[FIRST_BIN] > bin && take_hole(a, size, (int)a[FIRST_BIN], &start, &end)) ||
                take_hole(a, size, bin, &start, &end);
    if (!found && a[END] == a[FRONT]) {
        int64_t more = (a[NEXT] + size - a[END] + BLOCK - 1) & -(int64_t)BLOCK;
        if (more > left) return 0;
        a[END] = a[FRONT] += more;
        a[TAKEN] += more;
        at = a[NEXT];
        a[NEXT] += size;
        return at;
    }
    if (size > LARGE) {
        if (found) {
            hole(a, start + size, end);
        } else {
            if (size > left) return 0;
            start = a[FRONT];
            a[FRONT] += size;
            a[TAKEN] += size;
        }
        if (a[MARK]) filled(a, start, start + size);
        return start;
    }
    if (!found) {
        if (size > left) return 0;
        start = a[FRONT];
        end = a[FRONT] += left < BLOCK ? left : BLOCK;
        a[TAKEN] += end - start;
    } else if (end - start > BLOCK) {
        hole(a, start + BLOCK, end);
        end = start + BLOCK;
    }
    hole(a, a[NEXT], a[END]);
    if (a[MARK]) {
        filled(a, a[MARK], a[NEXT]);
        a[MARK] = start;
    }
    a[NEXT] = start + size;
    a[END] = end;
    return start;
}

/* The tracked run stored into the older object `word`, or with its low bit set, `word` into a
 * static. */
static void stored(int64_t *a, int64_t word) {
    int64_t *seen = (int64_t *)(intptr_t)a[SEEN] + ((word >> 3 ^ word >> 13) & (SEEN_WORDS - 1));
    if (*seen == word) return;
    *seen = word;
    int64_t *roots = room(a + ROOTS, 1);
    if (!roots) {
        a[ESCAPED] = 1;
        return;
    }
    roots[a[ROOT_COUNT]++] = word;
    if (a[ROOT_COUNT] >= MOST_ROOTS) a[ESCAPED] = 1;
}

/* Reserves the permanent arena, zeroed as it is touched; its end stays 0 when there is none. */
void pumpkin_arena_reserve(int64_t *a, int64_t bytes) {
    int64_t base = (int64_t)(intptr_t)calloc(1, (size_t)bytes);
    a[SEEN] = (int64_t)(intptr_t)calloc(SEEN_WORDS, 8);
    a[HOLES] = (int64_t)(intptr_t)calloc(BINS * 3, 8);
    if (!base || !a[SEEN] || !a[HOLES]) return;
    a[NEXT] = a[FRONT] = base;
    a[FRONT_END] = base + bytes;
    a[END] = a[FRONT] += BLOCK;
    a[REFILL] = (int64_t)(intptr_t)refill;
    a[STORED] = (int64_t)(intptr_t)stored;
    a[HOLE] = (int64_t)(intptr_t)hole;
    a[FIRST_BIN] = bin_of(LEAST_HOLE);
}

/* `bytes`, a multiple of 8, of the arena, or 0. */
static int64_t take(int64_t *a, int64_t bytes) {
    if ((uint64_t)(a[NEXT] + bytes) > (uint64_t)a[END]) return a[REFILL] ? refill(a, bytes) : 0;
    int64_t at = a[NEXT];
    a[NEXT] += bytes;
    return at;
}

/* java.util.TreeMap: the red-black tree of the JDK (Cormen, Leiserson and Rivest), with the
 * map's layout [id, root, size, modCount, comparator, head, tail, mark, load] and the hash
 * map's nodes [id, color, key, value, left, right, parent]. `compare` is the module's
 * `compare(map, a, b, status, arena)`; a status left set by it stops the operation. */

typedef int64_t (*pumpkin_compare)(int64_t, int64_t, int64_t, int64_t, int64_t);
typedef int64_t *node_t;

enum { ROOT = 1, SIZE = 2, MODS = 3 };
enum { COLOR = 1, KEY = 2, VALUE = 3, LEFT = 4, RIGHT = 5, PARENT = 6, NODE_WORDS = 7 };
enum { RED = 0, BLACK = 1, ARENA_FULL = 3 };

static node_t ptr(int64_t word) { return (node_t)(intptr_t)word; }
static int64_t word(node_t node) { return (int64_t)(intptr_t)node; }
static int failed(int64_t status) { return *(int32_t *)(intptr_t)status != 0; }

static int color_of(node_t p) { return p ? (int)p[COLOR] : BLACK; }
static node_t parent_of(node_t p) { return p ? ptr(p[PARENT]) : 0; }
static void set_color(node_t p, int c) { if (p) p[COLOR] = c; }
static node_t left_of(node_t p) { return p ? ptr(p[LEFT]) : 0; }
static node_t right_of(node_t p) { return p ? ptr(p[RIGHT]) : 0; }

static void rotate_left(int64_t *map, node_t p) {
    if (!p) return;
    node_t r = ptr(p[RIGHT]);
    p[RIGHT] = r[LEFT];
    if (r[LEFT]) ptr(r[LEFT])[PARENT] = word(p);
    r[PARENT] = p[PARENT];
    if (!p[PARENT]) map[ROOT] = word(r);
    else if (ptr(ptr(p[PARENT])[LEFT]) == p) ptr(p[PARENT])[LEFT] = word(r);
    else ptr(p[PARENT])[RIGHT] = word(r);
    r[LEFT] = word(p);
    p[PARENT] = word(r);
}

static void rotate_right(int64_t *map, node_t p) {
    if (!p) return;
    node_t l = ptr(p[LEFT]);
    p[LEFT] = l[RIGHT];
    if (l[RIGHT]) ptr(l[RIGHT])[PARENT] = word(p);
    l[PARENT] = p[PARENT];
    if (!p[PARENT]) map[ROOT] = word(l);
    else if (ptr(ptr(p[PARENT])[RIGHT]) == p) ptr(p[PARENT])[RIGHT] = word(l);
    else ptr(p[PARENT])[LEFT] = word(l);
    l[RIGHT] = word(p);
    p[PARENT] = word(l);
}

static void fix_after_insertion(int64_t *map, node_t x) {
    x[COLOR] = RED;
    while (x && x != ptr(map[ROOT]) && ptr(x[PARENT])[COLOR] == RED) {
        if (parent_of(x) == left_of(parent_of(parent_of(x)))) {
            node_t y = right_of(parent_of(parent_of(x)));
            if (color_of(y) == RED) {
                set_color(parent_of(x), BLACK);
                set_color(y, BLACK);
                set_color(parent_of(parent_of(x)), RED);
                x = parent_of(parent_of(x));
            } else {
                if (x == right_of(parent_of(x))) {
                    x = parent_of(x);
                    rotate_left(map, x);
                }
                set_color(parent_of(x), BLACK);
                set_color(parent_of(parent_of(x)), RED);
                rotate_right(map, parent_of(parent_of(x)));
            }
        } else {
            node_t y = left_of(parent_of(parent_of(x)));
            if (color_of(y) == RED) {
                set_color(parent_of(x), BLACK);
                set_color(y, BLACK);
                set_color(parent_of(parent_of(x)), RED);
                x = parent_of(parent_of(x));
            } else {
                if (x == left_of(parent_of(x))) {
                    x = parent_of(x);
                    rotate_right(map, x);
                }
                set_color(parent_of(x), BLACK);
                set_color(parent_of(parent_of(x)), RED);
                rotate_left(map, parent_of(parent_of(x)));
            }
        }
    }
    ptr(map[ROOT])[COLOR] = BLACK;
}

static void fix_after_deletion(int64_t *map, node_t x) {
    while (x != ptr(map[ROOT]) && color_of(x) == BLACK) {
        if (x == left_of(parent_of(x))) {
            node_t sib = right_of(parent_of(x));
            if (color_of(sib) == RED) {
                set_color(sib, BLACK);
                set_color(parent_of(x), RED);
                rotate_left(map, parent_of(x));
                sib = right_of(parent_of(x));
            }
            if (color_of(left_of(sib)) == BLACK && color_of(right_of(sib)) == BLACK) {
                set_color(sib, RED);
                x = parent_of(x);
            } else {
                if (color_of(right_of(sib)) == BLACK) {
                    set_color(left_of(sib), BLACK);
                    set_color(sib, RED);
                    rotate_right(map, sib);
                    sib = right_of(parent_of(x));
                }
                set_color(sib, color_of(parent_of(x)));
                set_color(parent_of(x), BLACK);
                set_color(right_of(sib), BLACK);
                rotate_left(map, parent_of(x));
                x = ptr(map[ROOT]);
            }
        } else {
            node_t sib = left_of(parent_of(x));
            if (color_of(sib) == RED) {
                set_color(sib, BLACK);
                set_color(parent_of(x), RED);
                rotate_right(map, parent_of(x));
                sib = left_of(parent_of(x));
            }
            if (color_of(right_of(sib)) == BLACK && color_of(left_of(sib)) == BLACK) {
                set_color(sib, RED);
                x = parent_of(x);
            } else {
                if (color_of(left_of(sib)) == BLACK) {
                    set_color(right_of(sib), BLACK);
                    set_color(sib, RED);
                    rotate_left(map, sib);
                    sib = left_of(parent_of(x));
                }
                set_color(sib, color_of(parent_of(x)));
                set_color(parent_of(x), BLACK);
                set_color(left_of(sib), BLACK);
                rotate_right(map, parent_of(x));
                x = ptr(map[ROOT]);
            }
        }
    }
    set_color(x, BLACK);
}

/* The in-order successor and predecessor, or null. */
int64_t pumpkin_tree_next(int64_t at) {
    node_t t = ptr(at);
    if (!t) return 0;
    if (t[RIGHT]) {
        node_t p = ptr(t[RIGHT]);
        while (p[LEFT]) p = ptr(p[LEFT]);
        return word(p);
    }
    node_t p = ptr(t[PARENT]), ch = t;
    while (p && ch == ptr(p[RIGHT])) {
        ch = p;
        p = ptr(p[PARENT]);
    }
    return word(p);
}

static int64_t previous(int64_t at) {
    node_t t = ptr(at);
    if (!t) return 0;
    if (t[LEFT]) {
        node_t p = ptr(t[LEFT]);
        while (p[RIGHT]) p = ptr(p[RIGHT]);
        return word(p);
    }
    node_t p = ptr(t[PARENT]), ch = t;
    while (p && ch == ptr(p[LEFT])) {
        ch = p;
        p = ptr(p[PARENT]);
    }
    return word(p);
}

/* The first node, or with `last` the last one. */
int64_t pumpkin_tree_first(int64_t map, int64_t last) {
    node_t p = ptr(ptr(map)[ROOT]);
    if (p) while (p[last ? RIGHT : LEFT]) p = ptr(p[last ? RIGHT : LEFT]);
    return word(p);
}

/* `getEntry`: the node of `key`, or null. */
int64_t pumpkin_tree_find(int64_t map, int64_t key, pumpkin_compare compare, int64_t status,
                          int64_t arena) {
    node_t p = ptr(ptr(map)[ROOT]);
    while (p) {
        int64_t cmp = compare(map, key, p[KEY], status, arena);
        if (failed(status)) return 0;
        if (cmp < 0) p = ptr(p[LEFT]);
        else if (cmp > 0) p = ptr(p[RIGHT]);
        else return word(p);
    }
    return 0;
}

/* `getCeilingEntry` (mode 0), `getHigherEntry` (1), `getFloorEntry` (2) and
 * `getLowerEntry` (3). Floor and lower are ceiling and higher with the order reversed. */
int64_t pumpkin_tree_near(int64_t map, int64_t key, int64_t mode, pumpkin_compare compare,
                          int64_t status, int64_t arena) {
    node_t p = ptr(ptr(map)[ROOT]);
    int up = mode < 2, strict = (int)(mode & 1);
    int toward = up ? LEFT : RIGHT, away = up ? RIGHT : LEFT;
    while (p) {
        int64_t cmp = compare(map, key, p[KEY], status, arena);
        if (failed(status)) return 0;
        if (!up) cmp = -cmp;
        if (cmp < 0) {
            if (!p[toward]) return word(p);
            p = ptr(p[toward]);
        } else if (cmp > 0 || strict) {
            if (!p[away]) return up ? pumpkin_tree_next(word(p)) : previous(word(p));
            p = ptr(p[away]);
        } else {
            return word(p);
        }
    }
    return 0;
}

/* `put(key, value, replaceOld)`: the old value, or null after inserting. */
int64_t pumpkin_tree_put(int64_t map, int64_t key, int64_t value, int64_t only,
                         pumpkin_compare compare, int64_t node_id, int64_t status,
                         int64_t arena) {
    int64_t *m = ptr(map);
    node_t t = ptr(m[ROOT]), parent = 0;
    int64_t cmp = 0;
    if (!t) {
        /* `addEntryToEmptyMap` checks the key's type and nullness. */
        compare(map, key, key, status, arena);
        if (failed(status)) return 0;
    }
    while (t) {
        parent = t;
        cmp = compare(map, key, t[KEY], status, arena);
        if (failed(status)) return 0;
        if (cmp < 0) {
            t = ptr(t[LEFT]);
        } else if (cmp > 0) {
            t = ptr(t[RIGHT]);
        } else {
            int64_t old = t[VALUE];
            if (!only || !old) t[VALUE] = value;
            return old;
        }
    }
    node_t e = ptr(take(ptr(arena), NODE_WORDS * 8));
    if (!e) {
        *(int32_t *)(intptr_t)status = ARENA_FULL;
        return 0;
    }
    e[0] = node_id;
    e[COLOR] = BLACK;
    e[KEY] = key;
    e[VALUE] = value;
    e[PARENT] = word(parent);
    if (!parent) {
        m[ROOT] = word(e);
    } else {
        if (cmp < 0) parent[LEFT] = word(e);
        else parent[RIGHT] = word(e);
        fix_after_insertion(m, e);
    }
    m[SIZE]++;
    m[MODS]++;
    return 0;
}

/* `deleteEntry`: a node with two children takes its successor's key and value, and the
 * successor leaves the tree, as in the JDK. */
void pumpkin_tree_delete(int64_t map, int64_t at) {
    int64_t *m = ptr(map);
    node_t p = ptr(at);
    m[MODS]++;
    m[SIZE]--;
    if (p[LEFT] && p[RIGHT]) {
        node_t s = ptr(pumpkin_tree_next(at));
        p[KEY] = s[KEY];
        p[VALUE] = s[VALUE];
        p = s;
    }
    node_t replacement = ptr(p[LEFT] ? p[LEFT] : p[RIGHT]);
    if (replacement) {
        replacement[PARENT] = p[PARENT];
        if (!p[PARENT]) m[ROOT] = word(replacement);
        else if (p == ptr(ptr(p[PARENT])[LEFT])) ptr(p[PARENT])[LEFT] = word(replacement);
        else ptr(p[PARENT])[RIGHT] = word(replacement);
        p[LEFT] = p[RIGHT] = p[PARENT] = 0;
        if (p[COLOR] == BLACK) fix_after_deletion(m, replacement);
    } else if (!p[PARENT]) {
        m[ROOT] = 0;
    } else {
        if (p[COLOR] == BLACK) fix_after_deletion(m, p);
        if (p[PARENT]) {
            if (p == ptr(ptr(p[PARENT])[LEFT])) ptr(p[PARENT])[LEFT] = 0;
            else if (p == ptr(ptr(p[PARENT])[RIGHT])) ptr(p[PARENT])[RIGHT] = 0;
            p[PARENT] = 0;
        }
    }
}

/* Natural order of the boxes, by kind: Integer and Long as `compare`, Short, Byte and
 * Character as the difference, Boolean false before true. */
int64_t pumpkin_compare_box(int64_t kind, int64_t a, int64_t b) {
    if (kind == 1) {
        int64_t x = ptr(a)[1], y = ptr(b)[1];
        return x < y ? -1 : x > y;
    }
    int32_t x = *(int32_t *)(intptr_t)(a + 8), y = *(int32_t *)(intptr_t)(b + 8);
    switch (kind) {
    case 0: return x < y ? -1 : x > y;
    case 5: return x == y ? 0 : (x ? 1 : -1);
    default: return (int64_t)x - (int64_t)y;
    }
}

/* `String.compareTo`: the first differing unit, or the length difference. */
int64_t pumpkin_compare_string(int64_t a, int64_t b) {
    int64_t x = ptr(a)[1], y = ptr(b)[1];
    int32_t lx = *(int32_t *)(intptr_t)x, ly = *(int32_t *)(intptr_t)y;
    const uint16_t *ux = (const uint16_t *)(intptr_t)(x + 8);
    const uint16_t *uy = (const uint16_t *)(intptr_t)(y + 8);
    int32_t n = lx < ly ? lx : ly;
    for (int32_t k = 0; k < n; k++) {
        if (ux[k] != uy[k]) return (int64_t)ux[k] - (int64_t)uy[k];
    }
    return (int64_t)lx - (int64_t)ly;
}

/* java.lang.String methods over the module's strings: [id, char[]], the array
 * [length i32, tag i32, units...]. `op` picks the method; `a` and `b` are its arguments (int
 * arguments sign-extended); strings it makes go to the arena with the string's id and the
 * char array's tag. Case changes outside ASCII depend on Unicode tables and the locale, so
 * they report UNSUPPORTED (11), as does a CharSequence that is not a string. */

enum {
    STATUS_NPE = 2,
    STATUS_ILLEGAL_ARGUMENT = 9,
    STATUS_STRING_INDEX = 8,
    STATUS_UNSUPPORTED = 11,
    STATUS_NUMBER_FORMAT = 17
};

/* A failed cast under PUMPKIN_AOT_TRACE_CASTS: the object's first words and the addresses of the
 * module's code the stack holds, as offsets into the library, the latest call first. */
extern __attribute__((visibility("hidden"))) char __ehdr_start, etext;
void pumpkin_cast_failed(int64_t object, int64_t site) {
    static int left = 2000;
    if (left <= 0) return;
    left--;
    pthread_attr_t thread;
    void *lowest;
    size_t size;
    if (pthread_getattr_np(pthread_self(), &thread)) return;
    pthread_attr_getstack(&thread, &lowest, &size);
    pthread_attr_destroy(&thread);
    const volatile uintptr_t *top = (void *)((char *)lowest + size);
    char text[2048];
    int at = snprintf(text, sizeof text, "CAST SITE %lld %#llx", (long long)site, (unsigned long long)object);
    for (int i = 0; i < 5; i++)
        at += snprintf(text + at, sizeof text - (size_t)at, " %#llx", (unsigned long long)ptr(object)[i]);
    at += snprintf(text + at, sizeof text - (size_t)at, " desde");
    const volatile uintptr_t *stack = __builtin_frame_address(0);
    uintptr_t base = (uintptr_t)&__ehdr_start, end = (uintptr_t)&etext;
    for (int i = 0; i < 2048 && stack + i < top && at < (int)sizeof text - 24; i++)
        if (stack[i] > base && stack[i] < end)
            at += snprintf(text + at, sizeof text - (size_t)at, " %llx", (unsigned long long)(stack[i] - base));
    fprintf(stderr, "%s\n", text);
}

/* The module's last refusal site (see `REFUSAL_SITE`): the runtime's own refusals store the
 * negated line of this file, so a traced run can name them too. Module data is unaligned. */
extern int64_t pumpkin_aot_refusal_site;
static void set_status_at(int64_t status, int code, int line) {
    if (code == STATUS_UNSUPPORTED) {
        int64_t site = -line;
        memcpy(&pumpkin_aot_refusal_site, &site, sizeof site);
    }
    *(int32_t *)(intptr_t)status = code;
}
#define set_status(status, code) set_status_at((status), (code), __LINE__)
static int32_t length_of(int64_t s) { return *(int32_t *)(intptr_t)ptr(s)[1]; }
static const uint16_t *units_of(int64_t s) { return (const uint16_t *)(intptr_t)(ptr(s)[1] + 8); }

static int64_t allocate(int64_t arena, int64_t status, int64_t bytes) {
    int64_t at = take(ptr(arena), (bytes + 7) & ~7LL);
    if (!at) set_status(status, ARENA_FULL);
    return at;
}

/* A char[] of `count` units, or 0 with the status set. */
static int64_t new_chars(int64_t count, int64_t status, int64_t arena, int64_t tag) {
    int64_t array = allocate(arena, status, 8 + 2 * count);
    if (!array) return 0;
    *(int32_t *)(intptr_t)array = (int32_t)count;
    *(int32_t *)(intptr_t)(array + 4) = (int32_t)tag;
    return array;
}

/* A string of `count` units copied from `from`. */
static int64_t new_string(const uint16_t *from, int64_t count, int64_t status, int64_t arena,
                          int64_t id, int64_t tag) {
    int64_t array = new_chars(count, status, arena, tag);
    if (!array) return 0;
    int64_t object = allocate(arena, status, 16);
    if (!object) return 0;
    if (count) memcpy((void *)(intptr_t)(array + 8), from, (size_t)count * 2);
    ptr(object)[0] = id;
    ptr(object)[1] = array;
    return object;
}

/* Character.isWhitespace for a char. */
static int whitespace(uint16_t c) {
    if ((c >= 0x09 && c <= 0x0D) || (c >= 0x1C && c <= 0x20)) return 1;
    return c == 0x1680 || (c >= 0x2000 && c <= 0x2006) || (c >= 0x2008 && c <= 0x200A) ||
           c == 0x2028 || c == 0x2029 || c == 0x205F || c == 0x3000;
}

static int64_t index_of_char(const uint16_t *u, int32_t n, int64_t ch, int64_t from) {
    if (from < 0) from = 0;
    if (ch >= 0 && ch < 0x10000) {
        for (int64_t i = from; i < n; i++)
            if (u[i] == ch) return i;
        return -1;
    }
    if (ch < 0x10000 || ch > 0x10FFFF) return -1;
    uint16_t hi = (uint16_t)(0xD800 + ((ch - 0x10000) >> 10)), lo = (uint16_t)(0xDC00 + ((ch - 0x10000) & 0x3FF));
    for (int64_t i = from; i + 1 < n; i++)
        if (u[i] == hi && u[i + 1] == lo) return i;
    return -1;
}

static int64_t last_index_of_char(const uint16_t *u, int32_t n, int64_t ch, int64_t from) {
    if (from >= n) from = n - 1;
    if (ch >= 0 && ch < 0x10000) {
        for (int64_t i = from; i >= 0; i--)
            if (u[i] == ch) return i;
        return -1;
    }
    if (ch < 0x10000 || ch > 0x10FFFF) return -1;
    uint16_t hi = (uint16_t)(0xD800 + ((ch - 0x10000) >> 10)), lo = (uint16_t)(0xDC00 + ((ch - 0x10000) & 0x3FF));
    if (from >= n - 1) from = n - 2;
    for (int64_t i = from; i >= 0; i--)
        if (u[i] == hi && u[i + 1] == lo) return i;
    return -1;
}

static int64_t index_of_string(const uint16_t *u, int32_t n, const uint16_t *v, int32_t m,
                               int64_t from) {
    if (from < 0) from = 0;
    if (from >= n) return m == 0 ? n : -1;
    if (m == 0) return from;
    for (int64_t i = from; i + m <= n; i++)
        if (!memcmp(u + i, v, (size_t)m * 2)) return i;
    return -1;
}

static int64_t last_index_of_string(const uint16_t *u, int32_t n, const uint16_t *v, int32_t m,
                                    int64_t from) {
    int64_t right = (int64_t)n - m;
    if (from > right) from = right;
    if (from < 0) return -1;
    for (int64_t i = from; i >= 0; i--)
        if (!memcmp(u + i, v, (size_t)m * 2)) return i;
    return -1;
}

static int starts_with(const uint16_t *u, int32_t n, const uint16_t *v, int32_t m, int64_t at) {
    if (at < 0 || at > (int64_t)n - m) return 0;
    return !memcmp(u + at, v, (size_t)m * 2);
}

/* The tag of a String[]: Element::Ref plus one, as the frontend's header has it. */
enum { REF_ARRAY_TAG = 9 };

/* The units a regex matches when it is literal, written to `out`: units that are no
 * metacharacter, each of them or a backslash and one that is no letter or digit, or a class of
 * one unit, "[c]". -1 for any other regex, which needs java.util.regex. */
static int32_t literal_text(int64_t regex, uint16_t *out) {
    int32_t m = length_of(regex), k = 0;
    const uint16_t *v = units_of(regex);
    if (m == 3 && v[0] == '[' && v[2] == ']' && v[1] != '^' && v[1] != '\\' && v[1] != '[' &&
        v[1] != ']' && v[1] != '&') {
        out[0] = v[1];
        return 1;
    }
    for (int32_t i = 0; i < m; i++) {
        if (v[i] == '\\' && i + 1 < m &&
            !((v[i + 1] >= '0' && v[i + 1] <= '9') || (v[i + 1] >= 'a' && v[i + 1] <= 'z') ||
              (v[i + 1] >= 'A' && v[i + 1] <= 'Z'))) {
            out[k++] = v[++i];
            continue;
        }
        if (v[i] < 0x80 && strchr(".$|()[]{}^?*+\\", (char)v[i])) return -1;
        out[k++] = v[i];
    }
    return k ? k : -1;
}

/* String.split(regex, limit) for a literal regex, as the JDK's: with limit > 0 at most `limit`
 * parts, the last one the rest; with 0 the trailing empty strings go; below 0 they stay. A
 * string without the literal is itself. */
static int64_t split(int64_t s, const uint16_t *u, int32_t n, int64_t regex, int64_t limit,
                     int64_t status, int64_t arena, int64_t id, int64_t tag) {
    uint16_t text[length_of(regex) + 1];
    int32_t m = literal_text(regex, text);
    if (m < 0) {
        set_status(status, STATUS_UNSUPPORTED);
        return 0;
    }
    /* Where the literal matches, left to right without overlapping, as the regex does. */
    #define AT(i) ((i) + m <= n && !memcmp(u + (i), text, (size_t)m * 2))
    int32_t found = 0;
    for (int32_t i = 0; i < n;)
        if (AT(i)) found++, i += m;
        else i++;
    if (!found) {
        int64_t array = allocate(arena, status, 16);
        if (!array) return 0;
        *(int32_t *)(intptr_t)array = 1;
        *(int32_t *)(intptr_t)(array + 4) = REF_ARRAY_TAG;
        ptr(array + 8)[0] = s;
        return array;
    }
    /* Each part's start and end; a limited split stops cutting at its last part. */
    int32_t starts[found + 1], ends[found + 1];
    int32_t parts = 0, from = 0;
    for (int32_t i = 0; i < n;) {
        if (!AT(i)) {
            i++;
            continue;
        }
        if (limit > 0 && parts >= limit - 1) break;
        starts[parts] = from;
        ends[parts++] = i;
        from = i += m;
    }
    #undef AT
    starts[parts] = from;
    ends[parts++] = n;
    int32_t kept = parts;
    if (limit == 0)
        while (kept > 0 && ends[kept - 1] == starts[kept - 1]) kept--;
    int64_t array = allocate(arena, status, 8 + 8 * (int64_t)kept);
    if (!array) return 0;
    *(int32_t *)(intptr_t)array = kept;
    *(int32_t *)(intptr_t)(array + 4) = REF_ARRAY_TAG;
    for (int32_t k = 0; k < kept; k++) {
        int64_t part = new_string(u + starts[k], ends[k] - starts[k], status, arena, id, tag);
        if (!part) return 0;
        ptr(array + 8)[k] = part;
    }
    return array;
}

/* The first unit of each run of ten decimal digits `Character.digit(c, 10)` takes in the BMP
 * (JDK 25), from 0 to 9. */
static const uint16_t DIGIT_RUNS[] = {
    0x0030, 0x0660, 0x06f0, 0x07c0, 0x0966, 0x09e6, 0x0a66, 0x0ae6, 0x0b66, 0x0be6, 0x0c66, 0x0ce6,
    0x0d66, 0x0de6, 0x0e50, 0x0ed0, 0x0f20, 0x1040, 0x1090, 0x17e0, 0x1810, 0x1946, 0x19d0, 0x1a80,
    0x1a90, 0x1b50, 0x1bb0, 0x1c40, 0x1c50, 0xa620, 0xa8d0, 0xa900, 0xa9d0, 0xa9f0, 0xaa50, 0xabf0,
    0xff10};

static int decimal_digit(uint16_t c) {
    for (size_t k = 0; k < sizeof DIGIT_RUNS / sizeof DIGIT_RUNS[0]; k++)
        if (c >= DIGIT_RUNS[k] && c < DIGIT_RUNS[k] + 10) return c - DIGIT_RUNS[k];
    return -1;
}

/* A unit's value as `Character.digit(c, radix)`: decimal digits of any script, ASCII and
 * fullwidth Latin letters; -1 when it is none below `radix`. */
static int radix_digit(uint16_t c, int radix) {
    int d = decimal_digit(c);
    if (d < 0) {
        if (c >= 'a' && c <= 'z') d = c - 'a' + 10;
        else if (c >= 'A' && c <= 'Z') d = c - 'A' + 10;
        else if (c >= 0xFF41 && c <= 0xFF5A) d = c - 0xFF41 + 10;
        else if (c >= 0xFF21 && c <= 0xFF3A) d = c - 0xFF21 + 10;
    }
    return d < radix ? d : -1;
}

/* Integer.parseInt(s, radix): the JDK's loop, which accumulates negatively; null, an empty
 * string, a lone sign, a unit that is no digit, overflow and a radix outside 2..36 are
 * NumberFormatException. */
static int64_t parse_int_radix(int64_t s, int64_t radix, int64_t status) {
    if (!s || radix < 2 || radix > 36) goto bad;
    int32_t n = length_of(s), i = 0;
    const uint16_t *u = units_of(s);
    if (!n) goto bad;
    int negative = 0;
    int32_t limit = -INT32_MAX;
    if (u[0] < '0') {
        if (u[0] == '-') {
            negative = 1;
            limit = INT32_MIN;
        } else if (u[0] != '+') goto bad;
        if (n == 1) goto bad;
        i = 1;
    }
    int32_t multmin = limit / (int32_t)radix, result = 0;
    while (i < n) {
        int digit = radix_digit(u[i++], (int)radix);
        if (digit < 0 || result < multmin) goto bad;
        result *= (int32_t)radix;
        if (result < limit + digit) goto bad;
        result -= digit;
    }
    return negative ? result : -result;
bad:
    set_status(status, STATUS_NUMBER_FORMAT);
    return 0;
}

/* Integer.parseInt(s). */
static int64_t parse_int(int64_t s, int64_t status) { return parse_int_radix(s, 10, status); }

static int hex_digit(uint16_t c) {
    return (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f') || (c >= 'A' && c <= 'F');
}

/* The bits of a decimal or hexadecimal number from u[i] to before u[n] (its sign before i),
 * as `FloatingDecimal` reads it, or 0 when it is not one. */
static int number_bits(const uint16_t *u, int32_t i, int32_t n, int64_t *bits, int as_float) {
    /* The number without its suffix, in ASCII for strtod. */
    int32_t end = n;
    if (end > i && (u[end - 1] == 'f' || u[end - 1] == 'F' || u[end - 1] == 'd' || u[end - 1] == 'D'))
        end--;
    if (end <= i) return 0;
    char text[end + 1];
    for (int32_t j = 0; j < end; j++) {
        if (u[j] > 0x7f) return 0;
        text[j] = (char)u[j];
    }
    text[end] = 0;
    int32_t j = i, digits = 0;
    if (end - j > 1 && u[j] == '0' && (u[j + 1] == 'x' || u[j + 1] == 'X')) {
        j += 2;
        while (j < end && hex_digit(u[j])) j++, digits++;
        if (j < end && u[j] == '.') {
            j++;
            while (j < end && hex_digit(u[j])) j++, digits++;
        }
        if (!digits || j >= end || (u[j] != 'p' && u[j] != 'P')) return 0;
    } else {
        while (j < end && u[j] >= '0' && u[j] <= '9') j++, digits++;
        if (j < end && u[j] == '.') {
            j++;
            while (j < end && u[j] >= '0' && u[j] <= '9') j++, digits++;
        }
        if (!digits) return 0;
        if (j < end && u[j] != 'e' && u[j] != 'E') return 0;
    }
    if (j < end) {
        j++;
        if (j < end && (u[j] == '-' || u[j] == '+')) j++;
        int32_t exponent = j;
        while (j < end && u[j] >= '0' && u[j] <= '9') j++;
        if (j == exponent || j != end) return 0;
    }
    if (as_float) {
        /* Float.parseFloat rounds once, to the nearest float, as strtof does. */
        float single = strtof(text, 0);
        int32_t low;
        memcpy(&low, &single, 4);
        *bits = (int64_t)(uint32_t)low;
        return 1;
    }
    double value = strtod(text, 0);
    memcpy(bits, &value, 8);
    return 1;
}

/* Double.parseDouble(s), as `FloatingDecimal.readJavaFormatString`: the string trimmed of units
 * up to ' ', an optional sign, then `NaN`, `Infinity`, a hexadecimal number with its binary
 * exponent or a decimal one, and at most one of fFdD at the end. strtod rounds the number,
 * correctly as the JDK does. Anything else is NumberFormatException. The bits come back. */
static int64_t parse_number(int64_t s, int64_t status, int as_float) {
    int32_t n = length_of(s), from = 0;
    const uint16_t *u = units_of(s);
    while (from < n && u[from] <= ' ') from++;
    while (n > from && u[n - 1] <= ' ') n--;
    u += from;
    n -= from;
    if (!n) goto bad;
    int32_t i = 0;
    int negative = 0;
    if (u[0] == '-' || u[0] == '+') {
        negative = u[0] == '-';
        i = 1;
    }
    static const char nan[] = "NaN", infinity[] = "Infinity";
    if (i < n && (u[i] == 'N' || u[i] == 'I')) {
        const char *word = u[i] == 'N' ? nan : infinity;
        int32_t k = (int32_t)strlen(word);
        if (n - i != k) goto bad;
        for (int32_t j = 0; j < k; j++)
            if (u[i + j] != (uint16_t)word[j]) goto bad;
        if (as_float) {
            if (word == nan) return 0x7fc00000LL;
            return negative ? 0xff800000LL : 0x7f800000LL;
        }
        double value = word == nan ? NAN : (negative ? -INFINITY : INFINITY);
        int64_t bits;
        memcpy(&bits, &value, 8);
        return word == nan ? 0x7ff8000000000000LL : bits;
    }
    int64_t bits;
    if (number_bits(u, i, n, &bits, as_float)) return bits;
bad:
    set_status(status, STATUS_NUMBER_FORMAT);
    return 0;
}

static int64_t parse_double(int64_t s, int64_t status) { return parse_number(s, status, 0); }
static int64_t parse_float(int64_t s, int64_t status) { return parse_number(s, status, 1); }

/* String.format with `%s` of strings or null, `%%` and `%n`: the JDK's output for those. */
static int64_t string_format(const uint16_t *u, int32_t n, int64_t args, int64_t status, int64_t arena,
                      int64_t id, int64_t tag) {
    int32_t count = args ? *(int32_t *)(intptr_t)args : 0;
    int64_t length = 0;
    for (int pass = 0; pass < 2; pass++) {
        int64_t array = 0;
        if (pass) {
            array = new_chars(length, status, arena, tag);
            if (!array) return 0;
        }
        uint16_t *out = pass ? (uint16_t *)(intptr_t)(array + 8) : 0;
        int64_t at = 0;
        int32_t next = 0;
        for (int32_t i = 0; i < n; i++) {
            if (u[i] != '%') {
                if (pass) out[at] = u[i];
                at++;
                continue;
            }
            if (++i == n) goto unsupported;
            if (u[i] == '%' || u[i] == 'n') {
                if (pass) out[at] = u[i] == '%' ? '%' : '\n';
                at++;
                continue;
            }
            if (u[i] != 's' || next >= count) goto unsupported;
            int64_t value = ptr(args + 8)[next++];
            static const uint16_t null_units[] = {'n', 'u', 'l', 'l'};
            if (value && ptr(value)[0] != id) goto unsupported;
            int32_t k = value ? length_of(value) : 4;
            const uint16_t *v = value ? units_of(value) : null_units;
            if (pass) memcpy(out + at, v, (size_t)k * 2);
            at += k;
        }
        if (!pass) {
            length = at;
            continue;
        }
        int64_t object = allocate(arena, status, 16);
        if (!object) return 0;
        ptr(object)[0] = id;
        ptr(object)[1] = array;
        return object;
    }
unsupported:
    set_status(status, STATUS_UNSUPPORTED);
    return 0;
}

/* A conservative check of Java's regex syntax: 1 only for a regex built from literals, the
 * escapes below, '.', anchors, simple classes, groups (plain, non-capturing, named, lookahead
 * and inline flags), alternation and one quantifier per atom, all of which java.util.regex
 * compiles. 0 means unknown, never invalid: the caller reports UNSUPPORTED. */
typedef struct {
    const uint16_t *u;
    int32_t n, i;
    /* Group names so far, as (start, length): Java refuses a name twice. */
    int32_t names[16][2], named;
} regex_reader;

static int regex_alpha(uint16_t c) { return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z'); }
static int regex_digit(uint16_t c) { return c >= '0' && c <= '9'; }
/* An ASCII unit of `set`; the terminator is never one. */
static int regex_in(uint16_t c, const char *set) { return c && c < 0x80 && strchr(set, (char)c); }

/* After a backslash: a non-alphanumeric unit, or a known letter escape. */
static int regex_escape(regex_reader *r, int in_class) {
    if (r->i >= r->n) return 0;
    uint16_t c = r->u[r->i++];
    if (!regex_alpha(c) && !regex_digit(c)) return 1;
    if (regex_in(c, "dDsSwWnrtfvhH")) return 1;
    return !in_class && regex_in(c, "bB");
}

static int regex_class(regex_reader *r) {
    if (r->i < r->n && r->u[r->i] == '^') r->i++;
    if (r->i >= r->n || r->u[r->i] == ']') return 0;
    while (r->i < r->n && r->u[r->i] != ']') {
        uint16_t c = r->u[r->i];
        if (c == '[' || c == '&') return 0;
        if (c == '\\') {
            r->i++;
            if (!regex_escape(r, 1)) return 0;
            continue;
        }
        r->i++;
        if (r->i + 1 < r->n && r->u[r->i] == '-' && r->u[r->i + 1] != ']') {
            uint16_t to = r->u[r->i + 1];
            if (to == '[' || to == '\\' || to == '&' || to < c) return 0;
            r->i += 2;
        }
    }
    if (r->i >= r->n) return 0;
    r->i++;
    return 1;
}

static int regex_alternation(regex_reader *r, int depth);

/* After '(': 1 for a group a quantifier may follow, 2 for one it may not, 0 for unknown. */
static int regex_group(regex_reader *r, int depth) {
    int result = 1;
    if (r->i < r->n && r->u[r->i] == '?') {
        r->i++;
        if (r->i >= r->n) return 0;
        uint16_t c = r->u[r->i];
        if (c == ':') {
            r->i++;
        } else if (c == '=' || c == '!') {
            r->i++;
            result = 2;
        } else if (c == '<') {
            r->i++;
            int32_t start = r->i;
            if (r->i >= r->n || !regex_alpha(r->u[r->i])) return 0;
            while (r->i < r->n && (regex_alpha(r->u[r->i]) || regex_digit(r->u[r->i]))) r->i++;
            if (r->i >= r->n || r->u[r->i] != '>') return 0;
            int32_t length = r->i - start;
            for (int32_t k = 0; k < r->named; k++) {
                if (r->names[k][1] == length &&
                    !memcmp(r->u + r->names[k][0], r->u + start, (size_t)length * 2))
                    return 0;
            }
            if (r->named == 16) return 0;
            r->names[r->named][0] = start;
            r->names[r->named][1] = length;
            r->named++;
            r->i++;
        } else {
            /* Inline flags, alone "(?i)" or over a group "(?i:...)". */
            int any = 0;
            while (r->i < r->n && regex_in(r->u[r->i], "imsuUd-")) {
                r->i++;
                any = 1;
            }
            if (!any || r->i >= r->n) return 0;
            if (r->u[r->i] == ')') {
                r->i++;
                return 2;
            }
            if (r->u[r->i] != ':') return 0;
            r->i++;
        }
    }
    if (!regex_alternation(r, depth + 1)) return 0;
    if (r->i >= r->n || r->u[r->i] != ')') return 0;
    r->i++;
    return result;
}

static int regex_quantifier(regex_reader *r) {
    uint16_t c = r->u[r->i];
    if (c == '*' || c == '+' || c == '?') {
        r->i++;
    } else {
        r->i++;
        int64_t low = 0, high = 0, digits = 0;
        while (r->i < r->n && regex_digit(r->u[r->i]) && digits < 6) {
            low = low * 10 + (r->u[r->i++] - '0');
            digits++;
        }
        if (!digits) return 0;
        if (r->i < r->n && r->u[r->i] == ',') {
            r->i++;
            digits = 0;
            while (r->i < r->n && regex_digit(r->u[r->i]) && digits < 6) {
                high = high * 10 + (r->u[r->i++] - '0');
                digits++;
            }
            if (digits && high < low) return 0;
        }
        if (r->i >= r->n || r->u[r->i] != '}') return 0;
        r->i++;
    }
    if (r->i < r->n && (r->u[r->i] == '?' || r->u[r->i] == '+')) r->i++;
    return !(r->i < r->n && regex_in(r->u[r->i], "*+?{"));
}

static int regex_alternation(regex_reader *r, int depth) {
    if (depth > 32) return 0;
    for (;;) {
        while (r->i < r->n && r->u[r->i] != '|' && r->u[r->i] != ')') {
            uint16_t c = r->u[r->i++];
            int quantifiable = 1;
            if (c == '\\') {
                if (!regex_escape(r, 0)) return 0;
            } else if (c == '[') {
                if (!regex_class(r)) return 0;
            } else if (c == '(') {
                int group = regex_group(r, depth);
                if (!group) return 0;
                quantifiable = group == 1;
            } else if (c == '^' || c == '$') {
                quantifiable = 0;
            } else if (!c || regex_in(c, "*+?{}]")) {
                return 0;
            }
            if (r->i < r->n && regex_in(r->u[r->i], "*+?{")) {
                if (!quantifiable || !regex_quantifier(r)) return 0;
            }
        }
        if (r->i < r->n && r->u[r->i] == '|') {
            r->i++;
            continue;
        }
        return 1;
    }
}

/* Pattern.compile(regex, flags): [pattern id, regex, flags], when the flags are known and the
 * regex surely compiles; unknown flags throw IllegalArgumentException, as the JDK's. */
static int64_t pattern_compile(int64_t s, int64_t flags, int64_t pattern, int64_t status,
                               int64_t arena) {
    if (flags & ~0x1ffLL) {
        set_status(status, STATUS_ILLEGAL_ARGUMENT);
        return 0;
    }
    /* COMMENTS and CANON_EQ change what the regex means; LITERAL takes any text. */
    if (flags & 0x84) {
        set_status(status, STATUS_UNSUPPORTED);
        return 0;
    }
    if (!(flags & 0x10)) {
        regex_reader r = {units_of(s), length_of(s), 0, {{0}}, 0};
        if (!regex_alternation(&r, 0) || r.i != r.n) {
            set_status(status, STATUS_UNSUPPORTED);
            return 0;
        }
    }
    int64_t object = allocate(arena, status, 24);
    if (!object) return 0;
    ptr(object)[0] = pattern;
    ptr(object)[1] = s;
    ptr(object)[2] = flags;
    return object;
}

static uint16_t to_lower_bmp(uint16_t c) {
    if ((c >= 'A' && c <= 'Z') || (c >= 0x00C0 && c <= 0x00D6) || (c >= 0x00D8 && c <= 0x00DE))
        return (uint16_t)(c + 32);
    if (c == 0x0178) return 0x00FF;
    return c;
}

static uint16_t to_upper_bmp(uint16_t c) {
    if ((c >= 'a' && c <= 'z') || (c >= 0x00E0 && c <= 0x00F6) || (c >= 0x00F8 && c <= 0x00FE))
        return (uint16_t)(c - 32);
    if (c == 0x00FF) return 0x0178;
    return c;
}

int64_t pumpkin_string_op(int64_t op, int64_t s, int64_t a, int64_t b, int64_t status,
                          int64_t arena, int64_t id, int64_t tag) {
    /* Boolean.parseBoolean: "true" in any case, and null is false. */
    if (op == 26) {
        static const uint16_t true_units[] = {'t', 'r', 'u', 'e'};
        if (!s || length_of(s) != 4) return 0;
        for (int i = 0; i < 4; i++) {
            uint16_t c = units_of(s)[i];
            if ((c >= 'A' && c <= 'Z' ? c + 32 : c) != true_units[i]) return 0;
        }
        return 1;
    }
    if (op == 28) return parse_int(s, status);    /* Integer.parseInt, null included */
    if (op == 34) return parse_int_radix(s, a, status);
    if (op == 29) return parse_double(s, status); /* Double.parseDouble */
    if (op == 35) return parse_float(s, status);  /* Float.parseFloat */
    /* Pattern.compile: `b` carries the Pattern class id. */
    if (op == 32) return pattern_compile(s, 0, b, status, arena);
    if (op == 33) return pattern_compile(s, a, b, status, arena);
    int32_t n = length_of(s);
    const uint16_t *u = units_of(s);
    /* Operations whose first argument is a string refuse null, as the JDK's do. */
    int string_argument = op <= 7 || op == 18 || op == 25 || op == 30 || op == 36 || op == 38;
    if (string_argument && !a) {
        set_status(status, STATUS_NPE);
        return 0;
    }
    if (string_argument && ptr(a)[0] != id) {
        set_status(status, STATUS_UNSUPPORTED);
        return 0;
    }
    int32_t m = string_argument ? length_of(a) : 0;
    const uint16_t *v = string_argument ? units_of(a) : 0;
    switch (op) {
    case 0: return starts_with(u, n, v, m, 0);                   /* startsWith(String) */
    case 1: return starts_with(u, n, v, m, b);                   /* startsWith(String, int) */
    case 2: return starts_with(u, n, v, m, (int64_t)n - m);      /* endsWith */
    case 3: return index_of_string(u, n, v, m, 0);               /* indexOf(String) */
    case 4: return index_of_string(u, n, v, m, b);               /* indexOf(String, int) */
    case 5: return last_index_of_string(u, n, v, m, n);          /* lastIndexOf(String) */
    case 36: return last_index_of_string(u, n, v, m, b);         /* lastIndexOf(String, int) */
    case 6: return index_of_string(u, n, v, m, 0) >= 0;          /* contains */
    case 7: {                                                    /* compareTo */
        int32_t k = n < m ? n : m;
        for (int32_t i = 0; i < k; i++)
            if (u[i] != v[i]) return (int64_t)u[i] - (int64_t)v[i];
        return (int64_t)n - m;
    }
    case 38: {                                                   /* compareToIgnoreCase */
        int32_t k = n < m ? n : m;
        for (int32_t i = 0; i < k; i++) {
            uint16_t x = u[i], y = v[i];
            if (x == y) continue;
            x = to_lower_bmp(to_upper_bmp(x));
            y = to_lower_bmp(to_upper_bmp(y));
            if (x != y) return (int64_t)x - (int64_t)y;
        }
        return (int64_t)n - m;
    }
    case 8: {                                                    /* equalsIgnoreCase */
        if (a == s) return 1;
        if (!a) return 0;
        if (ptr(a)[0] != id) return 0;
        int32_t k = length_of(a);
        const uint16_t *w = units_of(a);
        if (k != n) return 0;
        for (int32_t i = 0; i < n; i++) {
            uint16_t x = u[i], y = w[i];
            if (x == y) continue;
            if (to_lower_bmp(to_upper_bmp(x)) != to_lower_bmp(to_upper_bmp(y))) return 0;
        }
        return 1;
    }
    case 9: return index_of_char(u, n, a, 0);                    /* indexOf(int) */
    case 10: return index_of_char(u, n, a, b);                   /* indexOf(int, int) */
    case 11: return last_index_of_char(u, n, a, (int64_t)n - 1); /* lastIndexOf(int) */
    case 37: return last_index_of_char(u, n, a, b);              /* lastIndexOf(int, int) */
    case 12: {                                                   /* isBlank */
        for (int32_t i = 0; i < n; i++)
            if (!whitespace(u[i])) return 0;
        return 1;
    }
    case 13:                                                     /* substring(int) */
    case 14: {                                                   /* substring(int, int) */
        int64_t end = op == 13 ? n : b;
        if (a < 0 || a > end || end > n) {
            set_status(status, STATUS_STRING_INDEX);
            return 0;
        }
        if (a == 0 && end == n) return s;
        return new_string(u + a, end - a, status, arena, id, tag);
    }
    case 15:                                                     /* trim */
    case 16: {                                                   /* strip */
        int32_t start = 0, end = n;
        if (op == 15) {
            while (start < end && u[start] <= ' ') start++;
            while (start < end && u[end - 1] <= ' ') end--;
        } else {
            while (start < end && whitespace(u[start])) start++;
            while (start < end && whitespace(u[end - 1])) end--;
        }
        if (start == 0 && end == n) return s;
        return new_string(u + start, end - start, status, arena, id, tag);
    }
    case 17:                                                     /* toLowerCase */
    case 19: {                                                   /* toUpperCase */
        int changed = 0;
        for (int32_t i = 0; i < n; i++) {
            uint16_t c = op == 17 ? to_lower_bmp(u[i]) : to_upper_bmp(u[i]);
            if (c != u[i]) {
                changed = 1;
                break;
            }
        }
        if (!changed) return s;
        int64_t made = new_string(u, n, status, arena, id, tag);
        if (!made) return 0;
        uint16_t *w = (uint16_t *)(intptr_t)(ptr(made)[1] + 8);
        for (int32_t i = 0; i < n; i++)
            w[i] = op == 17 ? to_lower_bmp(u[i]) : to_upper_bmp(u[i]);
        return made;
    }
    case 18: {                                                   /* concat */
        if (m == 0) return s;
        int64_t made = new_string(u, (int64_t)n + m, status, arena, id, tag);
        if (!made) return 0;
        memcpy((void *)(intptr_t)(ptr(made)[1] + 8 + 2 * (int64_t)n), v, (size_t)m * 2);
        return made;
    }
    case 20: {                                                   /* replace(char, char) */
        uint16_t from = (uint16_t)a, to = (uint16_t)b;
        if (from == to || index_of_char(u, n, from, 0) < 0) return s;
        int64_t made = new_string(u, n, status, arena, id, tag);
        if (!made) return 0;
        uint16_t *w = (uint16_t *)(intptr_t)(ptr(made)[1] + 8);
        for (int32_t i = 0; i < n; i++)
            if (w[i] == from) w[i] = to;
        return made;
    }
    case 21: {                                                   /* repeat */
        if (a < 0) {
            set_status(status, STATUS_ILLEGAL_ARGUMENT);
            return 0;
        }
        if (a == 1) return s;
        int64_t total = (int64_t)n * a;
        if (total > 0x7fffffff) {
            set_status(status, STATUS_UNSUPPORTED);
            return 0;
        }
        int64_t made = new_string(u, 0, status, arena, id, tag);
        if (!made) return 0;
        int64_t array = new_chars(total, status, arena, tag);
        if (!array) return 0;
        for (int64_t i = 0; i < a; i++)
            memcpy((void *)(intptr_t)(array + 8 + 2 * i * n), u, (size_t)n * 2);
        ptr(made)[1] = array;
        return made;
    }
    case 23:                                                     /* toLowerCase(Locale) */
    case 24:                                                     /* toUpperCase(Locale) */
        if (!a) {
            set_status(status, STATUS_NPE);
            return 0;
        }
        /* The locales the frontend has (ROOT, ENGLISH, US, UK) map ASCII alike. */
        return pumpkin_string_op(op == 23 ? 17 : 19, s, 0, 0, status, arena, id, tag);
    case 22: {                                                   /* toCharArray */
        int64_t array = new_chars(n, status, arena, tag);
        if (array && n) memcpy((void *)(intptr_t)(array + 8), u, (size_t)n * 2);
        return array;
    }
    case 25: return split(s, u, n, a, 0, status, arena, id, tag); /* split(String) */
    case 30: return split(s, u, n, a, b, status, arena, id, tag); /* split(String, int) */
    case 27: return string_format(u, n, a, status, arena, id, tag); /* String.format */
    case 31: {                                  /* replace(CharSequence, CharSequence) */
        if (!a || !b) {
            set_status(status, STATUS_NPE);
            return 0;
        }
        if (ptr(a)[0] != id || ptr(b)[0] != id) {
            set_status(status, STATUS_UNSUPPORTED);
            return 0;
        }
        int32_t m = length_of(a), r = length_of(b);
        const uint16_t *v = units_of(a), *w = units_of(b);
        /* An empty target matches before each unit and at the end, as the JDK's does. */
        int64_t count = 0;
        if (m == 0) {
            count = (int64_t)n + 1;
        } else {
            for (int64_t at = index_of_string(u, n, v, m, 0); at >= 0;
                 at = index_of_string(u, n, v, m, at + m))
                count++;
        }
        if (count == 0) return s;
        int64_t total = (int64_t)n + count * ((int64_t)r - m);
        if (total > 0x7fffffff) {
            set_status(status, STATUS_UNSUPPORTED);
            return 0;
        }
        int64_t made = new_string(u, 0, status, arena, id, tag);
        if (!made) return 0;
        int64_t array = new_chars(total, status, arena, tag);
        if (!array) return 0;
        uint16_t *out = (uint16_t *)(intptr_t)(array + 8);
        int64_t from = 0, put = 0;
        if (m == 0) {
            for (int32_t i = 0; i <= n; i++) {
                memcpy(out + put, w, (size_t)r * 2);
                put += r;
                if (i < n) out[put++] = u[i];
            }
        } else {
            for (int64_t at = index_of_string(u, n, v, m, 0); at >= 0;
                 at = index_of_string(u, n, v, m, at + m)) {
                memcpy(out + put, u + from, (size_t)(at - from) * 2);
                put += at - from;
                memcpy(out + put, w, (size_t)r * 2);
                put += r;
                from = at + m;
            }
            memcpy(out + put, u + from, (size_t)(n - from) * 2);
        }
        ptr(made)[1] = array;
        return made;
    }
    }
    set_status(status, STATUS_UNSUPPORTED);
    return 0;
}

/* java.util.Random: [id, seed, nextNextGaussian bits, haveNextNextGaussian], the 48-bit
 * linear congruential generator its specification fixes. Doubles and floats come back as
 * their bits. `op` picks the method; a negative bound is IllegalArgumentException (9). */

static const int64_t MULTIPLIER = 0x5DEECE66DLL, ADDEND = 0xBLL, MASK = (1LL << 48) - 1;
static int64_t uniquifier = 8682522807148012LL;

static int32_t next_bits(int64_t *r, int bits) {
    r[1] = (int64_t)(((uint64_t)r[1] * (uint64_t)MULTIPLIER + (uint64_t)ADDEND) & (uint64_t)MASK);
    return (int32_t)((uint64_t)r[1] >> (48 - bits));
}

static double next_double(int64_t *r) {
    int64_t high = (int64_t)next_bits(r, 26);
    return (double)((high << 27) + next_bits(r, 27)) * 0x1.0p-53;
}

static int64_t double_bits(double d) {
    int64_t bits;
    memcpy(&bits, &d, 8);
    return bits;
}

/* Math.nextAfter(double, double) and (float, double): NaN if either is, `direction` if equal. */
double pumpkin_next_after(double start, double direction) {
    if (start != start || direction != direction) return start + direction;
    if (start == direction) return direction;
    int64_t bits;
    memcpy(&bits, &start, 8);
    if (start == 0) bits = direction > 0 ? 1 : (int64_t)0x8000000000000001ULL;
    else bits += (start < direction) == (start > 0) ? 1 : -1;
    memcpy(&start, &bits, 8);
    return start;
}

float pumpkin_next_after_float(float start, double direction) {
    if (start != start || direction != direction) return start + (float)direction;
    if (start == direction) return (float)direction;
    int32_t bits;
    memcpy(&bits, &start, 4);
    if (start == 0) bits = direction > 0 ? 1 : (int32_t)0x80000001U;
    else bits += (start < direction) == (start > 0) ? 1 : -1;
    memcpy(&start, &bits, 4);
    return start;
}

int64_t pumpkin_random_op(int64_t op, int64_t self, int64_t a, int64_t b, int64_t status) {
    int64_t *r = ptr(self);
    switch (op) {
    case 0: /* Random(long), setSeed(long) */
        r[1] = (a ^ MULTIPLIER) & MASK;
        r[3] = 0;
        return 0;
    case 1: { /* Random(): seedUniquifier() ^ System.nanoTime() */
        uniquifier = (int64_t)((uint64_t)uniquifier * 1181783497276652981ULL);
        struct timespec now;
        clock_gettime(CLOCK_MONOTONIC, &now);
        int64_t nanos = (int64_t)now.tv_sec * 1000000000LL + now.tv_nsec;
        r[1] = ((uniquifier ^ nanos) ^ MULTIPLIER) & MASK;
        r[3] = 0;
        return 0;
    }
    case 2: return next_bits(r, 32); /* nextInt() */
    case 3: { /* nextInt(int bound) */
        int32_t bound = (int32_t)a;
        if (bound <= 0) {
            set_status(status, STATUS_ILLEGAL_ARGUMENT);
            return 0;
        }
        int32_t value = next_bits(r, 31), m = bound - 1;
        if ((bound & m) == 0) return (int32_t)(((int64_t)bound * value) >> 31);
        for (int32_t u = value; (int32_t)((uint32_t)u - (uint32_t)(value = u % bound) + (uint32_t)m) < 0;
             u = next_bits(r, 31)) {
        }
        return value;
    }
    case 4: { /* nextInt(int origin, int bound): RandomSupport.boundedNextInt */
        int32_t origin = (int32_t)a, bound = (int32_t)b;
        if (origin >= bound) {
            set_status(status, STATUS_ILLEGAL_ARGUMENT);
            return 0;
        }
        int32_t value = next_bits(r, 32);
        uint32_t n = (uint32_t)bound - (uint32_t)origin, m = n - 1;
        if ((n & m) == 0) return (int32_t)((value & m) + (uint32_t)origin);
        if ((int32_t)n > 0) {
            for (uint32_t u = (uint32_t)value >> 1;
                 (int32_t)(u + m - (uint32_t)(value = (int32_t)(u % n))) < 0;
                 u = (uint32_t)next_bits(r, 32) >> 1) {
            }
            return (int32_t)((uint32_t)value + (uint32_t)origin);
        }
        while (value < origin || value >= bound) value = next_bits(r, 32);
        return value;
    }
    case 5: { /* nextLong() */
        int64_t high = (int64_t)next_bits(r, 32);
        return (int64_t)((uint64_t)high << 32) + next_bits(r, 32);
    }
    case 6: return double_bits(next_double(r)); /* nextDouble() */
    case 7: { /* nextFloat() */
        float f = (float)next_bits(r, 24) / (float)(1 << 24);
        int32_t bits;
        memcpy(&bits, &f, 4);
        return bits;
    }
    case 8: return next_bits(r, 1) != 0; /* nextBoolean() */
    case 9: { /* nextGaussian(): the polar method, with StrictMath's log and sqrt */
        if (r[3]) {
            r[3] = 0;
            return r[2];
        }
        double v1, v2, s;
        do {
            v1 = 2 * next_double(r) - 1;
            v2 = 2 * next_double(r) - 1;
            s = v1 * v1 + v2 * v2;
        } while (s >= 1 || s == 0);
        double multiplier = sqrt(-2 * pumpkin_fdlibm_log(s) / s);
        r[2] = double_bits(v2 * multiplier);
        r[3] = 1;
        return double_bits(v1 * multiplier);
    }
    }
    set_status(status, STATUS_UNSUPPORTED);
    return 0;
}

/* Character.isLetterOrDigit: the code points Java 25's Character gives true for, as ranges
 * (generated from the JDK: Character.isLetterOrDigit over 0..0x10FFFF). */
static const int32_t LETTER_OR_DIGIT[][2] = {
    {0x30, 0x39}, {0x41, 0x5A}, {0x61, 0x7A}, {0xAA, 0xAA}, {0xB5, 0xB5}, {0xBA, 0xBA}, 
    {0xC0, 0xD6}, {0xD8, 0xF6}, {0xF8, 0x2C1}, {0x2C6, 0x2D1}, {0x2E0, 0x2E4}, {0x2EC, 0x2EC}, 
    {0x2EE, 0x2EE}, {0x370, 0x374}, {0x376, 0x377}, {0x37A, 0x37D}, {0x37F, 0x37F}, {0x386, 0x386}, 
    {0x388, 0x38A}, {0x38C, 0x38C}, {0x38E, 0x3A1}, {0x3A3, 0x3F5}, {0x3F7, 0x481}, {0x48A, 0x52F}, 
    {0x531, 0x556}, {0x559, 0x559}, {0x560, 0x588}, {0x5D0, 0x5EA}, {0x5EF, 0x5F2}, {0x620, 0x64A}, 
    {0x660, 0x669}, {0x66E, 0x66F}, {0x671, 0x6D3}, {0x6D5, 0x6D5}, {0x6E5, 0x6E6}, {0x6EE, 0x6FC}, 
    {0x6FF, 0x6FF}, {0x710, 0x710}, {0x712, 0x72F}, {0x74D, 0x7A5}, {0x7B1, 0x7B1}, {0x7C0, 0x7EA}, 
    {0x7F4, 0x7F5}, {0x7FA, 0x7FA}, {0x800, 0x815}, {0x81A, 0x81A}, {0x824, 0x824}, {0x828, 0x828}, 
    {0x840, 0x858}, {0x860, 0x86A}, {0x870, 0x887}, {0x889, 0x88E}, {0x8A0, 0x8C9}, {0x904, 0x939}, 
    {0x93D, 0x93D}, {0x950, 0x950}, {0x958, 0x961}, {0x966, 0x96F}, {0x971, 0x980}, {0x985, 0x98C}, 
    {0x98F, 0x990}, {0x993, 0x9A8}, {0x9AA, 0x9B0}, {0x9B2, 0x9B2}, {0x9B6, 0x9B9}, {0x9BD, 0x9BD}, 
    {0x9CE, 0x9CE}, {0x9DC, 0x9DD}, {0x9DF, 0x9E1}, {0x9E6, 0x9F1}, {0x9FC, 0x9FC}, {0xA05, 0xA0A}, 
    {0xA0F, 0xA10}, {0xA13, 0xA28}, {0xA2A, 0xA30}, {0xA32, 0xA33}, {0xA35, 0xA36}, {0xA38, 0xA39}, 
    {0xA59, 0xA5C}, {0xA5E, 0xA5E}, {0xA66, 0xA6F}, {0xA72, 0xA74}, {0xA85, 0xA8D}, {0xA8F, 0xA91}, 
    {0xA93, 0xAA8}, {0xAAA, 0xAB0}, {0xAB2, 0xAB3}, {0xAB5, 0xAB9}, {0xABD, 0xABD}, {0xAD0, 0xAD0}, 
    {0xAE0, 0xAE1}, {0xAE6, 0xAEF}, {0xAF9, 0xAF9}, {0xB05, 0xB0C}, {0xB0F, 0xB10}, {0xB13, 0xB28}, 
    {0xB2A, 0xB30}, {0xB32, 0xB33}, {0xB35, 0xB39}, {0xB3D, 0xB3D}, {0xB5C, 0xB5D}, {0xB5F, 0xB61}, 
    {0xB66, 0xB6F}, {0xB71, 0xB71}, {0xB83, 0xB83}, {0xB85, 0xB8A}, {0xB8E, 0xB90}, {0xB92, 0xB95}, 
    {0xB99, 0xB9A}, {0xB9C, 0xB9C}, {0xB9E, 0xB9F}, {0xBA3, 0xBA4}, {0xBA8, 0xBAA}, {0xBAE, 0xBB9}, 
    {0xBD0, 0xBD0}, {0xBE6, 0xBEF}, {0xC05, 0xC0C}, {0xC0E, 0xC10}, {0xC12, 0xC28}, {0xC2A, 0xC39}, 
    {0xC3D, 0xC3D}, {0xC58, 0xC5A}, {0xC5D, 0xC5D}, {0xC60, 0xC61}, {0xC66, 0xC6F}, {0xC80, 0xC80}, 
    {0xC85, 0xC8C}, {0xC8E, 0xC90}, {0xC92, 0xCA8}, {0xCAA, 0xCB3}, {0xCB5, 0xCB9}, {0xCBD, 0xCBD}, 
    {0xCDD, 0xCDE}, {0xCE0, 0xCE1}, {0xCE6, 0xCEF}, {0xCF1, 0xCF2}, {0xD04, 0xD0C}, {0xD0E, 0xD10}, 
    {0xD12, 0xD3A}, {0xD3D, 0xD3D}, {0xD4E, 0xD4E}, {0xD54, 0xD56}, {0xD5F, 0xD61}, {0xD66, 0xD6F}, 
    {0xD7A, 0xD7F}, {0xD85, 0xD96}, {0xD9A, 0xDB1}, {0xDB3, 0xDBB}, {0xDBD, 0xDBD}, {0xDC0, 0xDC6}, 
    {0xDE6, 0xDEF}, {0xE01, 0xE30}, {0xE32, 0xE33}, {0xE40, 0xE46}, {0xE50, 0xE59}, {0xE81, 0xE82}, 
    {0xE84, 0xE84}, {0xE86, 0xE8A}, {0xE8C, 0xEA3}, {0xEA5, 0xEA5}, {0xEA7, 0xEB0}, {0xEB2, 0xEB3}, 
    {0xEBD, 0xEBD}, {0xEC0, 0xEC4}, {0xEC6, 0xEC6}, {0xED0, 0xED9}, {0xEDC, 0xEDF}, {0xF00, 0xF00}, 
    {0xF20, 0xF29}, {0xF40, 0xF47}, {0xF49, 0xF6C}, {0xF88, 0xF8C}, {0x1000, 0x102A}, {0x103F, 0x1049}, 
    {0x1050, 0x1055}, {0x105A, 0x105D}, {0x1061, 0x1061}, {0x1065, 0x1066}, {0x106E, 0x1070}, {0x1075, 0x1081}, 
    {0x108E, 0x108E}, {0x1090, 0x1099}, {0x10A0, 0x10C5}, {0x10C7, 0x10C7}, {0x10CD, 0x10CD}, {0x10D0, 0x10FA}, 
    {0x10FC, 0x1248}, {0x124A, 0x124D}, {0x1250, 0x1256}, {0x1258, 0x1258}, {0x125A, 0x125D}, {0x1260, 0x1288}, 
    {0x128A, 0x128D}, {0x1290, 0x12B0}, {0x12B2, 0x12B5}, {0x12B8, 0x12BE}, {0x12C0, 0x12C0}, {0x12C2, 0x12C5}, 
    {0x12C8, 0x12D6}, {0x12D8, 0x1310}, {0x1312, 0x1315}, {0x1318, 0x135A}, {0x1380, 0x138F}, {0x13A0, 0x13F5}, 
    {0x13F8, 0x13FD}, {0x1401, 0x166C}, {0x166F, 0x167F}, {0x1681, 0x169A}, {0x16A0, 0x16EA}, {0x16F1, 0x16F8}, 
    {0x1700, 0x1711}, {0x171F, 0x1731}, {0x1740, 0x1751}, {0x1760, 0x176C}, {0x176E, 0x1770}, {0x1780, 0x17B3}, 
    {0x17D7, 0x17D7}, {0x17DC, 0x17DC}, {0x17E0, 0x17E9}, {0x1810, 0x1819}, {0x1820, 0x1878}, {0x1880, 0x1884}, 
    {0x1887, 0x18A8}, {0x18AA, 0x18AA}, {0x18B0, 0x18F5}, {0x1900, 0x191E}, {0x1946, 0x196D}, {0x1970, 0x1974}, 
    {0x1980, 0x19AB}, {0x19B0, 0x19C9}, {0x19D0, 0x19D9}, {0x1A00, 0x1A16}, {0x1A20, 0x1A54}, {0x1A80, 0x1A89}, 
    {0x1A90, 0x1A99}, {0x1AA7, 0x1AA7}, {0x1B05, 0x1B33}, {0x1B45, 0x1B4C}, {0x1B50, 0x1B59}, {0x1B83, 0x1BA0}, 
    {0x1BAE, 0x1BE5}, {0x1C00, 0x1C23}, {0x1C40, 0x1C49}, {0x1C4D, 0x1C7D}, {0x1C80, 0x1C8A}, {0x1C90, 0x1CBA}, 
    {0x1CBD, 0x1CBF}, {0x1CE9, 0x1CEC}, {0x1CEE, 0x1CF3}, {0x1CF5, 0x1CF6}, {0x1CFA, 0x1CFA}, {0x1D00, 0x1DBF}, 
    {0x1E00, 0x1F15}, {0x1F18, 0x1F1D}, {0x1F20, 0x1F45}, {0x1F48, 0x1F4D}, {0x1F50, 0x1F57}, {0x1F59, 0x1F59}, 
    {0x1F5B, 0x1F5B}, {0x1F5D, 0x1F5D}, {0x1F5F, 0x1F7D}, {0x1F80, 0x1FB4}, {0x1FB6, 0x1FBC}, {0x1FBE, 0x1FBE}, 
    {0x1FC2, 0x1FC4}, {0x1FC6, 0x1FCC}, {0x1FD0, 0x1FD3}, {0x1FD6, 0x1FDB}, {0x1FE0, 0x1FEC}, {0x1FF2, 0x1FF4}, 
    {0x1FF6, 0x1FFC}, {0x2071, 0x2071}, {0x207F, 0x207F}, {0x2090, 0x209C}, {0x2102, 0x2102}, {0x2107, 0x2107}, 
    {0x210A, 0x2113}, {0x2115, 0x2115}, {0x2119, 0x211D}, {0x2124, 0x2124}, {0x2126, 0x2126}, {0x2128, 0x2128}, 
    {0x212A, 0x212D}, {0x212F, 0x2139}, {0x213C, 0x213F}, {0x2145, 0x2149}, {0x214E, 0x214E}, {0x2183, 0x2184}, 
    {0x2C00, 0x2CE4}, {0x2CEB, 0x2CEE}, {0x2CF2, 0x2CF3}, {0x2D00, 0x2D25}, {0x2D27, 0x2D27}, {0x2D2D, 0x2D2D}, 
    {0x2D30, 0x2D67}, {0x2D6F, 0x2D6F}, {0x2D80, 0x2D96}, {0x2DA0, 0x2DA6}, {0x2DA8, 0x2DAE}, {0x2DB0, 0x2DB6}, 
    {0x2DB8, 0x2DBE}, {0x2DC0, 0x2DC6}, {0x2DC8, 0x2DCE}, {0x2DD0, 0x2DD6}, {0x2DD8, 0x2DDE}, {0x2E2F, 0x2E2F}, 
    {0x3005, 0x3006}, {0x3031, 0x3035}, {0x303B, 0x303C}, {0x3041, 0x3096}, {0x309D, 0x309F}, {0x30A1, 0x30FA}, 
    {0x30FC, 0x30FF}, {0x3105, 0x312F}, {0x3131, 0x318E}, {0x31A0, 0x31BF}, {0x31F0, 0x31FF}, {0x3400, 0x4DBF}, 
    {0x4E00, 0xA48C}, {0xA4D0, 0xA4FD}, {0xA500, 0xA60C}, {0xA610, 0xA62B}, {0xA640, 0xA66E}, {0xA67F, 0xA69D}, 
    {0xA6A0, 0xA6E5}, {0xA717, 0xA71F}, {0xA722, 0xA788}, {0xA78B, 0xA7CD}, {0xA7D0, 0xA7D1}, {0xA7D3, 0xA7D3}, 
    {0xA7D5, 0xA7DC}, {0xA7F2, 0xA801}, {0xA803, 0xA805}, {0xA807, 0xA80A}, {0xA80C, 0xA822}, {0xA840, 0xA873}, 
    {0xA882, 0xA8B3}, {0xA8D0, 0xA8D9}, {0xA8F2, 0xA8F7}, {0xA8FB, 0xA8FB}, {0xA8FD, 0xA8FE}, {0xA900, 0xA925}, 
    {0xA930, 0xA946}, {0xA960, 0xA97C}, {0xA984, 0xA9B2}, {0xA9CF, 0xA9D9}, {0xA9E0, 0xA9E4}, {0xA9E6, 0xA9FE}, 
    {0xAA00, 0xAA28}, {0xAA40, 0xAA42}, {0xAA44, 0xAA4B}, {0xAA50, 0xAA59}, {0xAA60, 0xAA76}, {0xAA7A, 0xAA7A}, 
    {0xAA7E, 0xAAAF}, {0xAAB1, 0xAAB1}, {0xAAB5, 0xAAB6}, {0xAAB9, 0xAABD}, {0xAAC0, 0xAAC0}, {0xAAC2, 0xAAC2}, 
    {0xAADB, 0xAADD}, {0xAAE0, 0xAAEA}, {0xAAF2, 0xAAF4}, {0xAB01, 0xAB06}, {0xAB09, 0xAB0E}, {0xAB11, 0xAB16}, 
    {0xAB20, 0xAB26}, {0xAB28, 0xAB2E}, {0xAB30, 0xAB5A}, {0xAB5C, 0xAB69}, {0xAB70, 0xABE2}, {0xABF0, 0xABF9}, 
    {0xAC00, 0xD7A3}, {0xD7B0, 0xD7C6}, {0xD7CB, 0xD7FB}, {0xF900, 0xFA6D}, {0xFA70, 0xFAD9}, {0xFB00, 0xFB06}, 
    {0xFB13, 0xFB17}, {0xFB1D, 0xFB1D}, {0xFB1F, 0xFB28}, {0xFB2A, 0xFB36}, {0xFB38, 0xFB3C}, {0xFB3E, 0xFB3E}, 
    {0xFB40, 0xFB41}, {0xFB43, 0xFB44}, {0xFB46, 0xFBB1}, {0xFBD3, 0xFD3D}, {0xFD50, 0xFD8F}, {0xFD92, 0xFDC7}, 
    {0xFDF0, 0xFDFB}, {0xFE70, 0xFE74}, {0xFE76, 0xFEFC}, {0xFF10, 0xFF19}, {0xFF21, 0xFF3A}, {0xFF41, 0xFF5A}, 
    {0xFF66, 0xFFBE}, {0xFFC2, 0xFFC7}, {0xFFCA, 0xFFCF}, {0xFFD2, 0xFFD7}, {0xFFDA, 0xFFDC}, {0x10000, 0x1000B}, 
    {0x1000D, 0x10026}, {0x10028, 0x1003A}, {0x1003C, 0x1003D}, {0x1003F, 0x1004D}, {0x10050, 0x1005D}, {0x10080, 0x100FA}, 
    {0x10280, 0x1029C}, {0x102A0, 0x102D0}, {0x10300, 0x1031F}, {0x1032D, 0x10340}, {0x10342, 0x10349}, {0x10350, 0x10375}, 
    {0x10380, 0x1039D}, {0x103A0, 0x103C3}, {0x103C8, 0x103CF}, {0x10400, 0x1049D}, {0x104A0, 0x104A9}, {0x104B0, 0x104D3}, 
    {0x104D8, 0x104FB}, {0x10500, 0x10527}, {0x10530, 0x10563}, {0x10570, 0x1057A}, {0x1057C, 0x1058A}, {0x1058C, 0x10592}, 
    {0x10594, 0x10595}, {0x10597, 0x105A1}, {0x105A3, 0x105B1}, {0x105B3, 0x105B9}, {0x105BB, 0x105BC}, {0x105C0, 0x105F3}, 
    {0x10600, 0x10736}, {0x10740, 0x10755}, {0x10760, 0x10767}, {0x10780, 0x10785}, {0x10787, 0x107B0}, {0x107B2, 0x107BA}, 
    {0x10800, 0x10805}, {0x10808, 0x10808}, {0x1080A, 0x10835}, {0x10837, 0x10838}, {0x1083C, 0x1083C}, {0x1083F, 0x10855}, 
    {0x10860, 0x10876}, {0x10880, 0x1089E}, {0x108E0, 0x108F2}, {0x108F4, 0x108F5}, {0x10900, 0x10915}, {0x10920, 0x10939}, 
    {0x10980, 0x109B7}, {0x109BE, 0x109BF}, {0x10A00, 0x10A00}, {0x10A10, 0x10A13}, {0x10A15, 0x10A17}, {0x10A19, 0x10A35}, 
    {0x10A60, 0x10A7C}, {0x10A80, 0x10A9C}, {0x10AC0, 0x10AC7}, {0x10AC9, 0x10AE4}, {0x10B00, 0x10B35}, {0x10B40, 0x10B55}, 
    {0x10B60, 0x10B72}, {0x10B80, 0x10B91}, {0x10C00, 0x10C48}, {0x10C80, 0x10CB2}, {0x10CC0, 0x10CF2}, {0x10D00, 0x10D23}, 
    {0x10D30, 0x10D39}, {0x10D40, 0x10D65}, {0x10D6F, 0x10D85}, {0x10E80, 0x10EA9}, {0x10EB0, 0x10EB1}, {0x10EC2, 0x10EC4}, 
    {0x10F00, 0x10F1C}, {0x10F27, 0x10F27}, {0x10F30, 0x10F45}, {0x10F70, 0x10F81}, {0x10FB0, 0x10FC4}, {0x10FE0, 0x10FF6}, 
    {0x11003, 0x11037}, {0x11066, 0x1106F}, {0x11071, 0x11072}, {0x11075, 0x11075}, {0x11083, 0x110AF}, {0x110D0, 0x110E8}, 
    {0x110F0, 0x110F9}, {0x11103, 0x11126}, {0x11136, 0x1113F}, {0x11144, 0x11144}, {0x11147, 0x11147}, {0x11150, 0x11172}, 
    {0x11176, 0x11176}, {0x11183, 0x111B2}, {0x111C1, 0x111C4}, {0x111D0, 0x111DA}, {0x111DC, 0x111DC}, {0x11200, 0x11211}, 
    {0x11213, 0x1122B}, {0x1123F, 0x11240}, {0x11280, 0x11286}, {0x11288, 0x11288}, {0x1128A, 0x1128D}, {0x1128F, 0x1129D}, 
    {0x1129F, 0x112A8}, {0x112B0, 0x112DE}, {0x112F0, 0x112F9}, {0x11305, 0x1130C}, {0x1130F, 0x11310}, {0x11313, 0x11328}, 
    {0x1132A, 0x11330}, {0x11332, 0x11333}, {0x11335, 0x11339}, {0x1133D, 0x1133D}, {0x11350, 0x11350}, {0x1135D, 0x11361}, 
    {0x11380, 0x11389}, {0x1138B, 0x1138B}, {0x1138E, 0x1138E}, {0x11390, 0x113B5}, {0x113B7, 0x113B7}, {0x113D1, 0x113D1}, 
    {0x113D3, 0x113D3}, {0x11400, 0x11434}, {0x11447, 0x1144A}, {0x11450, 0x11459}, {0x1145F, 0x11461}, {0x11480, 0x114AF}, 
    {0x114C4, 0x114C5}, {0x114C7, 0x114C7}, {0x114D0, 0x114D9}, {0x11580, 0x115AE}, {0x115D8, 0x115DB}, {0x11600, 0x1162F}, 
    {0x11644, 0x11644}, {0x11650, 0x11659}, {0x11680, 0x116AA}, {0x116B8, 0x116B8}, {0x116C0, 0x116C9}, {0x116D0, 0x116E3}, 
    {0x11700, 0x1171A}, {0x11730, 0x11739}, {0x11740, 0x11746}, {0x11800, 0x1182B}, {0x118A0, 0x118E9}, {0x118FF, 0x11906}, 
    {0x11909, 0x11909}, {0x1190C, 0x11913}, {0x11915, 0x11916}, {0x11918, 0x1192F}, {0x1193F, 0x1193F}, {0x11941, 0x11941}, 
    {0x11950, 0x11959}, {0x119A0, 0x119A7}, {0x119AA, 0x119D0}, {0x119E1, 0x119E1}, {0x119E3, 0x119E3}, {0x11A00, 0x11A00}, 
    {0x11A0B, 0x11A32}, {0x11A3A, 0x11A3A}, {0x11A50, 0x11A50}, {0x11A5C, 0x11A89}, {0x11A9D, 0x11A9D}, {0x11AB0, 0x11AF8}, 
    {0x11BC0, 0x11BE0}, {0x11BF0, 0x11BF9}, {0x11C00, 0x11C08}, {0x11C0A, 0x11C2E}, {0x11C40, 0x11C40}, {0x11C50, 0x11C59}, 
    {0x11C72, 0x11C8F}, {0x11D00, 0x11D06}, {0x11D08, 0x11D09}, {0x11D0B, 0x11D30}, {0x11D46, 0x11D46}, {0x11D50, 0x11D59}, 
    {0x11D60, 0x11D65}, {0x11D67, 0x11D68}, {0x11D6A, 0x11D89}, {0x11D98, 0x11D98}, {0x11DA0, 0x11DA9}, {0x11EE0, 0x11EF2}, 
    {0x11F02, 0x11F02}, {0x11F04, 0x11F10}, {0x11F12, 0x11F33}, {0x11F50, 0x11F59}, {0x11FB0, 0x11FB0}, {0x12000, 0x12399}, 
    {0x12480, 0x12543}, {0x12F90, 0x12FF0}, {0x13000, 0x1342F}, {0x13441, 0x13446}, {0x13460, 0x143FA}, {0x14400, 0x14646}, 
    {0x16100, 0x1611D}, {0x16130, 0x16139}, {0x16800, 0x16A38}, {0x16A40, 0x16A5E}, {0x16A60, 0x16A69}, {0x16A70, 0x16ABE}, 
    {0x16AC0, 0x16AC9}, {0x16AD0, 0x16AED}, {0x16B00, 0x16B2F}, {0x16B40, 0x16B43}, {0x16B50, 0x16B59}, {0x16B63, 0x16B77}, 
    {0x16B7D, 0x16B8F}, {0x16D40, 0x16D6C}, {0x16D70, 0x16D79}, {0x16E40, 0x16E7F}, {0x16F00, 0x16F4A}, {0x16F50, 0x16F50}, 
    {0x16F93, 0x16F9F}, {0x16FE0, 0x16FE1}, {0x16FE3, 0x16FE3}, {0x17000, 0x187F7}, {0x18800, 0x18CD5}, {0x18CFF, 0x18D08}, 
    {0x1AFF0, 0x1AFF3}, {0x1AFF5, 0x1AFFB}, {0x1AFFD, 0x1AFFE}, {0x1B000, 0x1B122}, {0x1B132, 0x1B132}, {0x1B150, 0x1B152}, 
    {0x1B155, 0x1B155}, {0x1B164, 0x1B167}, {0x1B170, 0x1B2FB}, {0x1BC00, 0x1BC6A}, {0x1BC70, 0x1BC7C}, {0x1BC80, 0x1BC88}, 
    {0x1BC90, 0x1BC99}, {0x1CCF0, 0x1CCF9}, {0x1D400, 0x1D454}, {0x1D456, 0x1D49C}, {0x1D49E, 0x1D49F}, {0x1D4A2, 0x1D4A2}, 
    {0x1D4A5, 0x1D4A6}, {0x1D4A9, 0x1D4AC}, {0x1D4AE, 0x1D4B9}, {0x1D4BB, 0x1D4BB}, {0x1D4BD, 0x1D4C3}, {0x1D4C5, 0x1D505}, 
    {0x1D507, 0x1D50A}, {0x1D50D, 0x1D514}, {0x1D516, 0x1D51C}, {0x1D51E, 0x1D539}, {0x1D53B, 0x1D53E}, {0x1D540, 0x1D544}, 
    {0x1D546, 0x1D546}, {0x1D54A, 0x1D550}, {0x1D552, 0x1D6A5}, {0x1D6A8, 0x1D6C0}, {0x1D6C2, 0x1D6DA}, {0x1D6DC, 0x1D6FA}, 
    {0x1D6FC, 0x1D714}, {0x1D716, 0x1D734}, {0x1D736, 0x1D74E}, {0x1D750, 0x1D76E}, {0x1D770, 0x1D788}, {0x1D78A, 0x1D7A8}, 
    {0x1D7AA, 0x1D7C2}, {0x1D7C4, 0x1D7CB}, {0x1D7CE, 0x1D7FF}, {0x1DF00, 0x1DF1E}, {0x1DF25, 0x1DF2A}, {0x1E030, 0x1E06D}, 
    {0x1E100, 0x1E12C}, {0x1E137, 0x1E13D}, {0x1E140, 0x1E149}, {0x1E14E, 0x1E14E}, {0x1E290, 0x1E2AD}, {0x1E2C0, 0x1E2EB}, 
    {0x1E2F0, 0x1E2F9}, {0x1E4D0, 0x1E4EB}, {0x1E4F0, 0x1E4F9}, {0x1E5D0, 0x1E5ED}, {0x1E5F0, 0x1E5FA}, {0x1E7E0, 0x1E7E6}, 
    {0x1E7E8, 0x1E7EB}, {0x1E7ED, 0x1E7EE}, {0x1E7F0, 0x1E7FE}, {0x1E800, 0x1E8C4}, {0x1E900, 0x1E943}, {0x1E94B, 0x1E94B}, 
    {0x1E950, 0x1E959}, {0x1EE00, 0x1EE03}, {0x1EE05, 0x1EE1F}, {0x1EE21, 0x1EE22}, {0x1EE24, 0x1EE24}, {0x1EE27, 0x1EE27}, 
    {0x1EE29, 0x1EE32}, {0x1EE34, 0x1EE37}, {0x1EE39, 0x1EE39}, {0x1EE3B, 0x1EE3B}, {0x1EE42, 0x1EE42}, {0x1EE47, 0x1EE47}, 
    {0x1EE49, 0x1EE49}, {0x1EE4B, 0x1EE4B}, {0x1EE4D, 0x1EE4F}, {0x1EE51, 0x1EE52}, {0x1EE54, 0x1EE54}, {0x1EE57, 0x1EE57}, 
    {0x1EE59, 0x1EE59}, {0x1EE5B, 0x1EE5B}, {0x1EE5D, 0x1EE5D}, {0x1EE5F, 0x1EE5F}, {0x1EE61, 0x1EE62}, {0x1EE64, 0x1EE64}, 
    {0x1EE67, 0x1EE6A}, {0x1EE6C, 0x1EE72}, {0x1EE74, 0x1EE77}, {0x1EE79, 0x1EE7C}, {0x1EE7E, 0x1EE7E}, {0x1EE80, 0x1EE89}, 
    {0x1EE8B, 0x1EE9B}, {0x1EEA1, 0x1EEA3}, {0x1EEA5, 0x1EEA9}, {0x1EEAB, 0x1EEBB}, {0x1FBF0, 0x1FBF9}, {0x20000, 0x2A6DF}, 
    {0x2A700, 0x2B739}, {0x2B740, 0x2B81D}, {0x2B820, 0x2CEA1}, {0x2CEB0, 0x2EBE0}, {0x2EBF0, 0x2EE5D}, {0x2F800, 0x2FA1D}, 
    {0x30000, 0x3134A}, {0x31350, 0x323AF}
};

int32_t pumpkin_is_letter_or_digit(int32_t c) {
    int32_t low = 0, high = (int32_t)(sizeof LETTER_OR_DIGIT / sizeof LETTER_OR_DIGIT[0]) - 1;
    while (low <= high) {
        int32_t middle = (low + high) / 2;
        if (c < LETTER_OR_DIGIT[middle][0]) high = middle - 1;
        else if (c > LETTER_OR_DIGIT[middle][1]) low = middle + 1;
        else return 1;
    }
    return 0;
}
