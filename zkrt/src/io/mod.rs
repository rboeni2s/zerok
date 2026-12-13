use core::mem::MaybeUninit;


use crate::mem;

/// Prints a string of 32bit code points at `addr` as UTF-8 string to stdout
///
/// # Safety
/// `addr` must be a valid allocation allocated by `zkrt_alloc` !
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zkrt_print(addr: *const char)
{
    // Write the string to stdout in 4kb chunks
    const BUFFER_SIZE: usize = 4096;

    // Get the allocation header and use its element count
    // together with addr to construct a slice over all characters of this string
    let header = unsafe { mem::zkrt_read_alloc_header(addr as _) };
    let string = unsafe { core::slice::from_raw_parts(addr, header.element_count as usize) };

    // The 32bit code points need to be utf8 encoded.
    // To do that char_buffer is used to store only the bytes
    // of a code point that are needed to encode it.
    let mut char_buffer = [0u8; 4];

    let mut pos = 0;
    let mut out_buffer = [const { MaybeUninit::<u8>::uninit() }; BUFFER_SIZE]; // Use MaybeUninit here to prevent a 4kb memset of zeros...

    for character in string
    {
        if BUFFER_SIZE - pos < 4
        {
            crate::sys::write(1, out_buffer.as_ptr() as *const _, pos as u64);
            pos = 0;
        }

        let utf8_bytes = character.encode_utf8(&mut char_buffer).as_bytes();

        for i in 0..utf8_bytes.len()
        {
            out_buffer[pos + i].write(utf8_bytes[i]);
        }

        pos += utf8_bytes.len();
    }

    crate::sys::write(1, out_buffer.as_ptr() as *const _, pos as u64);
}
