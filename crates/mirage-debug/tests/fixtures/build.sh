#!/bin/sh
# Builds count.c for boards without an operating system, and native.c for systems. Needs zig,
# LLVM's objcopy and the MinGW compilers.
set -e
cd "$(dirname "$0")"
objcopy="${OBJCOPY:-$(command -v llvm-objcopy || echo /opt/homebrew/opt/llvm/bin/llvm-objcopy)}"
script="$(mktemp)"

# build <name> <target> <address of code> <address of data> [flags...]
build() {
    name="count-$1.elf"
    target="$2"
    cat >"$script" <<LINK
SECTIONS {
  . = $3;
  .text : { KEEP(*(.vectors)) *(.text*) }
  .rodata : { *(.rodata*) }
  .eh_frame : { *(.eh_frame*) }
  .ARM.extab : { *(.ARM.extab*) }
  .ARM.exidx : { *(.ARM.exidx*) }
  . = $4;
  .data : { *(.data* .sdata*) }
  .bss : { *(.bss* .sbss* COMMON) }
  /DISCARD/ : { *(.comment) *(.note*) }
}
LINK
    shift 4
    zig cc -target "$target" -g -O1 -ffreestanding -nostdlib -fno-stack-protector \
        -fno-sanitize=undefined -funwind-tables -T "$script" -Wl,-e,_start \
        -Wl,-z,max-page-size=4096 "$@" -o "$name" count.c
    "$objcopy" --strip-debug --keep-section=.debug_frame "$name"
}

build arm64 aarch64-freestanding-none 0x40080000 0x40090000 -mcpu=generic-neon-fp_armv8
build riscv64 riscv64-freestanding-none 0x80000000 0x80010000 -mcmodel=medium
build mips mips-freestanding-eabi 0x80100000 0x80110000 -mno-abicalls -fno-pic -G0
build cortex thumb-freestanding-eabi 0 0x20000000 -mcpu=cortex_m3
build arm arm-freestanding-eabi 0x40010000 0x40020000 -mcpu=cortex_a15
rm "$script"

flags="-g -O1 -fno-sanitize=undefined"
zig cc -target x86_64-linux-musl $flags -fPIE -pie -o native native.c
"$objcopy" --strip-debug native
for pair in x86_64:native.exe i686:native32.exe; do
    # These keep their names in the file itself.
    "${pair%%:*}-w64-mingw32-gcc" -O1 -Wl,--dynamicbase -o "${pair#*:}" native.c
done
