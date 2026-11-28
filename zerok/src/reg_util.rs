use crate::annotator::{Env, EnvEntry};
use std::{
    cell::Cell,
    rc::Rc,
    sync::atomic::{AtomicUsize, Ordering},
};


/// The numbers below are reserved (see [`FnReserved`] and [`GbReserved`])
pub const REGISTER_RANGE_START: usize = u8::MAX as usize + 1;
static GLOBAL_REGISTER: AtomicUsize = AtomicUsize::new(REGISTER_RANGE_START);


/// Hands out the R registers of one function.
///
/// Every function has its own counter, the numbering starts anew in each function.
/// The annotator, the ir generation and the register allocation (spill code) of a function all
/// draw from the same counter, so the registers they create never collide.
/// Clones share the counter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegCounter(Rc<Cell<usize>>);


impl Default for RegCounter
{
    fn default() -> Self
    {
        Self::starting_at(REGISTER_RANGE_START)
    }
}


impl RegCounter
{
    /// A counter whose first register is `first` (at least [`REGISTER_RANGE_START`])
    pub fn starting_at(first: usize) -> Self
    {
        Self(Rc::new(Cell::new(first.max(REGISTER_RANGE_START))))
    }

    /// Returns a new, unused register
    pub fn next(&self) -> usize
    {
        let reg = self.0.get();
        self.0.set(reg + 1);
        reg
    }
}


#[repr(u8)]
pub enum FnReserved
{
    Return,
}


impl From<FnReserved> for usize
{
    fn from(val: FnReserved) -> Self
    {
        val as u8 as usize
    }
}


#[repr(u8)]
pub enum GbReserved
{
    /// This symbols is a extern symbol.
    Extern,
}


impl From<GbReserved> for usize
{
    fn from(val: GbReserved) -> Self
    {
        val as u8 as usize
    }
}


/// Puts a new register of the function of `env` into the store and returns its cell
pub fn new_register(env: &Env<'_, EnvEntry>) -> usize
{
    env.put(EnvEntry::Register(env.regs().next()))
}


/// Returns a new, unused register
pub fn next_global_register() -> usize
{
    GLOBAL_REGISTER.fetch_add(1, Ordering::Relaxed)
}


/// Resets the register counter
pub fn reset_global_register()
{
    GLOBAL_REGISTER.store(REGISTER_RANGE_START, Ordering::Relaxed);
}
