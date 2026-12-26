#pragma once
#include <stddef.h>
#include <stdint.h>

#define COMPARES 1000

void compares_bytes(const char *a, const char *b, size_t n, int is_string);
