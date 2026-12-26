#!/bin/sh
# Usage: targets/build.sh [--asan] <directory>
# Builds the C files in <directory> into <directory>/target.elf, which
# `noresidue fuzz --target` accepts. They must define the libFuzzer entry point,
#   int LLVMFuzzerTestOneInput(const uint8_t *data, size_t size);
# With --asan, the result is <directory>/target-asan.elf, which also stops at the
# first access outside of a variable or an allocation.
# Needs Apple's clang, and ld.lld: from $LLD, PATH or a rustup toolchain.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
asan= shadow= runtime= name=target.elf
if [ "${1:-}" = --asan ]; then
    shift
    # The shadow of address p is at p / 8 + offset. For the start of RAM that is
    # 0x40dc0000, which is where target.ld ends the heap.
    offset=0x38dc0000
    asan="-fsanitize=kernel-address -mllvm -asan-mapping-offset=$offset -mllvm -asan-stack=1
        -mllvm -asan-globals=1 -mllvm -asan-instrumentation-with-call-threshold=1000000000"
    shadow=--defsym=__asan_shadow_offset=$offset
    runtime=$here/asan.c
    name=target-asan.elf
fi
dir=$1
# Homebrew's Rust has no linker of its own, so look in more than one place.
for lld in "${LLD:-}" "$(command -v ld.lld || true)" \
    "$(rustc --print sysroot)/lib/rustlib/aarch64-apple-darwin/bin/gcc-ld/ld.lld" \
    "${RUSTUP_HOME:-$HOME/.rustup}"/toolchains/*/lib/rustlib/aarch64-apple-darwin/bin/gcc-ld/ld.lld; do
    [ -x "$lld" ] && break
done
[ -x "$lld" ] || {
    echo "build.sh: no ld.lld. Install Rust with rustup or run: brew install lld" >&2
    exit 1
}
objects=$(mktemp -d)
trap 'rm -rf "$objects"' EXIT
n=0
compile() { # <file> <flags>
    source=$1
    shift
    n=$((n + 1))
    # No jump tables: blocks are found by following direct branches.
    clang -target aarch64-none-elf -ffreestanding -fno-builtin -fno-jump-tables \
        -fno-stack-protector -fno-pic -O1 -g0 -I "$here/include" ${CFLAGS:-} \
        "$@" -c "$source" -o "$objects/$n.o"
}
for source in "$here/crt0.S" "$here/libc.c" "$here/compares.c" $runtime; do
    compile "$source" ${asan:+-DNORESIDUE_ASAN}
done
# Absolute, so that a report finds the source again. DWARF 4 is what it reads.
# The compiler ignores trace-cmp without some kind of coverage; func is the least.
for source in "$(cd "$dir" && pwd)"/*.c; do
    compile "$source" -gline-tables-only -gdwarf-4 \
        -fsanitize-coverage=func,trace-pc-guard,trace-cmp $asan
done
"$lld" $shadow -T "$here/target.ld" "$objects"/*.o -o "$dir/$name"
echo "$dir/$name"
