//! Binary and unary operators on integers and bools
//!
//! x86 instructions have two operands, the IR has three (`R3 = R1 - R2`). So the left operand is
//! loaded into a work register first, which is the destination register whenever possible:
//!
//! ```text
//! R3 = R1 + R2            mov     eax, ecx            work register = destination
//!                         add     eax, edx
//! R3 = R1 - R3            mov     r11d, ecx           the destination is the right operand:
//!                         sub     r11d, eax           work in the scratch register
//!                         mov     eax, r11d
//! G7 = R1 * 5             mov     r11, rcx            a global destination: work in the scratch
//!                         imul    r11, 5              register and store it afterwards
//!                         mov     [rel zkg_7], r11
//! ```
//!
//! Floats are not supported yet.


use super::{Dst, FuncEmitter, Src, scratch_reg};
use crate::{
    annotator::{EnvEntry, Kind},
    backend::nasm::{
        X86Arch,
        operand::{Operand, Reg, Width},
    },
    spill::{arch::target::SysV64Gpr, convention::entry_kind},
};
use anyhow::{Context, Result, bail};
use ir::{IrOp, IrTypedReg};
use std::cmp::Ordering;


impl<'a, A: X86Arch> FuncEmitter<'a, A>
{
    /// Emits asm for `reg = lhs op rhs`
    pub(super) fn emit_bin(
        &mut self,
        op: IrOp,
        lhs: &EnvEntry,
        rhs: &EnvEntry,
        reg: &IrTypedReg<Kind>,
    ) -> Result<()>
    {
        let Some(dst) = self.dst(reg)?
        else
        {
            return Ok(());
        };

        // Comparisons result in a bool, but compare their operands with the kind of the operands
        let kind = match op
        {
            IrOp::Lt | IrOp::Lte | IrOp::Eq | IrOp::Neq | IrOp::Gt | IrOp::Gte =>
            {
                self.operand_kind(lhs, rhs)?
            }
            _ => reg.kind,
        };

        if kind.is_float()
        {
            bail!("float operators are not supported yet ({op:?} on {kind:?})");
        }

        let (lhs, _) = self.src(lhs, kind)?;
        let (rhs, _) = self.src(rhs, kind)?;

        match op
        {
            IrOp::Add | IrOp::Sub | IrOp::Mul | IrOp::And | IrOp::Or =>
            {
                self.emit_arith(op, lhs, rhs, kind, dst)
            }

            IrOp::Div => self.emit_div(lhs, rhs, kind, dst),

            IrOp::Lt | IrOp::Lte | IrOp::Eq | IrOp::Neq | IrOp::Gt | IrOp::Gte =>
            {
                self.emit_compare(op, lhs, rhs, kind, dst)
            }

            IrOp::Not => bail!("`Not` is no binary operator"),
        }
    }

    /// Emits asm for `reg = op arg`: the negation (`Sub`) of an integer or `Not` of a bool
    ///
    /// ```text
    /// R2 = -R1                mov     eax, ecx
    ///                         neg     eax
    /// R2 = !R1                mov     eax, ecx
    ///                         xor     eax, 1
    /// ```
    pub(super) fn emit_una(&mut self, op: IrOp, arg: &EnvEntry, reg: &IrTypedReg<Kind>)
    -> Result<()>
    {
        let Some(dst) = self.dst(reg)?
        else
        {
            return Ok(());
        };

        let kind = reg.kind;

        if kind.is_float()
        {
            bail!("float operators are not supported yet ({op:?} on {kind:?})");
        }

        let width = width_of(kind)?;
        let (arg, _) = self.src(arg, kind)?;
        let work = work_reg::<A>(&dst, None);

        self.emit_load_into(Reg::Gpr(work), arg, kind)?;

        match op
        {
            IrOp::Sub => self.asm.ins("neg", &[Operand::Gpr(work, width)]),
            IrOp::Not => self.asm.ins("xor", &[Operand::Gpr(work, width), Operand::Imm(1)]),
            op => bail!("{op:?} is no unary operator"),
        };

        self.finish(work, dst, kind)
    }

