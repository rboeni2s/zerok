#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
mod sysv64;
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
use sysv64::*;


use bitflags::bitflags;


bitflags! {
    pub struct MemFlags: u32
    {
        const PointerElements = 1 << 1;
        const GcMarked        = 1 << 2;
    }
}


#[repr(C, packed)]
pub struct AllocHeader
{
    pub flags: MemFlags,
    pub element_size: u32,
    pub element_count: u64,
}


#[unsafe(no_mangle)]
pub extern "C" fn zkrt_alloc(
    element_size: usize,
    element_count: usize,
    holds_pointer: bool,
) -> usize
{
    const HEADER_SIZE: usize = core::mem::size_of::<AllocHeader>();

    let flags = {
        if holds_pointer
        {
            MemFlags::PointerElements
        }
        else
        {
            MemFlags::empty()
        }
    };

    let header = AllocHeader {
        flags,
        element_size: element_size as u32,
        element_count: element_count as u64,
    };

    let size = element_size * element_count + HEADER_SIZE;

    let location = unsafe { alloc_helper(size as u64) };

    // Allocation failed?
    if location < 0
    {
        return 0;
    }

    // Return the address of the data section of the allocation so that the first element is at
    // `addr + 0` and the header is at `addr - HEADER_SIZE`
    location as usize + HEADER_SIZE
}
