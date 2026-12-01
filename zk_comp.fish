#! /usr/bin/env fish

mkdir -p build
set file (path basename -E $argv[1])
target/release/zerok $argv[1] --sysv64 >build/$file.as
nasm -felf64 build/$file.as -o build/$file.o
ld build/$file.o zkrt/target/x86_64-unknown-linux-gnu/release/libzkrt.a -o build/$file
