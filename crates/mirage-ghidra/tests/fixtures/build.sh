#!/bin/sh
# Rebuilds the binaries in this folder. Needs zig, clang-cl, MinGW-w64 and Xcode.
# Debug information records paths, so everything happens in a neutral place.
set -eu
here="$(cd "$(dirname "$0")" && pwd)"
work=/tmp/mirage-fixtures
mkdir -p "$work"
cp "$here"/*.c "$here"/*.m "$here"/*.cpp "$here"/*.h "$work"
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
# The same program for other processors, without symbols.
while read -r name target; do
    zig cc -target "$target" -O1 -s -fno-sanitize=all -o "shop-$name.elf" shop.c </dev/null
done <<'TARGETS'
x86 x86-linux-gnu.2.28
arm arm-linux-gnueabihf.2.28
mips mips-linux-gnueabihf.2.28
powerpc powerpc-linux-gnueabihf.2.28
powerpc64 powerpc64le-linux-gnu.2.28
riscv64 riscv64-linux-gnu.2.28
loongarch64 loongarch64-linux-gnu.2.36
TARGETS
# A static library of two object files that use each other.
while read -r name target; do
    for part in push print; do
        zig cc -target "$target" -O1 -g -fno-sanitize=all -c "stack-$part.c" -o "stack-$part.o" </dev/null
    done
    rm -f "libstack-$name.a"
    zig ar rcs "libstack-$name.a" stack-push.o stack-print.o
done <<'TARGETS'
linux-x64 x86_64-linux-gnu.2.28
macos-arm64 aarch64-macos
windows-arm64 aarch64-windows-gnu
linux-mips mips-linux-gnueabihf.2.28
TARGETS
# A stripped program that contains the library.
zig cc -target x86_64-linux-gnu.2.28 -O1 -s -fno-sanitize=all -o uses-stack.elf uses-stack.c libstack-linux-x64.a
# Programs whose types have to be found in the code.
zig cc -target aarch64-linux-gnu.2.28 -O2 -s -fno-sanitize=all -o words-arm64.elf words.c
zig cc -target arm-linux-gnueabihf.2.28 -O2 -s -fno-sanitize=all -o words-arm.elf words.c
x86_64-w64-mingw32-gcc -O2 -s -o words.exe words.c
x86_64-w64-mingw32-gcc -O2 -s -municode -mwindows -o desk64.exe desk.c -lole32 -luuid
i686-w64-mingw32-gcc -O2 -s -municode -mwindows -o desk32.exe desk.c -lole32 -luuid
zig c++ -target x86_64-linux-gnu.2.28 -O1 -g0 -fno-sanitize=all -c -o figures.o figures.cpp
# Objective-C needs the SDK of the Mac this runs on.
while read -r arch version; do
    clang -arch "$arch" "-mmacosx-version-min=$version" -O2 -fobjc-arc -framework Foundation \
        -framework CoreGraphics -Wl,-x -o "notes-$arch" notes.m
    strip "notes-$arch"
done <<'TARGETS'
arm64 14.0
x86_64 10.14
TARGETS
cp notes-arm64 notes-x86_64 "$here"
cp words* desk*.exe figures.o "$here"
cp shop-*.elf uses-stack.elf libstack-*.a "$here"
cp shop.elf shop-stripped-arm64.elf shop-stripped.exe scene.exe scene.pdb "$here"
rm -r "$work"
