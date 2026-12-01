#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
mod sysv64;
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
use sysv64::*;


#[unsafe(no_mangle)]
pub unsafe extern "C" fn zkrt_alloc(size: usize, _holds_pointer: usize) -> usize
{
    let location = unsafe { alloc_helper(size as u64) };

    // Allocation failed?
    if location < 0
    {
        return 0;
    }

    location as usize
}
