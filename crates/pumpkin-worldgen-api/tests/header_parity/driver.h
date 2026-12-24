/*
 * Output plumbing shared by the header parity drivers. A driver defines run(), which prints
 * "name hex-bits" lines through line(). Builds hosted (main writes to stdout) or freestanding on
 * wasm32 (exports the buffer for run.mjs).
 */
#ifndef PUMPKIN_PARITY_DRIVER_H
#define PUMPKIN_PARITY_DRIVER_H

#include <stdint.h>

static char out[1u << 22];
static uint32_t len;

static void run(void);

static void put_char(char c) {
    if (len >= sizeof(out)) __builtin_trap();
    out[len++] = c;
}

static void line(const char *name, uint64_t value) {
    static const char HEX[] = "0123456789abcdef";
    while (*name) put_char(*name++);
    put_char(' ');
    for (int shift = 60; shift >= 0; shift -= 4) {
        put_char(HEX[(value >> shift) & 15u]);
    }
    put_char('\n');
}

static uint64_t f64_bits(double d) {
    if (d != d) return UINT64_C(0x7FF8000000000000);
    uint64_t u;
    __builtin_memcpy(&u, &d, sizeof(u));
    return u;
}

#if defined(__wasm__) && !defined(__wasi__)
__attribute__((export_name("parity_run"))) const char *parity_run(void) {
    run();
    return out;
}

__attribute__((export_name("parity_len"))) uint32_t parity_len(void) {
    return len;
}
#else
#include <stdio.h>

int main(void) {
    run();
    return fwrite(out, 1, len, stdout) == len ? 0 : 1;
}
#endif

#endif
