#![rustfmt::skip]


use core::arch::naked_asm;

// see /usr/include/bits/mman-linux.h
const PROT_READ:     u64 = 1 << 0;
const PROT_WRITE:    u64 = 1 << 1;

const MAP_PRIVATE:   u64 = 1 << 1;
const MAP_ANONYMOUS: u64 = 1 << 5;


/// mmap syscall
#[unsafe(naked)]
#[unsafe(no_mangle)]
pub unsafe extern "sysv64" fn sys_mmap(addr: u64, len: u64, prot: u64, flags: u64, fd: i64, off: i64) -> i64
{
    naked_asm!(
        "mov r10, rcx",
        "mov rax, 9",
        "syscall",
        "ret"
    )
}


/// Allocates `len` bytes of memory using mmap
#[unsafe(naked)]
pub unsafe extern "sysv64" fn alloc_helper(len: u64) -> i64
{
    // sys_mmap(addr: 0, len: len, prot: PROT_READ | PROT_WRITE, flags: MAP_PRIVATE | MAP_ANONYMOUS, fd: -1, off: 0)
    naked_asm!(
        "mov rsi, rdi",     // len: len
        "xor rdi, rdi",     // addr: 0
        "mov rdx, 3",       // prot: PROT_READ | PROT_WRITE = 3
        "mov rcx, 34",      // flags: MAP_PRIVATE | MAP_ANONYMOUS = 34
        "mov r8, -1",       // fd: -1
        "xor r9, r9",       // offset: 0
        "call sys_mmap",
        "ret"
    )
}


