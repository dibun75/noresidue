// The few C library functions that small parsers need.

#include <stddef.h>
#include <stdint.h>

void *memcpy(void *restrict to, const void *restrict from, size_t n) {
    char *t = to;
    const char *f = from;
    for (; n >= 8; n -= 8, t += 8, f += 8) __builtin_memcpy_inline(t, f, 8);
    while (n--) *t++ = *f++;
    return to;
}

void *memmove(void *to, const void *from, size_t n) {
    char *t = to;
    const char *f = from;
    if (t <= f) return memcpy(to, from, n);
    while (n--) t[n] = f[n];
    return to;
}

void *memset(void *to, int byte, size_t n) {
    char *t = to;
    uint64_t word = (unsigned char)byte * 0x0101010101010101ull;
    for (; n >= 8; n -= 8, t += 8) __builtin_memcpy_inline(t, &word, 8);
    while (n--) *t++ = (char)byte;
    return to;
}

int memcmp(const void *a, const void *b, size_t n) {
    const unsigned char *x = a, *y = b;
    for (; n--; x++, y++)
        if (*x != *y) return *x - *y;
    return 0;
}

size_t strlen(const char *s) {
    size_t n = 0;
    while (s[n]) n++;
    return n;
}

int strncmp(const char *a, const char *b, size_t n) {
    for (; n--; a++, b++)
        if (*a != *b || !*a) return (unsigned char)*a - (unsigned char)*b;
    return 0;
}

int strcmp(const char *a, const char *b) { return strncmp(a, b, SIZE_MAX); }

int abs(int n) { return n < 0 ? -n : n; }

// Never reuses memory: the reset frees everything. Fails like a real malloc
// when the heap is full.
extern char __heap_start[], __heap_end[];
static size_t used;

void *malloc(size_t n) {
    size_t room = (size_t)(__heap_end - __heap_start) - used;
    if (n > room || n + 16 > room) return NULL;
    size_t *block = (size_t *)(__heap_start + used);
    used += (n + 16 + 15) & ~(size_t)15;
    block[0] = n;
    return block + 2;
}

void free(void *p) { (void)p; }

void *calloc(size_t n, size_t size) {
    size_t bytes;
    if (__builtin_mul_overflow(n, size, &bytes)) return NULL;
    // The heap starts out as zeros and is never reused.
    return malloc(bytes);
}

void *realloc(void *p, size_t n) {
    void *q = malloc(n);
    if (p && q) {
        size_t old = ((size_t *)p)[-2];
        memcpy(q, p, old < n ? old : n);
    }
    return q;
}
