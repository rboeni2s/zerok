#![rustfmt::skip]


use core::arch::naked_asm;

// see /usr/include/bits/mman-linux.h
pub const PROT_READ:     u64 = 1 << 0;
pub const PROT_WRITE:    u64 = 1 << 1;

pub const MAP_PRIVATE:   u64 = 1 << 1;
pub const MAP_ANONYMOUS: u64 = 1 << 5;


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


/// write syscall
#[unsafe(naked)]
#[unsafe(no_mangle)]
pub unsafe extern "sysv64" fn sys_write(fd: u64, buffer: *const u8, length: u64) -> i64
{
    naked_asm!(
        "mov rax, 1",
        "syscall",
        "ret"
    )
}


