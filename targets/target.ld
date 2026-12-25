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
    .data : { *(.data .data.*) } :data
    .bss : { . = ALIGN(16); __bss_start = .; *(.bss .bss.* COMMON) . = ALIGN(4096); __bss_end = .; } :data
    . = ALIGN(0x4000);
    __heap_start = .;
    /* 256 KiB of stack, then the input at the very end of RAM. */
    __heap_end = 0x41000000 - 0x40000;
    /DISCARD/ : { *(.comment) *(.eh_frame*) *(.note*) }
}
