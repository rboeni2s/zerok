#![no_std]
#![feature(abort_immediate, custom_inner_attributes)]
#![allow(unused)]


#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> !
{
    core::process::crash()
}


pub mod io;
pub mod mem;
pub mod sys;
