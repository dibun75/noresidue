// Records what the program compares, when the fuzzer asks for it. If a value from
// the input is compared with another one, putting that one into the input gets past
// the comparison. The compiler adds a call before each comparison.

#include "compares.h"

// `noresidue` finds this by name, sets `on` before a run and reads the rest after it.
struct {
    uint32_t on, count;
    struct { uint64_t size, a, b; } seen[COMPARES];
} noresidue_compares;

static void record(uint64_t size, uint64_t a, uint64_t b) {
    if (a == b || noresidue_compares.count == COMPARES) return;
    uint32_t n = noresidue_compares.count++;
    noresidue_compares.seen[n].size = size;
    noresidue_compares.seen[n].a = a;
    noresidue_compares.seen[n].b = b;
}

#define TRACE(size, type)                                                       \
    void __sanitizer_cov_trace_cmp##size(type a, type b) {                      \
        if (__builtin_expect(noresidue_compares.on, 0)) record(size, a, b);     \
    }                                                                           \
    void __sanitizer_cov_trace_const_cmp##size(type a, type b) {                \
        if (__builtin_expect(noresidue_compares.on, 0)) record(size, a, b);     \
    }
TRACE(1, uint8_t) TRACE(2, uint16_t) TRACE(4, uint32_t) TRACE(8, uint64_t)

// Coverage comes from breakpoints, so there is nothing to do here.
void __sanitizer_cov_trace_pc_guard(uint32_t *guard) { (void)guard; }
void __sanitizer_cov_trace_pc_guard_init(uint32_t *start, uint32_t *stop) {
    (void)start, (void)stop;
}

// `cases` holds the number of cases, the size of the value in bits, and the cases.
void __sanitizer_cov_trace_switch(uint64_t value, const uint64_t *cases) {
    if (__builtin_expect(!noresidue_compares.on, 1)) return;
    for (uint64_t n = 0; n < cases[0]; n++) record(cases[1] / 8, value, cases[2 + n]);
}

static uint64_t bytes(const char *p, size_t n) {
    uint64_t value = 0;
    // What follows the end of a string may lie outside RAM.
    for (size_t i = 0; i < n && (uintptr_t)p + i < 0x41000000; i++)
        value |= (uint64_t)(unsigned char)p[i] << 8 * i;
    return value;
}

// The first bytes that differ, up to 8. Strings go on to the end of the longer
// one. The shorter one needs zeros there to match, but may have other bytes now.
void compares_bytes(const char *a, const char *b, size_t n, int is_string) {
    if (__builtin_expect(!noresidue_compares.on, 1)) return;
    while (n && *a == *b && !(is_string && !*a)) a++, b++, n--;
    if (n > 8) n = 8;
    if (!is_string) {
        if (n) record(n, bytes(a, n), bytes(b, n));
        return;
    }
    size_t a_len = 0, b_len = 0;
    while (a_len < n && a[a_len]) a_len++;
    while (b_len < n && b[b_len]) b_len++;
    size_t size = a_len > b_len ? a_len : b_len;
    if (!size) return;
    record(size, bytes(a, size), bytes(b, b_len));
    record(size, bytes(a, a_len), bytes(b, size));
}
