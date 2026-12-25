#!/bin/sh
# Usage: targets/build.sh <directory>
# Builds the C files in <directory> into <directory>/target.elf, which
# `noresidue fuzz --target` accepts. They must define the libFuzzer entry point,
#   int LLVMFuzzerTestOneInput(const uint8_t *data, size_t size);
# Needs Apple's clang, and the linker that comes with the Rust toolchain.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
dir=$1
lld=$(rustc --print sysroot)/lib/rustlib/aarch64-apple-darwin/bin/gcc-ld/ld.lld
objects=$(mktemp -d)
trap 'rm -rf "$objects"' EXIT
n=0
for source in "$here/crt0.S" "$here/libc.c" "$dir"/*.c; do
    n=$((n + 1))
    # No jump tables: blocks are found by following direct branches.
    clang -target aarch64-none-elf -ffreestanding -fno-builtin -fno-jump-tables \
        -fno-stack-protector -fno-pic -O1 -g0 -I "$here/include" ${CFLAGS:-} \
        -c "$source" -o "$objects/$n.o"
done
"$lld" -T "$here/target.ld" "$objects"/*.o -o "$dir/target.elf"
echo "$dir/target.elf"
