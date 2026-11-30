use crate::{
    annotator::{EnvEntry, Kind},
    backend::nasm::{
        X86Arch,
        func::{Dst, FuncEmitter},
        operand::Width,
    },
};
use anyhow::{Result, bail};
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

            Dst::Mem(mem) => self.emit_store_value(mem, src, kind, reg.kind)?,
        }

        Ok(())
    }

    /// Emits asm for `base[offset] = value`. Every element is 8 byte wide, the base points to
    /// element 0 (see `docs/runtime.md`):
    ///
    /// ```text
    /// R1: &i64[2] = R3        mov     [rbx + 16], rax
    /// R1: &i32[R2] = 7        mov     dword [rbx + rcx*8], 7
    /// R1: &intern[0] = zk_f   lea     r11, [rel zk_f]
    ///                         mov     [rbx], r11
    /// ```
    ///
    /// After `lower_global_memory` the base is a `R` register and the offset an immediate or a
    /// `R` register, so only the value may need the scratch register.
    pub(super) fn emit_mem_write(
        &mut self,
        value: &EnvEntry,
        base: IrTypedReg<Kind>,
        offset: &EnvEntry,
    ) -> Result<()>
    {
        let elem = match base.kind
        {
            Kind::Ref(elem) => *elem,
            kind => bail!("the base of a memory write has to be a reference, not {kind:?}"),
        };

        // Nothing is stored for values without a width (none)
        if Width::of(elem).is_none()
        {
            return Ok(());
        }

        let mem = self.element(base, offset)?;
        let (src, kind) = self.src(value, elem)?;

        self.emit_store_value(mem, src, kind, elem)
    }
}