    /// `add`, `sub`, `imul`, `and` and `or`. The lower bits of a product are the same for signed
    /// and unsigned integers, so `imul` works for both.
    fn emit_arith(&mut self, op: IrOp, mut lhs: Src, mut rhs: Src, kind: Kind, dst: Dst)
    -> Result<()>
    {
        let width = width_of(kind)?;
        let scratch = scratch::<A>();

        let (mnemonic, commutative) = match op
        {
            IrOp::Add => ("add", true),
            IrOp::Sub => ("sub", false),
            IrOp::Mul => ("imul", true),
            IrOp::And => ("and", true),
            IrOp::Or => ("or", true),
            op => bail!("{op:?} is no arithmetic operator"),
        };

        if commutative
        {
            let dst_reg = match dst
            {
                Dst::Reg(Reg::Gpr(reg)) => Some(reg),
                _ => None,
            };

            // Loading the left operand into the destination would overwrite the right one, or
            // the right operand is an immediate no instruction takes (64 bit): swap them
            let rhs_is_dst = dst_reg.is_some_and(|reg| is_gpr(&rhs, reg));
            if rhs_is_dst || alu_operand(&rhs, width).is_none()
            {
                std::mem::swap(&mut lhs, &mut rhs);
            }
        }

        let work = work_reg::<A>(&dst, Some((&lhs, &rhs)));

        // Only a 64 bit immediate is no operand, it goes through the scratch register
        let rhs = match alu_operand(&rhs, width)
        {
            Some(rhs) => rhs,
            None if work != scratch =>
            {
                self.emit_load_into(Reg::Gpr(scratch), rhs, kind)?;
                Operand::Gpr(scratch, width)
            }
            None => bail!("{op:?} with the 64 bit immediate {rhs:?} needs a second scratch register"),
        };

        self.emit_load_into(Reg::Gpr(work), lhs, kind)?;
        self.asm.ins(mnemonic, &[Operand::Gpr(work, width), rhs]);

        self.finish(work, dst, kind)
    }

    /// The integer division with `idiv`/`div`: the dividend is in `rdx:rax`, the quotient ends
    /// up in `rax`. The register allocation keeps every value that lives across the division
    /// out of `rax` and `rdx` (`SysV64::clobbers`), so both are free to use.
    ///
    /// ```text
    /// R3: i64 = R1 / R2       mov     rax, rcx
    ///                         cqo                     sign extends rax into rdx
    ///                         idiv    rsi
    ///                         mov     rbx, rax
    /// R3: u32 = R1 / 7        mov     r11d, 7         the divisor can not be an immediate
    ///                         mov     eax, ecx
    ///                         xor     edx, edx        unsigned: the upper half is zero
    ///                         div     r11d
    /// ```
    fn emit_div(&mut self, lhs: Src, rhs: Src, kind: Kind, dst: Dst) -> Result<()>
    {
        let width = width_of(kind)?;
        let (rax, rdx) = (SysV64Gpr::Rax, SysV64Gpr::Rdx);

        // The divisor is moved to the scratch register if it is an immediate or would be
        // overwritten by the dividend. That has to happen before the dividend is loaded
        let divisor = match rhs
        {
            Src::Reg(Reg::Gpr(reg)) if reg != rax && reg != rdx => Operand::Gpr(reg, width),
            Src::Mem(mem) => mem.sized(width).into(),
            rhs =>
            {
                let scratch = scratch::<A>();
                self.emit_load_into(Reg::Gpr(scratch), rhs, kind)?;
                Operand::Gpr(scratch, width)
            }
        };

        self.emit_load_into(Reg::Gpr(rax), lhs, kind)?;

        if kind.is_signed()
        {
            let extend = match width
            {
                Width::B64 => "cqo",
                _ => "cdq",
            };
            self.asm.ins(extend, &[]).ins("idiv", &[divisor]);
        }
        else
        {
            let edx = Operand::Gpr(rdx, Width::B32);
            self.asm
                .ins("xor", &[edx.clone(), edx])
                .ins("div", &[divisor]);
        }

        self.finish(rax, dst, kind)
    }

