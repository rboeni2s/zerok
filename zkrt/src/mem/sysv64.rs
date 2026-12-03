#![rustfmt::skip]


use core::arch::naked_asm;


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


