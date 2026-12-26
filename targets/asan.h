#pragma once
#include <stddef.h>
#include <stdint.h>

// Why memory may not be used. The compiler has 0xf1 to 0xf3 and 0xf8 for the
// stack; `noresidue` knows all of them by name.
#define ASAN_HEAP 0xfa
#define ASAN_HEAP_START 0xfb // the header of a block that is in use
#define ASAN_FREED 0xfd
#define ASAN_GLOBAL 0xf9
#define ASAN_INPUT 0xf4
#define ASAN_SHADOW 0xfe

enum { ASAN_READ, ASAN_WRITE, ASAN_FREE };

#ifdef NORESIDUE_ASAN
void asan_check(const void *, size_t, int access, uintptr_t caller);
void asan_check_free(const void *, uintptr_t caller);
void asan_allow(void *, size_t);
void asan_forbid(void *, size_t, unsigned char why);
#else
#define asan_check(p, n, access, caller) ((void)0)
#define asan_check_free(p, caller) ((void)0)
#define asan_allow(p, n) ((void)0)
#define asan_forbid(p, n, why) ((void)0)
#endif
