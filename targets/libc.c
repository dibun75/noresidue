// The few C library functions that small parsers need. The compiler does not
// add AddressSanitizer checks to this file: a bug belongs to the caller.

#include "asan.h"
#include "compares.h"

#define CHECK(p, n, access) asan_check(p, n, access, (uintptr_t)__builtin_return_address(0))

static void copy_up(char *t, const char *f, size_t n) {
    for (; n >= 8; n -= 8, t += 8, f += 8) __builtin_memcpy_inline(t, f, 8);
    while (n--) *t++ = *f++;
}

void *memcpy(void *restrict to, const void *restrict from, size_t n) {
    CHECK(from, n, ASAN_READ);
    CHECK(to, n, ASAN_WRITE);
    copy_up(to, from, n);
    return to;
}

void *memmove(void *to, const void *from, size_t n) {
    CHECK(from, n, ASAN_READ);
    CHECK(to, n, ASAN_WRITE);
    char *t = to;
    const char *f = from;
    if (t <= f)
        copy_up(t, f, n);
    else
        while (n--) t[n] = f[n];
    return to;
}

static void fill(char *t, int byte, size_t n) {
    uint64_t word = (unsigned char)byte * 0x0101010101010101ull;
    for (; n >= 8; n -= 8, t += 8) __builtin_memcpy_inline(t, &word, 8);
    while (n--) *t++ = (char)byte;
}

void *memset(void *to, int byte, size_t n) {
    CHECK(to, n, ASAN_WRITE);
    fill(to, byte, n);
    return to;
}

int memcmp(const void *a, const void *b, size_t n) {
    CHECK(a, n, ASAN_READ);
    CHECK(b, n, ASAN_READ);
    compares_bytes(a, b, n, 0);
    const unsigned char *x = a, *y = b;
    for (; n--; x++, y++)
        if (*x != *y) return *x - *y;
    return 0;
}

size_t strlen(const char *s) {
    size_t n = 0;
    for (;; n++) {
        CHECK(s + n, 1, ASAN_READ);
        if (!s[n]) return n;
    }
}

static int compare(const char *a, const char *b, size_t n, uintptr_t caller) {
    (void)caller;
    for (; n--; a++, b++) {
        asan_check(a, 1, ASAN_READ, caller);
        asan_check(b, 1, ASAN_READ, caller);
        if (*a != *b) compares_bytes(a, b, n + 1, 1);
        if (*a != *b || !*a) return (unsigned char)*a - (unsigned char)*b;
    }
    return 0;
}

int strncmp(const char *a, const char *b, size_t n) {
    return compare(a, b, n, (uintptr_t)__builtin_return_address(0));
}

int strcmp(const char *a, const char *b) {
    return compare(a, b, SIZE_MAX, (uintptr_t)__builtin_return_address(0));
}

int abs(int n) { return n < 0 ? -n : n; }

// Never reuses memory: the reset frees everything. Fails like a real malloc
// when the heap is full. With AddressSanitizer, blocks also lie further apart,
// so that a bug has to miss by more to hit another one.
extern char __heap_start[], __heap_end[];
static size_t used;

#ifdef NORESIDUE_ASAN
#define GAP(n) (16 + ((n) / 8 < 2048 ? (n) / 8 : 2048))
#else
#define GAP(n) 0
#endif

void *malloc(size_t n) {
    size_t room = (size_t)(__heap_end - __heap_start) - used;
    if (n > room || n + 32 + GAP(n) > room) return NULL;
    size_t *block = (size_t *)(__heap_start + used);
    used += (16 + n + GAP(n) + 15) & ~(size_t)15;
    block[0] = n;
    asan_forbid(block, 16, ASAN_HEAP_START);
    asan_allow(block + 2, n);
    return block + 2;
}

void free(void *p) {
    if (!p) return;
    asan_check_free(p, (uintptr_t)__builtin_return_address(0));
    asan_forbid((size_t *)p - 2, 16 + ((size_t *)p)[-2], ASAN_FREED);
}

void *calloc(size_t n, size_t size) {
    size_t bytes;
    if (__builtin_mul_overflow(n, size, &bytes)) return NULL;
    // The heap starts out as zeros and is never reused.
    return malloc(bytes);
}

void *realloc(void *p, size_t n) {
    if (p) asan_check_free(p, (uintptr_t)__builtin_return_address(0));
    void *q = malloc(n);
    if (p && q) {
        size_t old = ((size_t *)p)[-2];
        copy_up(q, p, old < n ? old : n);
        asan_forbid((size_t *)p - 2, 16 + old, ASAN_FREED);
    }
    return q;
}
