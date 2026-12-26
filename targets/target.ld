/* 16 MiB of RAM at 1 GiB. Code gets a segment of its own: the fuzzer looks for
   branches in executable segments, and must not mistake data for code. */
ENTRY(_start)
PHDRS { text PT_LOAD FLAGS(5); rodata PT_LOAD FLAGS(4); data PT_LOAD FLAGS(6); }
SECTIONS {
    . = 0x40010000;
    .text : { *(.text.start) *(.text .text.*) } :text
    . = ALIGN(0x4000);
    .rodata : { *(.rodata .rodata.*) } :rodata
    . = ALIGN(0x4000);
    .init_array : {
        __init_start = .;
        KEEP(*(SORT_BY_INIT_PRIORITY(.init_array.*)))
        KEEP(*(.init_array))
        __init_end = .;
    } :data
    __sancov_guards : { *(__sancov_guards) } :data
    .data : { *(.data .data.*) } :data
    .bss : { . = ALIGN(16); __bss_start = .; *(.bss .bss.* COMMON) . = ALIGN(4096); __bss_end = .; } :data
    . = ALIGN(0x4000);
    __heap_start = .;
    /* 256 KiB of stack, then the input at the very end of RAM. Before those,
       with AddressSanitizer, the shadow of all 16 MiB. */
    __heap_end = 0x41000000 - 0x40000 - (DEFINED(__asan_shadow_offset) ? 0x200000 : 0);
    /DISCARD/ : { *(.comment) *(.eh_frame*) *(.note*) *(.fini_array*) }
}
