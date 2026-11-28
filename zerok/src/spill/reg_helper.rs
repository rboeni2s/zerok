use crate::annotator::{EnvEntry, Kind};
use crate::reg_util::RegCounter;
use crate::spill::{RegNum, cfg::CfgRegs};
use ir::{IrChunk, IrReg, IrTypedReg};


/// Extracts the R register number from a value (like `EnvEntry` or `IrTypedReg`)
pub trait GetRegR
{
    fn get_r_reg_of(&self) -> Option<RegNum>;
}


impl GetRegR for EnvEntry
{
    fn get_r_reg_of(&self) -> Option<RegNum>
    {
        match self
        {
            EnvEntry::Register(reg) => Some(RegNum(*reg)),
            EnvEntry::Global(_) | EnvEntry::Label(_) | EnvEntry::Atom(_) => None,
        }
    }
}

impl GetRegR for IrTypedReg<Kind>
{
    fn get_r_reg_of(&self) -> Option<RegNum>
    {
        match self.reg
        {
            IrReg::R(reg) => Some(RegNum(reg)),
            IrReg::G(_) => None,
        }
    }
}

pub fn operands<'a, G: GetRegR + 'a>(vals: impl IntoIterator<Item = &'a G>) -> Vec<RegNum>
{
    vals.into_iter()
        .filter_map(|item| item.get_r_reg_of())
        .collect()
}


/// A register counter that continues after the highest register of `chunks`.
///
/// For ir that was not built by the compiler (e.g. in tests). The compiler itself passes on the
/// counter of each function (see `FunctionEntry::regs`) and never needs to count again.
pub fn counter_after(chunks: &[IrChunk<EnvEntry, Kind>]) -> RegCounter
{
    let next = chunks
        .iter()
        .flat_map(|c| c.cfg_def().into_iter().chain(c.cfg_use()))
        .map(|reg| reg.0 + 1)
        .max()
        .unwrap_or_default();

    RegCounter::starting_at(next)
}
