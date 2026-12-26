// Startup code for C targets. Turns on the MMU (compilers assume that unaligned
// access works, and it does not without one), asks for the snapshot, and passes
// each input to LLVMFuzzerTestOneInput(data = x0, size = x1).

.section .text.start, "ax"
.global _start
_start:
    mov     x1, #(3 << 20)          // CPACR_EL1.FPEN: allow SIMD
    msr     cpacr_el1, x1
    adrp    x1, __bss_start
    add     x1, x1, :lo12:__bss_start
    adrp    x2, __bss_end
    add     x2, x2, :lo12:__bss_end
0:  cmp     x1, x2
    b.hs    1f
    str     xzr, [x1], #8
    b       0b
1:
    // Identity map, 1 GiB blocks: devices at 0, RAM at 1 GiB, nothing above.
    adrp    x1, page_table
    mov     x2, #0x401              // AF | block, attribute 0: device
    str     x2, [x1]
    mov     x2, #0x705              // AF | inner shareable | attribute 1 | block
    movk    x2, #0x4000, lsl #16
    str     x2, [x1, #8]
    msr     ttbr0_el1, x1
    mov     x2, #0xff00             // attribute 1: normal, write-back
    msr     mair_el1, x2
    ldr     x2, =0x100803520        // 32-bit VA, 4 KiB granule, TTBR1 off, 36-bit PA
    msr     tcr_el1, x2
    dsb     ish
    isb
    tlbi    vmalle1
    dsb     ish
    isb
    mrs     x2, sctlr_el1
    mov     x3, #0x1005             // I | C | M
    orr     x2, x2, x3
    msr     sctlr_el1, x2
    isb
    mov     x29, xzr
    adrp    x19, __init_start       // constructors
    add     x19, x19, :lo12:__init_start
    adrp    x20, __init_end
    add     x20, x20, :lo12:__init_end
2:  cmp     x19, x20
    b.hs    3f
    ldr     x2, [x19], #8
    blr     x2
    b       2b
3:
    hvc     #2                      // snapshot; every input starts here
    mov     x19, x0
    mov     x20, x1
    mov     x2, sp
    bl      noresidue_before_input
    mov     x0, x19
    mov     x1, x20
    bl      LLVMFuzzerTestOneInput
    hvc     #1                      // done

// `asan.c` has another one.
.weak noresidue_before_input
noresidue_before_input:
    ret

// These do not return, and leave the caller in x30 for the crash report.
.global noresidue_panic, __assert_fail, abort
__assert_fail:
    mov     x0, #0xa55e
    b       noresidue_panic
abort:
    mov     x0, #0xab04
noresidue_panic:                    // x0 = code
    hvc     #3

.pool
.section .bss
.balign 4096
page_table:
    .space  4096
