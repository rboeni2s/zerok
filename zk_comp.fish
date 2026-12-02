#! /usr/bin/env fish

mkdir -p build
set file (path basename -E $argv[1])

# In tempfile kompilieren...
set tmp (mktemp)
if not target/release/zerok $argv[1] --sysv64 >$tmp
    # Wenn es einen Fehler gab, den nach stdout printen damit men den fehler lesen kann
    cat $tmp
    rm -f $tmp
    exit 1
end

# Falls es keinen fehler gab die tempfile nach build verschieben und mit nasm bauen und linken
mv $tmp build/$file.as
nasm -felf64 build/$file.as -o build/$file.o; or exit 1
mold build/$file.o zkrt/target/x86_64-unknown-linux-gnu/release/libzkrt.a -o build/$file; or exit 1
