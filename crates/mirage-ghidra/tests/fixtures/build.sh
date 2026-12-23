#!/bin/sh
# Rebuilds the binaries in this folder. Needs zig, clang-cl and MinGW-w64.
# Debug information records paths, so everything happens in a neutral place.
set -eu
here="$(cd "$(dirname "$0")" && pwd)"
work=/tmp/mirage-fixtures
mkdir -p "$work"
cp "$here"/*.c "$work"
cd "$work"
export ZIG_GLOBAL_CACHE_DIR="$work/zig"
zig cc -target x86_64-linux-gnu.2.28 -O1 -g -fno-sanitize=all -o shop.elf shop.c
zig cc -target aarch64-linux-gnu.2.28 -O1 -s -fno-sanitize=all -o shop-stripped-arm64.elf shop.c
x86_64-w64-mingw32-gcc -O1 -s -o shop-stripped.exe shop.c
clang-cl --target=x86_64-pc-windows-msvc /Z7 /O2 /GS- /c scene.c /Foscene.obj
link="$(find "$(rustc --print sysroot)" -name rust-lld | head -1)"
cp "$link" "$work/rust-lld"
DYLD_LIBRARY_PATH="$(rustc --print sysroot)/lib" "$work/rust-lld" -flavor link /nologo /debug /entry:entry /subsystem:console /nodefaultlib \
    /pdbaltpath:scene.pdb /out:scene.exe /pdb:scene.pdb scene.obj
cp shop.elf shop-stripped-arm64.elf shop-stripped.exe scene.exe scene.pdb "$here"
rm -r "$work"
