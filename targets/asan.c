// The run-time half of AddressSanitizer. The compiler adds a check of the shadow
// to every load and store; this file sets the shadow up and reports what the
// checks find. Each shadow byte describes 8 bytes of memory: 0 if all of them
// may be used, 1 to 7 if only that many may, and otherwise why none of them may.

#include "asan.h"

#define RAM 0x40000000ul
#define RAM_END 0x41000000ul
#define SHADOW(p) ((unsigned char *)(((uintptr_t)(p) >> 3) + (uintptr_t)__asan_shadow_offset))

extern char __asan_shadow_offset[], __heap_start[], __heap_end[];

// Halts with the bug in x1 to x4 and the code that has it in x30.
static _Noreturn __attribute__((noinline)) void
report(uintptr_t address, size_t size, int access, uintptr_t caller, unsigned char why) {
    register uint64_t x0 __asm__("x0") = 0xa5a1;
    register uint64_t x1 __asm__("x1") = address;
    register uint64_t x2 __asm__("x2") = size;
    register uint64_t x3 __asm__("x3") = (uint64_t)access;
    register uint64_t x4 __asm__("x4") = why;
    register uint64_t x30 __asm__("x30") = caller;
    __asm__ volatile("hvc #3" ::"r"(x0), "r"(x1), "r"(x2), "r"(x3), "r"(x4), "r"(x30) : "memory");
    __builtin_unreachable();
}

// For a check that failed. The first shadow byte may only say that part of its
// 8 bytes is usable, and then the next one knows why the rest is not.
static _Noreturn void failed(uintptr_t address, size_t size, int access, uintptr_t caller) {
    const unsigned char *shadow = SHADOW(address);
    int n = 0;
    while (shadow[n] < 0x80 && n < 2) n++;
    report(address, size, access, caller, shadow[n]);
}

#define CALLER ((uintptr_t)__builtin_return_address(0))
#define REPORT(size)                                                                  \
    void __asan_report_load##size##_noabort(uintptr_t p) { failed(p, size, ASAN_READ, CALLER); } \
    void __asan_report_store##size##_noabort(uintptr_t p) { failed(p, size, ASAN_WRITE, CALLER); }
REPORT(1) REPORT(2) REPORT(4) REPORT(8) REPORT(16)
void __asan_report_load_n_noabort(uintptr_t p, size_t n) { failed(p, n, ASAN_READ, CALLER); }
void __asan_report_store_n_noabort(uintptr_t p, size_t n) { failed(p, n, ASAN_WRITE, CALLER); }

void asan_check(const void *p, size_t n, int access, uintptr_t caller) {
    uintptr_t at = (uintptr_t)p;
    // Outside RAM the access itself faults.
    if (n == 0 || at < RAM || at >= RAM_END) return;
    uintptr_t end = n > RAM_END - at ? RAM_END : at + n;
    for (uintptr_t granule = at & ~7ul; granule < end; granule += 8) {
        unsigned char shadow = *SHADOW(granule);
        if (shadow == 0) continue;
        uintptr_t bad = shadow < 8 ? granule + shadow : granule;
        if (bad < at) bad = at;
        if (bad < end) failed(bad, n, access, caller);
    }
    // The input ends where RAM does.
    if (n > RAM_END - at) report(RAM_END, n, access, caller, ASAN_INPUT);
}

// Not `memset`, which checks the shadow of what it writes to.
static void fill(unsigned char *shadow, unsigned char why, size_t n) {
    uint64_t word = why * 0x0101010101010101ull;
    for (; n >= 8; n -= 8, shadow += 8) __builtin_memcpy_inline(shadow, &word, 8);
    while (n--) *shadow++ = why;
}

static void set(uintptr_t from, uintptr_t to, unsigned char why) {
    fill(SHADOW(from), why, (to - from) >> 3);
}

void asan_allow(void *p, size_t n) {
    uintptr_t at = (uintptr_t)p;
    set(at, at + (n & ~7ul), 0);
    if (n & 7) *SHADOW(at + n) = n & 7;
}

void asan_forbid(void *p, size_t n, unsigned char why) {
    uintptr_t at = (uintptr_t)p;
    set(at, (at + n + 7) & ~7ul, why);
}

// Allocations start on a multiple of 16, so a partial granule is at their end.
void asan_check_free(const void *p, uintptr_t caller) {
    uintptr_t at = (uintptr_t)p;
    int ours = at >= (uintptr_t)__heap_start + 16 && at < (uintptr_t)__heap_end && at % 16 == 0;
    unsigned char why = ours ? *SHADOW(at - 1) : 0;
    if (why != ASAN_HEAP_START) report(at, 0, ASAN_FREE, caller, ours ? *SHADOW(at) : 0);
}

// Before the constructors that the compiler adds, which have priority 1.
__attribute__((constructor(0))) static void init(void) {
    asan_forbid(__heap_start, (size_t)(__heap_end - __heap_start), ASAN_HEAP);
    asan_forbid(SHADOW(RAM), (RAM_END - RAM) / 8, ASAN_SHADOW);
}

// Called with every input. It is unlikely to start on a multiple of 8, so up to
// 7 bytes before it go unnoticed.
void noresidue_before_input(const uint8_t *data, size_t size, uintptr_t stack) {
    (void)size;
    uintptr_t start = (uintptr_t)data & ~7ul;
    if (start > stack) set(stack, start, ASAN_INPUT);
}

struct global {
    uintptr_t start, size, size_with_redzone, unused[5];
};

void __asan_register_globals(struct global *globals, size_t n) {
    for (; n--; globals++) {
        asan_allow((void *)globals->start, globals->size);
        uintptr_t end = (globals->start + globals->size + 7) & ~7ul;
        set(end, globals->start + globals->size_with_redzone, ASAN_GLOBAL);
    }
}

void __asan_unregister_globals(struct global *globals, size_t n) { (void)globals, (void)n; }
void __asan_handle_no_return(void) {}
void __asan_before_dynamic_init(const char *module) { (void)module; }
void __asan_after_dynamic_init(void) {}

#define SET_SHADOW(byte) \
    void __asan_set_shadow_##byte(unsigned char *shadow, size_t n) { fill(shadow, 0x##byte, n); }
SET_SHADOW(00) SET_SHADOW(f1) SET_SHADOW(f2) SET_SHADOW(f3) SET_SHADOW(f5) SET_SHADOW(f8)
