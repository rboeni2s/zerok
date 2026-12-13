//! NASM assembly for x86-64 targets.
//!
//! ```text
//! default rel                     addresses of labels are relative to rip
//! section .text
//! global main                     the entry point, the C runtime calls it
//! extern ice_print                every referenced label the program does not define
//! zk_f: ...                       the functions (see `func`)
//! section .bss
//! zkg_256: resq 1                 a word for every global register
//! section .note.GNU-stack ...     no executable stack
//! ```
//!
//! The code is position independent: labels are only reached relative to `rip`
//! (`lea reg, [rel label]`), extern functions are called through the PLT (`call f wrt ..plt`)
//! and their addresses are read from the GOT (`[rel f wrt ..got]`). There are no absolute
//! addresses in the code or the data.

pub mod func;
pub mod operand;
pub mod symbols;
pub mod writer;

use crate::{
    backend::{
        RegAllocations,
        nasm::operand::{Operand, Width},
    },
    gen_ir::{ENTRY_POINT, FuncIr},
    spill::arch::{
        Arch,
        target::{SysV64Gpr, SysV64Xmm},
    },
};
use func::FuncEmitter;
use operand::global_label;
use symbols::Symbols;
use writer::Asm;


/// An architecture with the x86-64 register files, whose colors have names in NASM.
pub trait X86Arch: Arch<Gpr = SysV64Gpr, Float = SysV64Xmm> {}
impl<A: Arch<Gpr = SysV64Gpr, Float = SysV64Xmm>> X86Arch for A {}


/// Returns the NASM source of the whole program.
pub fn emit<A: X86Arch>(funcs: &[(&FuncIr, &RegAllocations)]) -> anyhow::Result<String>
{
    let symbols = Symbols::collect(funcs.iter().map(|&(func, _)| func));
    let mut asm = Asm::default();

    header(&mut asm, &symbols);

    for &(func, allocs) in funcs
    {
        FuncEmitter::<A>::new(func, allocs, &symbols, &mut asm).emit()?;
    }

    data(&mut asm, &symbols);

    Ok(asm.finish())
}


/// Writes `default rel`, the start of `.text`, the visibility of the symbols and the entry point
/// `_start`.
fn header(asm: &mut Asm, symbols: &Symbols)
{
    asm.directive("default rel").blank().section(".text");

    if symbols.defined.contains(ENTRY_POINT)
    {
        asm.directive(&format!("global {ENTRY_POINT}"));
    }

    for label in &symbols.externs
    {
        asm.directive(&format!("extern {label}"));
    }

    asm.blank()
        .directive(";Entry Point Setup")
        .directive("global _start")
        .label("_start")
        .ins("call", &[Operand::Label(ENTRY_POINT.into())])
        .ins(
            "mov",
            &[
                Operand::Gpr(SysV64Gpr::Rdi, Width::B64),
                Operand::Gpr(SysV64Gpr::Rax, Width::B64),
            ],
        )
        .ins(
            "mov",
            &[Operand::Gpr(SysV64Gpr::Rax, Width::B64), Operand::Imm(231)],
        )
        .ins("syscall", &[])
        .ins("ud2", &[]); // crash if the syscall did not stop the program...
}


/// Writes the data sections after the code.
fn data(asm: &mut Asm, symbols: &Symbols)
{
    if !symbols.globals.is_empty()
    {
        asm.blank().section(".bss");

        for &reg in &symbols.globals
        {
            asm.directive(&format!("{}: resq 1", global_label(reg)));
        }
    }

    // Without this section the linker assumes the code needs an executable stack
    asm.blank()
        .section(".note.GNU-stack noalloc noexec nowrite progbits");
}
