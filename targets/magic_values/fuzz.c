// A crash behind values that random changes have no chance to guess: a signature,
// a number, a keyword and a length that must match. `crates/noresidue-cli/tests`
// checks that the fuzzer learns them from the comparisons.
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

int LLVMFuzzerTestOneInput(const uint8_t *data, size_t size) {
    uint32_t version;
    uint16_t length;
    if (size < 20 || memcmp(data, "\x7fMAGIC\r\n", 8)) return 0;
    memcpy(&version, data + 8, 4);
    if (version != 0x20261226) return 0;
    if (strncmp((const char *)data + 12, "open", 4)) return 0;
    memcpy(&length, data + 16, 2);
    if (__builtin_bswap16(length) != 0xbeef) return 0;
    abort();
}
