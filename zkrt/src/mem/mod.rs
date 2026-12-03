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


/// Reserves usable heap memory of `element_size * element_count` bytes
/// and additional space for a `AllocHeader`.
#[unsafe(no_mangle)]
pub extern "C" fn zkrt_alloc(
    element_size: usize,
    element_count: usize,
    holds_pointer: bool,
) -> *const ()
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
        return core::ptr::null();
    }

    // Write the allocation header and return the position of the first element after it (index = 0)
    let location = location as *mut AllocHeader;
    *unsafe { &mut *location } = header;
    (unsafe { location.offset(1) }) as *const ()
}


/// Returns the `AllocHeader` of `addr`
///
/// # Safety
/// `addr` must be a valid allocation allocated by `zkrt_alloc` !
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zkrt_read_alloc_header<'a>(addr: *const ()) -> &'a AllocHeader
{
    unsafe { &*(addr as *const AllocHeader).offset(-1) }
}


/// Returns the element count of the allocation at `addr`
///
/// # Safety
/// `addr` must be a valid allocation allocated by `zkrt_alloc` !
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zkrt_len(addr: *const ()) -> u64
{
    unsafe { zkrt_read_alloc_header(addr) }.element_count
}
