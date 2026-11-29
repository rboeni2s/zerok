//! ```text
//! IIC           color_and_spill::<A>                           -> to_iic
//! NASM<A>       lower_runtime_calls -> color_and_spill::<A>    -> emit (not implemented yet)
//! ```


pub mod runtime;


use crate::{
    config::{Backend, Config},
    gen_ir::FuncIr,
    spill::{
        arch::target::{SysV64, Target},
        color_and_spill,
    },
};
use ir::ToIIC;
use runtime::lower_runtime_calls;


/// Runs the backend chosen in `config` on the ir of all functions and returns its output
pub fn compile(mut funcs: Vec<FuncIr>, config: &Config) -> anyhow::Result<String>
{
    match config.backend
    {
        Backend::Iic { allocate_for } =>
        {
            if let Some(target) = allocate_for
            {
                funcs
                    .iter_mut()
                    .for_each(|func| allocate(target, func, config));
            }

            Ok(funcs
                .into_iter()
                .flat_map(|func| func.chunks)
                .collect::<Vec<_>>()
                .to_iic())
        }

        Backend::Nasm(target) =>
        {
            for func in &mut funcs
            {
                lower_runtime_calls(&mut func.chunks, &func.regs);
                allocate(target, func, config);
            }

            anyhow::bail!("The NASM emitter for {target:?} is not implemented yet")
        }
    }
}


/// The register allocation of `target` for a single function
fn allocate(target: Target, func: &mut FuncIr, config: &Config)
{
    match target
    {
        Target::SysV64 =>
        {
            color_and_spill::<SysV64>(&mut func.chunks, &func.regs, config);
        }
    }
}