    /// Comparisons with `cmp` and `setcc`. The result is a bool (0 or 1 in 32 bit):
    ///
    /// ```text
    /// R3 = R1 < R2            cmp     ecx, edx
    ///                         setl    al              signed
    ///                         movzx   eax, al
    /// R3 = 5 < R2 (u32)       cmp     edx, 5          an immediate can only be on the right:
    ///                         seta    al              swapped and mirrored, unsigned
    ///                         movzx   eax, al
    /// ```
    fn emit_compare(&mut self, op: IrOp, mut lhs: Src, mut rhs: Src, kind: Kind, dst: Dst)
    -> Result<()>
    {
        let width = width_of(kind)?;
        let scratch = scratch::<A>();
        let mut op = op;

        // Two literals: the result is known now
        if let (Src::Imm(lhs), Src::Imm(rhs)) = (&lhs, &rhs)
        {
            let result = fold_compare(op, *lhs, *rhs, kind, width)?;
            return self.finish_imm(i64::from(result), dst);
        }

        // `cmp` takes no immediate on the left
        if matches!(lhs, Src::Imm(_))
        {
            std::mem::swap(&mut lhs, &mut rhs);
            op = mirror(op)?;
        }

        // ...and not two memory operands and no 64 bit immediate on the right
        let rhs = match alu_operand(&rhs, width)
        {
            Some(rhs) if !(matches!(lhs, Src::Mem(_)) && matches!(rhs, Operand::Mem(_))) => rhs,
            _ =>
            {
                self.emit_load_into(Reg::Gpr(scratch), rhs, kind)?;
                Operand::Gpr(scratch, width)
            }
        };

        let lhs = match lhs
        {
            Src::Reg(Reg::Gpr(reg)) => Operand::Gpr(reg, width),
            Src::Mem(mem) => mem.sized(width).into(),
            lhs => bail!("{lhs:?} can not be compared"),
        };

        // The scratch register may hold the right operand, but it is only written after the `cmp`
        let out = work_reg::<A>(&dst, None);

        self.asm
            .ins("cmp", &[lhs, rhs])
            .ins(set_mnemonic(op, kind)?, &[Operand::Gpr(out, Width::B8)])
            .ins("movzx", &[Operand::Gpr(out, Width::B32), Operand::Gpr(out, Width::B8)]);

        self.finish(out, dst, Kind::Bool)
    }

    /// Moves the result from the work register `work` into its destination
    fn finish(&mut self, work: SysV64Gpr, dst: Dst, kind: Kind) -> Result<()>
    {
        match dst
        {
            Dst::Reg(dst) => self.emit_load_into(dst, Src::Reg(Reg::Gpr(work)), kind),
            Dst::Mem(mem) =>
            {
                self.emit_store(mem, Reg::Gpr(work), width_of(kind)?);
                Ok(())
            }
        }
    }

    /// Writes the bool `value` into its destination
    fn finish_imm(&mut self, value: i64, dst: Dst) -> Result<()>
    {
        match dst
        {
            Dst::Reg(dst) => self.emit_load_into(dst, Src::Imm(value), Kind::Bool),
            Dst::Mem(mem) => self.emit_store_value(mem, Src::Imm(value), Kind::Bool, Kind::Bool),
        }
    }

    /// The kind both operands of a comparison have (the annotator checks that they agree).
    /// A register knows its kind, a literal alone does not
    fn operand_kind(&self, lhs: &EnvEntry, rhs: &EnvEntry) -> Result<Kind>
    {
        [lhs, rhs]
            .into_iter()
            .find(|entry| matches!(entry, EnvEntry::Register(_)))
            .or(Some(lhs))
            .and_then(|entry| entry_kind(entry, &self.kinds))
            .with_context(|| format!("the kind of the operands {lhs:?} and {rhs:?} is unknown"))
    }
}


/// The general purpose scratch register
fn scratch<A: X86Arch>() -> SysV64Gpr
{
    match scratch_reg::<A>(Kind::I64)
    {
        Reg::Gpr(reg) => reg,
        Reg::Xmm(_) => unreachable!("the scratch register of integers is a gpr"),
    }
}


