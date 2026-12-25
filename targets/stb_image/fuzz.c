// Fuzzes stb_image 2.08, a release from 2015 with bugs that were fixed since.
#define STB_IMAGE_IMPLEMENTATION
#define STBI_NO_STDIO
#define STBI_NO_HDR
#define STBI_NO_LINEAR
#include "stb_image.h"

int LLVMFuzzerTestOneInput(const uint8_t *data, size_t size) {
    int w, h, channels;
    // Refuse images that would only cost time.
    if (!stbi_info_from_memory(data, (int)size, &w, &h, &channels)) return 0;
    if (w <= 0 || h <= 0 || w > 1024 || h > 1024) return 0;
    stbi_image_free(stbi_load_from_memory(data, (int)size, &w, &h, &channels, 4));
    return 0;
}
