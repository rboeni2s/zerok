//! The symbols of a whole program.
//!
//! Collected once before anything is written: the `extern` directives and the `.bss` section
//! need all of them, and the emitter needs to know for every label it references whether it is
//! defined in the program or extern (position independent code reaches extern symbols through
//! the PLT and the GOT).

use crate::{
    annotator::{EnvEntry, Kind},
    gen_ir::FuncIr,
};
use ir::{IrChunk, IrReg, IrTypedReg};
use std::collections::BTreeSet;


/// The symbols of a program.
///
/// The sets are sorted, which keeps the output the same in every run.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Symbols
{
    /// The functions defined in the program.
    pub defined: BTreeSet<String>,

    /// The labels the program references (calls, addresses) but does not define.
    pub externs: BTreeSet<String>,

    /// The global (`G`) registers, each gets a word in `.bss`.
    pub globals: BTreeSet<usize>,
}


impl Symbols
{
    /// Collects the symbols of all functions in `funcs`.
    pub fn collect<'a>(funcs: impl IntoIterator<Item = &'a FuncIr>) -> Self
    {
        let mut symbols = Self::default();
        let mut referenced = BTreeSet::new();

        for func in funcs
        {
            for chunk in &func.chunks
            {
                if let IrChunk::Func { name, .. } = chunk
                {
                    symbols.defined.insert(name.clone());
                }

                // Jump targets (`Label`, `Jump`, `CondJump`) are no operands, they are always
                // defined
                for operand in operands(chunk)
                {
                    match operand
                    {
                        EnvEntry::Label(label) =>
                        {
                            referenced.insert(label.clone());
                        }
                        EnvEntry::Global(reg) =>
                        {
                            symbols.globals.insert(*reg);
                        }
                        EnvEntry::Register(_) | EnvEntry::Atom(_) => (),
                    }
                }

                for reg in typed_regs(chunk)
                {
                    if let IrReg::G(reg) = reg.reg
                    {
                        symbols.globals.insert(reg);
                    }
                }
            }
        }

        symbols.externs = &referenced - &symbols.defined;
        symbols
    }

    /// Returns whether `label` is extern, i.e. not defined in the program.
    pub fn is_extern(&self, label: &str) -> bool
    {
        !self.defined.contains(label)
    }
}


/// Returns all operands `chunk` reads.
fn operands(chunk: &IrChunk<EnvEntry, Kind>) -> Vec<&EnvEntry>
{
    match chunk
    {
        IrChunk::Bin { lhs, rhs, .. } => vec![lhs, rhs],
        IrChunk::Una { arg, .. } => vec![arg],
        IrChunk::Bind { val, .. } => vec![val],
        IrChunk::Call { target, args, .. } => std::iter::once(target).chain(args).collect(),
        IrChunk::Ret { val } => vec![val],
        IrChunk::CondJump { val, .. } => vec![val],
        IrChunk::MemAlloc { size, .. } => vec![size],
        IrChunk::MemWrite { value, offset, .. } => vec![value, offset],
        IrChunk::MemRead { base, offset, .. } => vec![base, offset],
        IrChunk::SpillStore { value, .. } => vec![value],

        IrChunk::Func { .. }
        | IrChunk::Label { .. }
        | IrChunk::Jump { .. }
        | IrChunk::SpillLoad { .. }
        | IrChunk::Frame { .. } => vec![],
    }
}


/// Returns all typed registers of `chunk`: the written ones and the base of a `MemWrite`.
fn typed_regs(chunk: &IrChunk<EnvEntry, Kind>) -> Vec<&IrTypedReg<Kind>>
{
    match chunk
    {
        IrChunk::Func { args, .. } => args.iter().collect(),

        IrChunk::Bin { reg, .. }
        | IrChunk::Una { reg, .. }
        | IrChunk::Bind { reg, .. }
        | IrChunk::Call { reg, .. }
        | IrChunk::MemAlloc { reg, .. }
        | IrChunk::MemRead { reg, .. }
        | IrChunk::SpillLoad { reg, .. } => vec![reg],

        IrChunk::MemWrite { base, .. } => vec![base],

        IrChunk::Ret { .. }
        | IrChunk::Label { .. }
        | IrChunk::Jump { .. }
        | IrChunk::CondJump { .. }
        | IrChunk::SpillStore { .. }
        | IrChunk::Frame { .. } => vec![],
    }
}


#[cfg(test)]
mod tests
{
    use super::*;
    use crate::reg_util::RegCounter;

    #[test]
    fn collects_defined_extern_and_globals()
    {
        let reg = |reg| {
            IrTypedReg {
                reg,
                kind: Kind::I64,
            }
        };

        let func = FuncIr {
            chunks: vec![
                IrChunk::Func {
                    name: "zk_f".into(),
                    args: vec![],
                },
                // Eigene funktion als adresse, in ein global geschrieben
                IrChunk::MemWrite {
                    value: EnvEntry::Label("zk_f".into()),
                    base: reg(IrReg::G(257)),
                    offset: EnvEntry::Atom(crate::parser::atom::Atom::Int(0)),
                },
                IrChunk::Call {
                    target: EnvEntry::Label("ice_print".into()),
                    args: vec![EnvEntry::Global(256)],
                    reg: reg(IrReg::R(256)),
                },
                IrChunk::Jump {
                    name: "zkl_f_1".into(),
                },
            ],
            regs: RegCounter::default(),
        };

        let symbols = Symbols::collect([&func]);

        assert_eq!(symbols.defined, BTreeSet::from(["zk_f".into()]));
        assert_eq!(symbols.externs, BTreeSet::from(["ice_print".into()]));
        assert_eq!(symbols.globals, BTreeSet::from([256, 257]));
        assert!(symbols.is_extern("ice_print"));
        assert!(!symbols.is_extern("zk_f"));
    }
}
