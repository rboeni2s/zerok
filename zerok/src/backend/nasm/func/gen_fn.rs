use crate::{
    annotator::{EnvEntry, Kind},
    backend::nasm::{
        X86Arch,
        func::{Dst, FuncEmitter, Src},
        operand::{Operand, Width},
    },
};
use anyhow::Result;
use ir::IrTypedReg;


impl<'a, A: X86Arch> FuncEmitter<'a, A>
{
    pub(super) fn emit_bind(&mut self, val: &EnvEntry, reg: &IrTypedReg<Kind>) -> Result<()>
    {
        let Some(dst) = self.dst(reg)?
        else
        {
            // Do not generate code for storing none values
            return Ok(());
        };

        // Get the source of the instruction
        let (src, kind) = self.src(val, reg.kind)?;

        match dst
        {
            Dst::Reg(dst_reg) =>
            {
                if kind == reg.kind
                {
                    self.emit_load_into(dst_reg, src, reg.kind)?;
                }
                else
                {
                    self.emit_convert_into(dst_reg, reg.kind, src, kind)?;
                }
            }

            Dst::Mem(mem) =>
            {
                let width = Width::of(reg.kind).expect("reg has a size");

                match src
                {
                    // Special Case: Src is a register and needs no conversion
                    Src::Reg(src_reg) if kind == reg.kind => self.emit_store(mem, src_reg, width),

                    // Special Case: Src is a immediate value and fits 4 bytes
                    Src::Imm(imm) if kind == reg.kind && Operand::Imm(imm).fits_imm32() =>
                    {
                        self.asm
                            .ins("mov", &[mem.sized(width).into(), Operand::Imm(imm)]);
                    }

                    // Else: load/convert the value into the scratch register
                    // and then load the scratch register into the memory location
                    src =>
                    {
                        let scratch = super::scratch_reg::<A>(reg.kind);

                        if kind == reg.kind
                        {
                            self.emit_load_into(scratch, src, reg.kind)?;
                        }
                        else
                        {
                            self.emit_convert_into(scratch, reg.kind, src, kind)?;
                        }

                        self.emit_store(mem, scratch, width);
                    }
                }
            }
        }

        Ok(())
    }

    pub(super) fn emit_mem_write(
        &self,
        value: &EnvEntry,
        base: IrTypedReg<Kind>,
        offset: &EnvEntry,
    ) -> Result<()>
    {
        todo!()
    }
}
