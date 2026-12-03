#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
mod sysv64;
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
use sysv64::*;


#[inline]
pub extern "C" fn write(fd: u64, buffer: *const u8, length: u64) -> i64
{
    unsafe { sys_write(fd, buffer, length) }
}
