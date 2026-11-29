pub mod operand;
pub mod writer;

use crate::{backend::RegAllocations, gen_ir::FuncIr, spill::arch::Arch};


pub fn emit<A: Arch>(funcs: &[(&FuncIr, &RegAllocations)]) -> anyhow::Result<String>
{
    todo!("Scaffolding");

    for (func, regs) in funcs
    {
        todo!("function impl");
    }

    Ok(String::new())
}
