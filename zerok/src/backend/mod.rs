//! The compiler backends and the passes each of them runs.
//!
//! ```text
//! IIC     =>                                                color_and_spill::<A> -> to_iic
//! NASM<A> =>  lower_runtime_calls -> lower_global_memory -> color_and_spill::<A> -> emit
//! ```


pub mod memory;
pub mod runtime;


mod nasm;


use crate::{
    config::{Backend, Config},
    gen_ir::FuncIr,
    spill::{
        Color,
        FloatNode,
        FrameLayout,
        GprNode,
        IntfGraph,
        IntfNode,
        RegClass,
        RegNum,
        arch::{
            Arch,
            RegFile,
            target::{SysV64, Target},
        },
        color_and_spill,
    },
};
use ir::ToIIC;
use memory::lower_global_memory;
use runtime::lower_runtime_calls;
use std::collections::{BTreeSet, HashMap};


/// Runs the backend chosen in `config` on the ir of all functions and returns its output.
pub fn compile(mut funcs: Vec<FuncIr>, config: &Config) -> anyhow::Result<String>
{
    match config.backend
    {
        Backend::Iic { allocate_for } =>
        {
            if let Some(target) = allocate_for
            {
                for func in &mut funcs
                {
                    RegAllocations::new(target, func, config);
                }
            }

            let mut chunks = Vec::new();
            for func in funcs
            {
                chunks.extend(func.chunks);
            }

            Ok(chunks.to_iic())
        }

        Backend::Nasm(target) =>
        {
            let mut allocs = Vec::with_capacity(funcs.len());

            for func in &mut funcs
            {
                lower_runtime_calls(&mut func.chunks, &func.regs);
                lower_global_memory(&mut func.chunks, &func.regs);
                allocs.push(RegAllocations::new(target, func, config));
            }

            let funcs = Vec::from_fn(allocs.len(), |i| (&funcs[i], &allocs[i]));

            match target
            {
                Target::SysV64 => nasm::emit::<SysV64>(&funcs),
            }
        }
    }
}


/// The result of the register allocation of a single function, as the emitter needs it.
pub struct RegAllocations
{
    /// The class and color of every virtual register that lives in a machine register.
    pub colors: HashMap<RegNum, (RegClass, Color)>,

    /// The stack slots of the spill code.
    pub layout: FrameLayout,

    /// The callee saved machine registers the function uses, sorted.
    ///
    /// The prologue saves and the epilogue restores them.
    pub callee_saved: Vec<(RegClass, Color)>,
}


impl RegAllocations
{
    /// Runs the register allocation of `target` for a single function.
    fn new(target: Target, func: &mut FuncIr, config: &Config) -> Self
    {
        match target
        {
            Target::SysV64 =>
            {
                let (graph, layout) =
                    color_and_spill::<SysV64>(&mut func.chunks, &func.regs, config);

                Self::from_graph::<SysV64>(&graph, layout)
            }
        }
    }

    /// Reads the colors from the colored `graph` of architecture `A`.
    fn from_graph<A: Arch>(graph: &IntfGraph, layout: FrameLayout) -> Self
    {
        let mut colors = HashMap::new();
        collect_colors::<GprNode>(graph, &mut colors);
        collect_colors::<FloatNode>(graph, &mut colors);

        let used: BTreeSet<(RegClass, Color)> = colors.values().copied().collect();
        let mut callee_saved = Vec::new();
        for (class, color) in used
        {
            if callee_saved_colors::<A>(class).contains(&color)
            {
                callee_saved.push((class, color));
            }
        }

        Self {
            colors,
            layout,
            callee_saved,
        }
    }
}


/// Puts the color of every virtual register of class `N` into `colors`.
///
/// # Panics
///
/// Panics if a virtual register has no color.
fn collect_colors<N: IntfNode>(graph: &IntfGraph, colors: &mut HashMap<RegNum, (RegClass, Color)>)
{
    for node in graph.variants::<N>()
    {
        let Some(reg) = node.id().virt()
        else
        {
            continue; // machine registers
        };

        let color = node
            .color()
            .color()
            .unwrap_or_else(|| panic!("{reg} has no color after the register allocation"));

        colors.insert(reg, (N::CLASS, color));
    }
}


/// Returns the colors of all callee saved registers of `class` on `A`.
fn callee_saved_colors<A: Arch>(class: RegClass) -> Vec<Color>
{
    fn of<F: RegFile>() -> Vec<Color>
    {
        let mut colors = Vec::new();
        for &reg in F::CALLEE_SAVED
        {
            colors.extend(F::color_of(reg));
        }
        colors
    }

    match class
    {
        RegClass::Gpr => of::<A::Gpr>(),
        RegClass::Float => of::<A::Float>(),
    }
}


#[cfg(test)]
mod tests
{
    use super::*;
    use crate::{annotator::EnvEntry, annotator::Kind, reg_util::RegCounter};
    use ir::{IrChunk, IrOp, IrReg, IrTypedReg};

    fn tr(reg: usize) -> IrTypedReg<Kind>
    {
        IrTypedReg {
            reg: IrReg::R(reg),
            kind: Kind::I64,
        }
    }

    /// f(R256): R257 = g(R256); R258 = R256 + R257; return R258
    ///
    /// R256 lebt über den call und landet in einem callee-saved register
    #[test]
    fn reg_allocations_of_call()
    {
        let mut func = FuncIr {
            chunks: vec![
                IrChunk::Func {
                    name: "f".into(),
                    args: vec![tr(256)],
                },
                IrChunk::Call {
                    target: EnvEntry::Label("g".into()),
                    args: vec![EnvEntry::Register(256)],
                    reg: tr(257),
                },
                IrChunk::Bin {
                    op: IrOp::Add,
                    lhs: EnvEntry::Register(256),
                    rhs: EnvEntry::Register(257),
                    reg: tr(258),
                },
                IrChunk::Ret {
                    val: EnvEntry::Register(258),
                },
            ],
            regs: RegCounter::starting_at(259),
        };

        let allocs = RegAllocations::new(Target::SysV64, &mut func, &Config::default());

        // Jedes register der funktion (inklusive der kopien der aufrufkonvention) hat eine farbe
        for reg in [256, 257, 258]
        {
            assert_eq!(allocs.colors[&RegNum(reg)].0, RegClass::Gpr);
        }

        let (class, color) = allocs.colors[&RegNum(256)];
        let callee: Vec<Color> = callee_saved_colors::<SysV64>(RegClass::Gpr);
        assert!(callee.contains(&color));
        assert_eq!(allocs.callee_saved, vec![(class, color)]);
    }
}
