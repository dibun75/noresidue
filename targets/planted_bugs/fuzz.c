// One small bug of each kind, picked by the first byte of the input, and next to
// it correct code that comes as close as it may. `crates/noresidue-cli/tests`
// checks that AddressSanitizer reports the first and not the second.
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

static int table[5] = {1, 2, 3, 4, 5};
static char text[13] = "twelve chars";
static volatile int sink;

// Hides a value from the compiler, which would otherwise remove the bugs.
static size_t opaque(size_t n) {
    __asm__ volatile("" : "+r"(n));
    return n;
}

// Every access is right if `off` is 0, and wrong by one element if it is 1.
static __attribute__((noinline)) void run(int bug, size_t off, const uint8_t *data, size_t size) {
    char *block = malloc(opaque(13));
    char stack[13];
    char *volatile outside = stack;
    memset(block, 'x', 13);
    memset(stack, 'x', 13);
    switch (bug) {
    case 'a': sink = block[opaque(12) + off]; break;
    case 'b': block[opaque(12) + off] = 1; break;
    case 'c': sink = block[opaque(0) - off]; break;
    case 'd': stack[opaque(12) + off] = 1; break;
    case 'e': sink = table[opaque(4) + off]; break;
    case 'f': sink = text[opaque(12) + off]; break;
    case 'g': memcpy(block, stack, opaque(13) + off); break;
    case 'h': memset(block, 0, opaque(13) + off); break;
    case 'i': block[12] = off ? 'x' : 0; sink = (int)strlen(block); break;
    case 'j':
        if (off) free(block);
        sink = block[opaque(5)];
        break;
    case 'k':
        free(block);
        if (off) free(block);
        break;
    case 'l': free(block + off); break;
    case 'm': {
        char *larger = realloc(block, opaque(40));
        sink = (off ? block : larger)[opaque(12)];
        break;
    }
    case 'n': {
        char inner[8];
        memset(inner, 0, 8);
        outside = inner;
        sink = outside[opaque(1)];
    }
        if (off) sink = outside[opaque(1)];
        break;
    case 'o': sink = *(const volatile uint32_t *)(block + opaque(9) + off); break;
    case 'p': sink = memcmp(data, data + 1, opaque(size) - 1 + off); break;
    case 'q': sink = data[opaque(0) - 8 * off]; break;
    case 'r': sink = data[opaque(size) - 1 + off]; break;
    case 's': sink = *(volatile char *)(off ? opaque(0) : (size_t)data); break;
    }
}

int LLVMFuzzerTestOneInput(const uint8_t *data, size_t size) {
    // 8 bytes, so that the input starts on a multiple of 8.
    if (size == 8) run(data[0], data[1] == '!', data, size);
    return 0;
}
