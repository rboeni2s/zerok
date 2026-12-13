#![allow(unused)]

//! A text buffer for NASM source with a uniform line format.
//!
//! ```text
//! section .text           asm.section(".text")
//! global main             asm.directive("global main")
//! zk_f:                   asm.label("zk_f")
//!     mov     eax, 1      asm.ins("mov", &[eax, Operand::Imm(1)])
//!     ret                 asm.ins("ret", &[])
//!     ; text              asm.comment("text")
//! ```

use super::operand::Operand;
use std::fmt::Write;


/// Column of the first operand, mnemonics are padded to it.
const OPERAND_COLUMN: usize = 8;


/// Collects the lines of a NASM source file.
#[derive(Debug, Default)]
pub struct Asm
{
    out: String,
}


impl Asm
{
    /// Writes `section name`, e.g. `.text`, `.bss` or `.rodata`.
    pub fn section(&mut self, name: &str) -> &mut Self
    {
        self.line(format_args!("section {name}"))
    }

    /// Writes a directive or data line without indentation, e.g. `default rel` or
    /// `extern ice_print`.
    pub fn directive(&mut self, text: &str) -> &mut Self
    {
        self.line(format_args!("{text}"))
    }

    /// Writes the label `name:`.
    pub fn label(&mut self, name: &str) -> &mut Self
    {
        self.line(format_args!("{name}:"))
    }

    /// Writes an instruction: `    mnemonic op1, op2`.
    pub fn ins(&mut self, mnemonic: &str, operands: &[Operand]) -> &mut Self
    {
        if operands.is_empty()
        {
            return self.line(format_args!("    {mnemonic}"));
        }

        let operands = operands
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");

        // At least one space, even if the mnemonic is longer than the column (`cvttsd2si`)
        let pad = OPERAND_COLUMN - 1;
        self.line(format_args!("    {mnemonic:<pad$} {operands}"))
    }

    /// Writes the comment `    ; text`.
    pub fn comment(&mut self, text: &str) -> &mut Self
    {
        self.line(format_args!("    ; {text}"))
    }

    /// Writes an empty line.
    pub fn blank(&mut self) -> &mut Self
    {
        self.out.push('\n');
        self
    }

    /// Returns the finished source.
    pub fn finish(self) -> String
    {
        self.out
    }

    fn line(&mut self, line: std::fmt::Arguments<'_>) -> &mut Self
    {
        // Writing into a String never fails
        let _ = writeln!(self.out, "{line}");
        self
    }
}


#[cfg(test)]
mod tests
{
    use super::*;
    use crate::{
        backend::nasm::operand::{Mem, Width},
        spill::arch::target::SysV64Gpr,
    };

    #[test]
    fn formats_lines()
    {
        let mut asm = Asm::default();
        asm.directive("default rel")
            .section(".text")
            .label("zk_f")
            .ins(
                "mov",
                &[
                    Mem::base(SysV64Gpr::Rbp, -8).sized(Width::B64).into(),
                    Operand::Imm(0),
                ],
            )
            .comment("done")
            .ins("ret", &[])
            .blank();

        assert_eq!(
            asm.finish(),
            "default rel\n\
             section .text\n\
             zk_f:\n    \
             mov     qword [rbp - 8], 0\n    \
             ; done\n    \
             ret\n\
             \n"
        );
    }
}