/// The register to compute a result in: the destination if it is a register, that is not the
/// right operand `rhs` (unless the left one is the same register: `x - x`). The scratch
/// register otherwise.
fn work_reg<A: X86Arch>(dst: &Dst, operands: Option<(&Src, &Src)>) -> SysV64Gpr
{
    match (dst, operands)
    {
        (Dst::Reg(Reg::Gpr(reg)), None) => *reg,
        (Dst::Reg(Reg::Gpr(reg)), Some((lhs, rhs))) if !is_gpr(rhs, *reg) || is_gpr(lhs, *reg) =>
        {
            *reg
        }
        _ => scratch::<A>(),
    }
}


/// Whether `src` is the general purpose register `reg`
fn is_gpr(src: &Src, reg: SysV64Gpr) -> bool
{
    matches!(src, Src::Reg(Reg::Gpr(src)) if *src == reg)
}


/// `src` as the second operand of an ALU instruction (`add`, `cmp`, ...): a register, memory or a
/// 32 bit immediate. `None` for a 64 bit immediate and everything else.
///
/// Literals are stored as their bits, so at 32 bit they are reinterpreted as `i32`: the
/// instruction only looks at the lower half anyway (`add eax, -1` instead of `add eax, 4294967295`)
fn alu_operand(src: &Src, width: Width) -> Option<Operand>
{
    match src
    {
        Src::Reg(Reg::Gpr(reg)) => Some(Operand::Gpr(*reg, width)),
        Src::Mem(mem) => Some(mem.clone().sized(width).into()),
        Src::Imm(imm) if width == Width::B32 => Some(Operand::Imm(i64::from(*imm as u32 as i32))),
        Src::Imm(imm) => Some(Operand::Imm(*imm)).filter(Operand::fits_imm32),
        Src::Reg(Reg::Xmm(_)) | Src::Addr(_) => None,
    }
}


/// `setcc` for a comparison of values of `kind`. Bools and chars are compared unsigned
fn set_mnemonic(op: IrOp, kind: Kind) -> Result<&'static str>
{
    let signed = kind.is_signed();

    Ok(match op
    {
        IrOp::Eq => "sete",
        IrOp::Neq => "setne",
        IrOp::Lt if signed => "setl",
        IrOp::Lte if signed => "setle",
        IrOp::Gt if signed => "setg",
        IrOp::Gte if signed => "setge",
        IrOp::Lt => "setb",
        IrOp::Lte => "setbe",
        IrOp::Gt => "seta",
        IrOp::Gte => "setae",
        op => bail!("{op:?} is no comparison"),
    })
}


/// The comparison with swapped operands: `a < b` is `b > a`
fn mirror(op: IrOp) -> Result<IrOp>
{
    Ok(match op
    {
        IrOp::Lt => IrOp::Gt,
        IrOp::Lte => IrOp::Gte,
        IrOp::Gt => IrOp::Lt,
        IrOp::Gte => IrOp::Lte,
        IrOp::Eq | IrOp::Neq => op,
        op => bail!("{op:?} is no comparison"),
    })
}


/// Compares two literals of `kind` like the machine would
fn fold_compare(op: IrOp, lhs: i64, rhs: i64, kind: Kind, width: Width) -> Result<bool>
{
    let value = |imm: i64| -> i128 {
        match (width, kind.is_signed())
        {
            (Width::B64, true) => i128::from(imm),
            (Width::B64, false) => i128::from(imm as u64),
            (_, true) => i128::from(imm as i32),
            (_, false) => i128::from(imm as u32),
        }
    };

    let ord = value(lhs).cmp(&value(rhs));

    Ok(match op
    {
        IrOp::Eq => ord == Ordering::Equal,
        IrOp::Neq => ord != Ordering::Equal,
        IrOp::Lt => ord == Ordering::Less,
        IrOp::Lte => ord != Ordering::Greater,
        IrOp::Gt => ord == Ordering::Greater,
        IrOp::Gte => ord != Ordering::Less,
        op => bail!("{op:?} is no comparison"),
    })
}


fn width_of(kind: Kind) -> Result<Width>
{
    Width::of(kind).with_context(|| format!("a value of kind {kind:?} has no width"))
}
