//! The NASM code of a single function.
//!
//! ```text
//! zk_f:                                   Func
//!     push    rbp                         Frame: the prologue
//!     mov     rbp, rsp
//!     sub     rsp, 32                     header, slots, saved registers (aligned to 16)
//!     mov     qword [rbp - 8], 1          header: number of pointer slots (read by the gc)
//!     mov     qword [rbp - 16], 0         pointer slots are zeroed
//!     mov     qword [rbp - 24], rbx       callee saved registers the function uses
//!     mov     r12, qword [rbp + 16]       parameters passed on the stack
//!     ...
//!     mov     rbx, qword [rbp - 24]       Ret: the epilogue
//!     leave
//!     ret
//! ```
//!
//! Every instruction is preceded by its IIC as a comment.


mod gen_fn;
mod gen_ops;


use super::{
    X86Arch,
    operand::{Mem, Operand, Reg, Width},
    symbols::Symbols,
    writer::Asm,
};
use crate::{
    annotator::{EnvEntry, Kind},
    backend::RegAllocations,
    gen_ir::FuncIr,
    spill::{
        RegNum,
        arch::{ParamLoc, RegFile, target::SysV64Gpr},
        cfg::CfgRegs,
        reg_helper::GetRegR,
    },
};
use anyhow::{Context, Result, anyhow, bail};
use ir::{IrChunk, IrTypedReg, Slot, ToIIC};
use std::{collections::HashMap, marker::PhantomData};


/// Offset of the first parameter passed on the stack relative to `rbp`:
/// above the saved `rbp` and the return address (SysV64).
const STACK_PARAMS_OFFSET: i64 = 16;


/// Destination location of a value
#[derive(Debug, Clone)]
pub enum Dst
{
    Reg(Reg),
    Mem(Mem),
}


/// Source location of a value
#[derive(Debug, Clone)]
pub enum Src
{
    Reg(Reg),
    Imm(i64),
    Mem(Mem),
    Addr(String),
}


/// Writes the code of one function into an [`Asm`].
pub struct FuncEmitter<'a, A>
{
    func: &'a FuncIr,
    allocs: &'a RegAllocations,
    symbols: &'a Symbols,
    asm: &'a mut Asm,

    /// The kind of every register written in the function.
    kinds: HashMap<RegNum, Kind>,

    _arch: PhantomData<A>,
}


impl<'a, A: X86Arch> FuncEmitter<'a, A>
{
    /// Creates an emitter that writes the code of `func` into `asm`.
    pub fn new(
        func: &'a FuncIr,
        allocs: &'a RegAllocations,
        symbols: &'a Symbols,
        asm: &'a mut Asm,
    ) -> Self
    {
        let mut kinds = HashMap::new();
        for chunk in &func.chunks
        {
            kinds.extend(chunk.cfg_def_kinds());
        }

        Self {
            func,
            allocs,
            symbols,
            asm,
            kinds,
            _arch: PhantomData,
        }
    }

    /// Writes the function.
    pub fn emit(mut self) -> anyhow::Result<()>
    {
        let Some(IrChunk::Func { name, args }) = self.func.chunks.first()
        else
        {
            bail!("The ir of a function has to start with its `Func`");
        };

        for chunk in &self.func.chunks
        {
            let iic = chunk.to_iic();
            let iic = iic.trim();

            // `Func` needs no IIC comment next to its label, the IIC of `Frame` are the spill
            // arrays of the ice machine
            if !matches!(chunk, IrChunk::Func { .. } | IrChunk::Frame { .. })
            {
                for line in iic.lines()
                {
                    let line = line.trim();
                    if !line.is_empty()
                    {
                        self.asm.comment(line);
                    }
                }
            }

            match chunk
            {
                IrChunk::Func { name, .. } =>
                {
                    self.asm.blank().label(name);
                }

                IrChunk::Frame {
                    ptr_slots,
                    val_slots,
                } =>
                {
                    debug_assert_eq!(
                        (*ptr_slots, *val_slots),
                        (self.allocs.layout.ptr_slots, self.allocs.layout.val_slots),
                        "the frame of {name} differs from its register allocation"
                    );
                    self.prologue(args)
                        .with_context(|| format!("prologue of {name}"))?;
                }

                IrChunk::Bind { val, reg } => self.emit_bind(val, reg)?,
                IrChunk::MemWrite {
                    value,
                    base,
                    offset,
                } => self.emit_mem_write(value, *base, offset)?,
                IrChunk::MemRead { reg, base, offset } => self.emit_mem_read(reg, base, offset)?,
                IrChunk::Call { target, args, reg } => self.emit_call(target, args, reg)?,

                IrChunk::Label { name } =>
                {
                    self.asm.label(name);
                }

                IrChunk::Ret { .. } => self.epilogue(),

                IrChunk::Bin { op, lhs, rhs, reg } =>
                {
                    self.emit_bin(*op, lhs, rhs, reg)
                        .map_err(|err| anyhow!("{name}: `{iic}`: {err:#}"))?;
                }
                IrChunk::Una { op, arg, reg } =>
                {
                    self.emit_una(*op, arg, reg)
                        .map_err(|err| anyhow!("{name}: `{iic}`: {err:#}"))?;
                }

                IrChunk::Jump { name } =>
                {
                    self.asm.ins("jmp", &[Operand::Label(name.into())]);
                }

                IrChunk::CondJump { val, name } => self.emit_cond_jump(val, name)?,
                IrChunk::SpillStore { value, slot } => self.emit_spill_store(value, *slot)?,
                IrChunk::SpillLoad { reg, slot } => self.emit_spill_load(*reg, *slot)?,

                IrChunk::MemAlloc { .. } =>
                {
                    bail!(
                        "{name}: `{iic}` must be replaced by `lower_runtime_calls` before emitting"
                    )
                }
            }
        }

        Ok(())
    }

    /// Emits asm to load `src` into `dst`, both are of type `kind` (no conversion).
    ///
    /// ```text
    /// Gpr <- Gpr      mov     eax, edi            nothing if both are the same register
    /// Xmm <- Xmm      movaps  xmm0, xmm1          the whole register, no dependency on xmm0
    /// Gpr <- Imm      mov     eax, 42             NASM picks the encoding (movabs for large ones)
    /// Gpr <- Mem      mov     eax, [rel zkg_256]  the register gives the size
    /// Xmm <- Mem      movsd   xmm0, [rel zkg_256]
    /// Gpr <- Addr     lea     rax, [rel zk_g]                 label within this program
    ///                 mov     rax, [rel ice_print wrt ..got]  extern symbol
    /// ```
    fn emit_load_into(&mut self, dst: Reg, src: Src, kind: Kind) -> Result<()>
    {
        let width =
            Width::of(kind).with_context(|| format!("a value of kind {kind:?} has no width"))?;

        match (dst, src)
        {
            (Reg::Gpr(d), Src::Reg(Reg::Gpr(s))) =>
            {
                if d != s
                {
                    self.asm
                        .ins("mov", &[dst.sized(width), Operand::Gpr(s, width)]);
                }
            }

            (Reg::Xmm(d), Src::Reg(Reg::Xmm(s))) =>
            {
                if d != s
                {
                    self.asm.ins("movaps", &[Operand::Xmm(d), Operand::Xmm(s)]);
                }
            }

            (Reg::Gpr(_), Src::Imm(imm)) =>
            {
                // Literals are stored as their bits (u64): a 32 bit destination only takes the
                // lower half, otherwise NASM warns and truncates itself
                let imm = match width
                {
                    Width::B64 => imm,
                    _ => i64::from(imm as u32),
                };

                self.asm.ins("mov", &[dst.sized(width), Operand::Imm(imm)]);
            }

            (dst, Src::Mem(mem)) =>
            {
                self.asm
                    .ins(load_mnemonic(dst, width), &[dst.sized(width), mem.into()]);
            }

            // Addresses are 64 bit and must be position independent, never `mov rax, label`
            (Reg::Gpr(_), Src::Addr(label)) =>
            {
                let dst = dst.sized(Width::B64);

                if self.symbols.is_extern(&label)
                {
                    self.asm.ins("mov", &[dst, Mem::got(label).into()]);
                }
                else
                {
                    self.asm.ins("lea", &[dst, Mem::rel(label).into()]);
                }
            }

            (Reg::Xmm(_), Src::Imm(_)) => bail!("float literals are not supported yet"),
            (Reg::Xmm(_), Src::Addr(label)) =>
            {
                bail!("the address {label} can not live in a float register")
            }

            // Without a conversion class and kind of both sides agree, so this is a bug in the allocation
            (dst, Src::Reg(src)) =>
            {
                bail!("can not copy {src:?} into {dst:?} without a conversion ({kind:?})")
            }
        }

        Ok(())
    }

    /// Emits asm to store the value of `src` at `mem`. `width` should be the width of `src`
    fn emit_store(&mut self, mem: Mem, src: Reg, width: Width)
    {
        self.asm
            .ins(load_mnemonic(src, width), &[mem.into(), src.sized(width)]);
    }

    /// Emits asm to convert `src` of type `src_kind` into `dst` of type `dst_kind`.
    ///
    /// Keeps the invariant, that a value of 32 bit has the upper half of its register zeroed:
    ///
    /// ```text
    /// i32 -> i64/u64              movsxd  rax, eax        also in the same register
    /// u32/char/bool -> i64/u64    mov     eax, ecx        nothing in the same register
    /// 64 bit -> 32 bit            mov     eax, eax        also in the same register (truncates)
    /// same width                  mov     rax, rcx        nothing in the same register
    /// f32 <-> f64                 cvtss2sd / cvtsd2ss
    /// i32/i64 -> float            cvtsi2ss / cvtsi2sd xmm0, eax/rax
    /// u32 -> float                cvtsi2sd xmm0, rax      the upper half is zero, so it is exact
    /// float -> i32/i64            cvttsd2si eax/rax, xmm0
    /// float -> u32                cvttsd2si rax, xmm0 + mov eax, eax
    /// u64 <-> float               not supported yet
    /// ```
    fn emit_convert_into(
        &mut self,
        dst: Reg,
        dst_kind: Kind,
        src: Src,
        src_kind: Kind,
    ) -> Result<()>
    {
        let unsupported = || format!("conversion from {src_kind:?} to {dst_kind:?}");
        let dst_width = Width::of(dst_kind).with_context(unsupported)?;
        let src_width = Width::of(src_kind).with_context(unsupported)?;

        // Only convert between registers: everything else is loaded into the scratch register
        // of its class first (never allocated, free within a single instruction)
        let src = match src
        {
            Src::Reg(reg) => reg,
            src =>
            {
                let scratch = scratch_reg::<A>(src_kind);
                self.emit_load_into(scratch, src, src_kind)?;
                scratch
            }
        };

        match (dst, src)
        {
            // Integers, chars, bools and addresses
            (Reg::Gpr(d), Reg::Gpr(s)) =>
            {
                let same = d == s;

                match (src_width, dst_width)
                {
                    // The upper half has to be filled with the sign
                    (Width::B32, Width::B64) if src_kind.is_signed() =>
                    {
                        self.asm
                            .ins("movsxd", &[dst.sized(Width::B64), src.sized(Width::B32)]);
                    }

                    // The upper half already is zero
                    (Width::B32, Width::B64) if !same =>
                    {
                        self.asm
                            .ins("mov", &[dst.sized(Width::B32), src.sized(Width::B32)]);
                    }

                    // Truncation: writing the 32 bit register zeroes the upper half
                    (Width::B64, Width::B32) =>
                    {
                        self.asm
                            .ins("mov", &[dst.sized(Width::B32), src.sized(Width::B32)]);
                    }

                    // Same width, only the interpretation changes (i32 <-> u32, char <-> u32, ...)
                    (w, _) if !same && src_width == dst_width =>
                    {
                        self.asm.ins("mov", &[dst.sized(w), src.sized(w)]);
                    }

                    (Width::B32, Width::B64)
                    | (Width::B32, Width::B32)
                    | (Width::B64, Width::B64) =>
                    {
                        // Same register, nothing to do
                    }

                    _ =>
                    {
                        bail!(
                            "{} with {src_width:?} and {dst_width:?} bits",
                            unsupported()
                        )
                    }
                }
            }

            (Reg::Xmm(d), Reg::Xmm(s)) =>
            {
                match (src_kind, dst_kind)
                {
                    (Kind::F32, Kind::F64) =>
                    {
                        _ = self
                            .asm
                            .ins("cvtss2sd", &[dst.sized(Width::B64), src.sized(Width::B64)])
                    }
                    (Kind::F64, Kind::F32) =>
                    {
                        _ = self
                            .asm
                            .ins("cvtsd2ss", &[dst.sized(Width::B64), src.sized(Width::B64)])
                    }
                    (from, to) if from == to && d != s =>
                    {
                        _ = self.asm.ins("movaps", &[Operand::Xmm(d), Operand::Xmm(s)])
                    }
                    (from, to) if from == to => (),
                    _ => bail!(unsupported()),
                }
            }

            (Reg::Xmm(_), Reg::Gpr(_)) =>
            {
                let mnemonic = match dst_kind
                {
                    Kind::F32 => "cvtsi2ss",
                    Kind::F64 => "cvtsi2sd",
                    _ => bail!(unsupported()),
                };

                // cvtsi2s* converts a signed integer: an u32 is converted as the i64 it is in its
                // 64 bit register (zero extended)
                let width = match src_kind
                {
                    Kind::I32 => Width::B32,
                    Kind::I64 | Kind::U32 => Width::B64,
                    _ => bail!(unsupported()),
                };

                self.asm
                    .ins(mnemonic, &[dst.sized(Width::B64), src.sized(width)]);
            }

            (Reg::Gpr(_), Reg::Xmm(_)) =>
            {
                let mnemonic = match src_kind
                {
                    Kind::F32 => "cvttss2si",
                    Kind::F64 => "cvttsd2si",
                    _ => bail!(unsupported()),
                };

                match dst_kind
                {
                    Kind::I32 =>
                    {
                        _ = self
                            .asm
                            .ins(mnemonic, &[dst.sized(Width::B32), src.sized(Width::B64)])
                    }
                    Kind::I64 =>
                    {
                        _ = self
                            .asm
                            .ins(mnemonic, &[dst.sized(Width::B64), src.sized(Width::B64)])
                    }

                    // Through 64 bit, so values above i32::MAX are not lost.
                    // Then zero the upper half again (only out of range values set it)
                    Kind::U32 =>
                    {
                        self.asm
                            .ins(mnemonic, &[dst.sized(Width::B64), src.sized(Width::B64)])
                            .ins("mov", &[dst.sized(Width::B32), dst.sized(Width::B32)]);
                    }

                    _ => bail!(unsupported()),
                }
            }
        }

        Ok(())
    }

    /// Returns the physical destination of `reg` as `Some(Dst)`. Returns `None`
    /// if the virtual register `reg` does not need a physical destination
    fn dst(&self, reg: &IrTypedReg<Kind>) -> Result<Option<Dst>>
    {
        if Width::of(reg.kind).is_none()
        {
            return Ok(None);
        }

        let dst = match reg.reg
        {
            ir::IrReg::R(idx) => Dst::Reg(self.reg(RegNum(idx))?),
            ir::IrReg::G(idx) => Dst::Mem(Mem::global(idx)),
        };

        Ok(Some(dst))
    }

    /// returns physical location and Kind of an operand `entry`
    fn src(&self, entry: &EnvEntry, expected: Kind) -> Result<(Src, Kind)>
    {
        match entry
        {
            EnvEntry::Atom(atom) =>
            {
                match Operand::imm_of(atom)
                {
                    Some(Operand::Imm(i)) => Ok((Src::Imm(i), expected)),
                    _ => bail!("Not supported yet"),
                }
            }
            EnvEntry::Register(r) =>
            {
                Ok((
                    Src::Reg(self.reg(RegNum(*r))?),
                    *self
                        .kinds
                        .get(&RegNum(*r))
                        .context(format!("{r} is read but never written"))?,
                ))
            }
            EnvEntry::Global(g) => Ok((Src::Mem(Mem::global(*g)), expected)),
            EnvEntry::Label(l) => Ok((Src::Addr(l.to_string()), Kind::Intern)),
        }
    }

    /// The memory operand of the element `base[offset]` of kind `elem`: `[base + size*offset]`,
    /// where `size` is the width of `elem` in bytes.
    ///
    /// `base` is the `R` register holding the address (after `lower_global_memory`)
    fn element(&self, base: RegNum, offset: &EnvEntry, elem: Kind) -> Result<Mem>
    {
        let size = Width::of(elem)
            .with_context(|| format!("elements of {elem:?} have no size"))?
            .bytes();

        let base = match self.reg(base)?
        {
            Reg::Gpr(base) => base,
            Reg::Xmm(base) => bail!("the base address is in the float register {base:?}"),
        };

        let mem = match self.src(offset, Kind::I64)?
        {
            (Src::Imm(index), _) =>
            {
                let disp = index
                    .checked_mul(size.into())
                    .filter(|disp| i32::try_from(*disp).is_ok())
                    .with_context(|| format!("the offset {index} is too large"))?;

                Mem::base(base, disp)
            }

            (Src::Reg(Reg::Gpr(index)), _) => Mem::indexed(base, index, size, 0),

            (Src::Reg(Reg::Xmm(index)), kind) =>
            {
                bail!("the offset is in the float register {index:?} ({kind:?})")
            }

            (Src::Mem(_), _) =>
            {
                bail!("the offset of a memory access can not be a global (lower_global_memory)")
            }

            (Src::Addr(label), _) => bail!("the address {label} can not be an offset"),
        };

        Ok(mem)
    }

    /// Emits asm to store `src` of type `src_kind` at `mem`, which has type `dst_kind`.
    ///
    /// ```text
    /// Reg, same kind          mov     [mem], rax
    /// Imm, fits 32 bit        mov     qword [mem], 42
    /// everything else         through the scratch register of `dst_kind`
    /// ```
    pub(super) fn emit_store_value(
        &mut self,
        mem: Mem,
        src: Src,
        src_kind: Kind,
        dst_kind: Kind,
    ) -> Result<()>
    {
        let width = Width::of(dst_kind)
            .with_context(|| format!("a value of kind {dst_kind:?} has no width"))?;

        match src
        {
            // Src is a register and needs no conversion
            Src::Reg(src_reg) if src_kind == dst_kind => self.emit_store(mem, src_reg, width),

            // Src is an immediate value and fits 4 bytes
            Src::Imm(imm) if src_kind == dst_kind && Operand::Imm(imm).fits_imm32() =>
            {
                self.asm
                    .ins("mov", &[mem.sized(width).into(), Operand::Imm(imm)]);
            }

            // Else: load/convert the value into the scratch register
            // and then store the scratch register at the memory location
            src =>
            {
                let scratch = scratch_reg::<A>(dst_kind);

                if src_kind == dst_kind
                {
                    self.emit_load_into(scratch, src, dst_kind)?;
                }
                else
                {
                    self.emit_convert_into(scratch, dst_kind, src, src_kind)?;
                }

                self.emit_store(mem, scratch, width);
            }
        }

        Ok(())
    }

    /// Emits the prologue at the `Frame` of the function (right after its `Func`).
    ///
    /// It only uses immediates, `rbp` and `rsp`: the parameters still are in their registers.
    fn prologue(&mut self, params: &[IrTypedReg<Kind>]) -> anyhow::Result<()>
    {
        let layout = self.allocs.layout;
        let saved = &self.allocs.callee_saved;
        let rbp = Operand::Gpr(SysV64Gpr::FRAME_POINTER, Width::B64);
        let rsp = Operand::Gpr(SysV64Gpr::STACK_POINTER, Width::B64);

        self.asm
            .ins("push", std::slice::from_ref(&rbp))
            .ins("mov", &[rbp, rsp.clone()])
            .ins(
                "sub",
                &[rsp, Operand::Imm(layout.frame_size(saved.len()) as i64)],
            );

        // The gc reads the number of pointer slots from the header of every frame
        let header = Mem::base(SysV64Gpr::FRAME_POINTER, -8).sized(Width::B64);
        self.asm.ins(
            "mov",
            &[header.into(), Operand::Imm(layout.ptr_slots as i64)],
        );

        // A precise gc must never read garbage from a pointer slot that was never written
        for i in 0..layout.ptr_slots
        {
            let slot = Mem::slot(&layout, Slot::Ptr(i)).sized(Width::B64);
            self.asm.ins("mov", &[slot.into(), Operand::Imm(0)]);
        }

        for (i, &(class, color)) in saved.iter().enumerate()
        {
            let slot = Mem::base(SysV64Gpr::FRAME_POINTER, layout.saved_offset(i));
            let reg = Reg::of::<A>(class, color);
            self.asm.ins(
                load_mnemonic(reg, Width::B64),
                &[slot.into(), reg.sized(Width::B64)],
            );
        }

        self.load_stack_params(params)
    }

    /// Loads the parameters the caller passed on the stack into their registers.
    ///
    /// This is safe right after the prologue: all parameters are written by the `Func` at the
    /// same time, so they interfere with each other and none of them is colored in the register
    /// of another one.
    fn load_stack_params(&mut self, params: &[IrTypedReg<Kind>]) -> anyhow::Result<()>
    {
        // The positions count only the parameters with a register class, like the copies of the
        // calling convention do (see `spill::convention`)
        let mut with_class = Vec::new();
        let mut classes = Vec::new();
        for param in params
        {
            let Some(class) = A::class_of(param.kind)
            else
            {
                continue;
            };
            with_class.push(param);
            classes.push(class);
        }

        for (param, loc) in with_class.into_iter().zip(A::param_loc(&classes))
        {
            let ParamLoc::Stack(i) = loc
            else
            {
                continue;
            };

            let reg = param
                .get_r_reg_of()
                .context("parameters are always R registers")?;
            let width = Width::of(param.kind).context("parameters with a class have a width")?;
            let src = Mem::base(SysV64Gpr::FRAME_POINTER, STACK_PARAMS_OFFSET + 8 * i as i64)
                .sized(width);

            let dst = self.reg(reg)?;
            self.asm
                .ins(load_mnemonic(dst, width), &[dst.sized(width), src.into()]);
        }

        Ok(())
    }

    /// Emits the epilogue at a `Ret`.
    ///
    /// The return value already is in its register (calling convention).
    fn epilogue(&mut self)
    {
        let layout = self.allocs.layout;

        for (i, &(class, color)) in self.allocs.callee_saved.iter().enumerate().rev()
        {
            let slot = Mem::base(SysV64Gpr::FRAME_POINTER, layout.saved_offset(i));
            let reg = Reg::of::<A>(class, color);
            self.asm.ins(
                load_mnemonic(reg, Width::B64),
                &[reg.sized(Width::B64), slot.into()],
            );
        }

        self.asm.ins("leave", &[]).ins("ret", &[]);
    }

    /// Returns the machine register of the virtual register `reg`.
    fn reg(&self, reg: RegNum) -> anyhow::Result<Reg>
    {
        let &(class, color) = self
            .allocs
            .colors
            .get(&reg)
            .with_context(|| format!("{reg} has no machine register"))?;

        Ok(Reg::of::<A>(class, color))
    }
}


/// Gets the scratch register from the architecture
fn scratch_reg<A: X86Arch>(src_kind: Kind) -> Reg
{
    match src_kind.is_float()
    {
        true => Reg::Xmm(A::Float::SCRATCH),
        false => Reg::Gpr(A::Gpr::SCRATCH),
    }
}


/// Returns the move between `reg` and memory for a value of `width` bits.
fn load_mnemonic(reg: Reg, width: Width) -> &'static str
{
    match reg
    {
        Reg::Gpr(_) => "mov",
        Reg::Xmm(_) =>
        {
            match width
            {
                Width::B32 => "movss",
                Width::B8 | Width::B16 | Width::B64 => "movsd",
            }
        }
    }
}


#[cfg(test)]
mod tests
{
    use super::*;
    use crate::parser::atom::Atom;
    use crate::{
        annotator::EnvEntry,
        reg_util::RegCounter,
        spill::{
            Color,
            FrameLayout,
            RegClass,
            arch::{
                RegFile,
                target::{SysV64, SysV64Xmm},
            },
        },
    };
    use ir::{IrOp, IrReg};

    fn tr(reg: usize) -> IrTypedReg<Kind>
    {
        IrTypedReg {
            reg: IrReg::R(reg),
            kind: Kind::I64,
        }
    }

    fn gpr(reg: SysV64Gpr) -> (RegClass, Color)
    {
        (RegClass::Gpr, SysV64Gpr::color_of(reg).unwrap())
    }

    /// f(R256..R263): 8 gpr parameter, die letzten beiden kommen über den stack.
    /// Ein pointer slot, ein wert slot und rbx wird benutzt
    #[test]
    fn prologue_and_epilogue()
    {
        let func = FuncIr {
            chunks: vec![
                IrChunk::Func {
                    name: "zk_f".into(),
                    args: (256..264).map(tr).collect(),
                },
                IrChunk::Frame {
                    ptr_slots: 1,
                    val_slots: 1,
                },
                IrChunk::Ret {
                    val: EnvEntry::Register(0),
                },
            ],
            regs: RegCounter::default(),
        };

        let params = [
            SysV64Gpr::Rdi,
            SysV64Gpr::Rsi,
            SysV64Gpr::Rdx,
            SysV64Gpr::Rcx,
            SysV64Gpr::R8,
            SysV64Gpr::R9,
            SysV64Gpr::R12,
            SysV64Gpr::Rbx,
        ];
        let allocs = RegAllocations {
            colors: (256..264)
                .zip(params)
                .map(|(reg, phys)| (RegNum(reg), gpr(phys)))
                .collect(),
            layout: FrameLayout {
                ptr_slots: 1,
                val_slots: 1,
            },
            callee_saved: vec![gpr(SysV64Gpr::Rbx), gpr(SysV64Gpr::R12)],
        };

        let mut asm = Asm::default();
        FuncEmitter::<SysV64>::new(&func, &allocs, &Symbols::default(), &mut asm)
            .emit()
            .unwrap();
        let code = asm.finish();

        let lines: Vec<&str> = code
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with(';'))
            .collect();

        assert_eq!(
            lines,
            [
                "zk_f:",
                // header + 2 slots + 2 gesicherte register = 40, auf 48 gerundet
                "push    rbp",
                "mov     rbp, rsp",
                "sub     rsp, 48",
                "mov     qword [rbp - 8], 1",
                "mov     qword [rbp - 16], 0",
                "mov     [rbp - 32], rbx",
                "mov     [rbp - 40], r12",
                "mov     r12, qword [rbp + 16]",
                "mov     rbx, qword [rbp + 24]",
                "mov     r12, [rbp - 40]",
                "mov     rbx, [rbp - 32]",
                "leave",
                "ret",
            ]
        );
    }

    /// Emits `zk_f(R1: &T, R2: i64, R3: i64, R4: f64)` followed by `chunks` and returns the
    /// lines without the label and comments.
    /// R1 -> rbx, R2 -> rcx, R3 -> rax, R4 -> xmm0
    /// Emits `zk_f(params)` followed by `chunks` and returns the lines without the label and
    /// comments. `params` and `others` are the colors of the registers
    fn emit_with(
        params: &[(usize, Kind, (RegClass, Color))],
        others: &[(usize, (RegClass, Color))],
        chunks: Vec<IrChunk<EnvEntry, Kind>>,
    ) -> Result<Vec<String>>
    {
        let mut all = vec![IrChunk::Func {
            name: "zk_f".into(),
            args: params
                .iter()
                .map(|&(reg, kind, _)| {
                    IrTypedReg {
                        reg: IrReg::R(reg),
                        kind,
                    }
                })
                .collect(),
        }];
        all.extend(chunks);

        let func = FuncIr {
            chunks: all,
            regs: RegCounter::default(),
        };

        let allocs = RegAllocations {
            colors: params
                .iter()
                .map(|&(reg, _, color)| (reg, color))
                .chain(others.iter().copied())
                .map(|(reg, color)| (RegNum(reg), color))
                .collect(),
            layout: FrameLayout::default(),
            callee_saved: vec![],
        };

        let symbols = Symbols::collect([&func]);
        let mut asm = Asm::default();
        FuncEmitter::<SysV64>::new(&func, &allocs, &symbols, &mut asm).emit()?;

        Ok(asm
            .finish()
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with(';') && *line != "zk_f:")
            .map(String::from)
            .collect())
    }

    fn xmm(reg: SysV64Xmm) -> (RegClass, Color)
    {
        (RegClass::Float, SysV64Xmm::color_of(reg).unwrap())
    }

    /// Emits `zk_f(R1: &T, R2: i64, R3: i64, R4: f64)` followed by `chunks`.
    /// R1 -> rbx, R2 -> rcx, R3 -> rax, R4 -> xmm0
    fn emit_body(base_kind: Kind, chunks: Vec<IrChunk<EnvEntry, Kind>>) -> Vec<String>
    {
        emit_with(
            &[
                (1, base_kind, gpr(SysV64Gpr::Rbx)),
                (2, Kind::I64, gpr(SysV64Gpr::Rcx)),
                (3, Kind::I64, gpr(SysV64Gpr::Rax)),
                (4, Kind::F64, xmm(SysV64Xmm::Xmm0)),
            ],
            &[],
            chunks,
        )
        .unwrap()
    }

    fn write(kind: Kind, value: EnvEntry, offset: EnvEntry) -> IrChunk<EnvEntry, Kind>
    {
        IrChunk::MemWrite {
            value,
            base: IrTypedReg {
                reg: IrReg::R(1),
                kind,
            },
            offset,
        }
    }

    #[test]
    fn mem_write_register_at_immediate_offset()
    {
        let vec_i64 = Kind::I64.referenced();
        let lines = emit_body(
            vec_i64,
            vec![write(
                vec_i64,
                EnvEntry::Register(3),
                EnvEntry::Atom(Atom::Int(2)),
            )],
        );
        assert_eq!(lines, ["mov     [rbx + 16], rax"]);
    }

    #[test]
    fn mem_write_immediate_at_register_offset()
    {
        let vec_i32 = Kind::I32.referenced();
        let lines = emit_body(
            vec_i32,
            vec![write(
                vec_i32,
                EnvEntry::Atom(Atom::Int(7)),
                EnvEntry::Register(2),
            )],
        );
        assert_eq!(lines, ["mov     dword [rbx + rcx*4], 7"]);
    }

    #[test]
    fn mem_write_label_through_scratch()
    {
        let intern = Kind::Intern.referenced();
        let lines = emit_body(
            intern,
            vec![write(
                intern,
                EnvEntry::Label("zk_f".into()),
                EnvEntry::Atom(Atom::Int(0)),
            )],
        );
        assert_eq!(lines, ["lea     r11, [rel zk_f]", "mov     [rbx], r11"]);
    }

    #[test]
    fn mem_write_large_immediate_through_scratch()
    {
        let vec_i64 = Kind::I64.referenced();
        let lines = emit_body(
            vec_i64,
            vec![write(
                vec_i64,
                EnvEntry::Atom(Atom::Int(1 << 40)),
                EnvEntry::Atom(Atom::Int(1)),
            )],
        );
        assert_eq!(
            lines,
            ["mov     r11, 1099511627776", "mov     [rbx + 8], r11"]
        );
    }

    #[test]
    fn mem_write_float()
    {
        let vec_f64 = Kind::F64.referenced();
        let lines = emit_body(
            vec_f64,
            vec![write(
                vec_f64,
                EnvEntry::Register(4),
                EnvEntry::Atom(Atom::Int(1)),
            )],
        );
        assert_eq!(lines, ["movsd   [rbx + 8], xmm0"]);
    }

    /// Ein i64 in einen vector von i32 wird über den scratch abgeschnitten
    #[test]
    fn mem_write_converts_through_scratch()
    {
        let vec_i32 = Kind::I32.referenced();
        let lines = emit_body(
            vec_i32,
            vec![write(
                vec_i32,
                EnvEntry::Register(3),
                EnvEntry::Atom(Atom::Int(0)),
            )],
        );
        assert_eq!(lines, ["mov     r11d, eax", "mov     [rbx], r11d"]);
    }

    #[test]
    fn mem_write_with_global_offset_is_an_error()
    {
        let vec_i64 = Kind::I64.referenced();
        let func = FuncIr {
            chunks: vec![
                IrChunk::Func {
                    name: "zk_f".into(),
                    args: vec![IrTypedReg {
                        reg: IrReg::R(1),
                        kind: vec_i64,
                    }],
                },
                write(vec_i64, EnvEntry::Atom(Atom::Int(0)), EnvEntry::Global(256)),
            ],
            regs: RegCounter::default(),
        };
        let allocs = RegAllocations {
            colors: HashMap::from([(RegNum(1), gpr(SysV64Gpr::Rbx))]),
            layout: FrameLayout::default(),
            callee_saved: vec![],
        };

        let mut asm = Asm::default();
        let err = FuncEmitter::<SysV64>::new(&func, &allocs, &Symbols::default(), &mut asm)
            .emit()
            .unwrap_err();
        assert!(err.to_string().contains("global"), "{err}");
    }

    fn read(reg: usize, kind: Kind, offset: EnvEntry) -> IrChunk<EnvEntry, Kind>
    {
        IrChunk::MemRead {
            reg: IrTypedReg {
                reg: IrReg::R(reg),
                kind,
            },
            base: EnvEntry::Register(1),
            offset,
        }
    }

    /// Liest in die register der parameter: R3 -> rax, R2 -> rcx, R4 -> xmm0
    #[test]
    fn mem_read_at_immediate_offset()
    {
        let lines = emit_body(
            Kind::I64.referenced(),
            vec![read(3, Kind::I64, EnvEntry::Atom(Atom::Int(2)))],
        );
        assert_eq!(lines, ["mov     rax, [rbx + 16]"]);
    }

    #[test]
    fn mem_read_i32_at_register_offset()
    {
        let lines = emit_body(
            Kind::I32.referenced(),
            vec![read(3, Kind::I32, EnvEntry::Register(2))],
        );
        assert_eq!(lines, ["mov     eax, [rbx + rcx*4]"]);
    }

    #[test]
    fn mem_read_float()
    {
        let lines = emit_body(
            Kind::F64.referenced(),
            vec![read(4, Kind::F64, EnvEntry::Atom(Atom::Int(1)))],
        );
        assert_eq!(lines, ["movsd   xmm0, [rbx + 8]"]);
    }

    #[test]
    fn mem_read_none_emits_nothing()
    {
        let lines = emit_body(
            Kind::None.referenced(),
            vec![read(5, Kind::None, EnvEntry::Atom(Atom::Int(0)))],
        );
        assert!(lines.is_empty(), "{lines:?}");
    }

    #[test]
    fn mem_read_from_global_base_is_an_error()
    {
        let func = FuncIr {
            chunks: vec![
                IrChunk::Func {
                    name: "zk_f".into(),
                    args: vec![tr(3)],
                },
                IrChunk::MemRead {
                    reg: tr(3),
                    base: EnvEntry::Global(256),
                    offset: EnvEntry::Atom(Atom::Int(0)),
                },
            ],
            regs: RegCounter::default(),
        };
        let allocs = RegAllocations {
            colors: HashMap::from([(RegNum(3), gpr(SysV64Gpr::Rax))]),
            layout: FrameLayout::default(),
            callee_saved: vec![],
        };

        let mut asm = Asm::default();
        let err = FuncEmitter::<SysV64>::new(&func, &allocs, &Symbols::default(), &mut asm)
            .emit()
            .unwrap_err();
        assert!(err.to_string().contains("lower_global_memory"), "{err}");
    }

    fn call(target: EnvEntry, args: &[usize], reg: IrReg, kind: Kind) -> IrChunk<EnvEntry, Kind>
    {
        IrChunk::Call {
            target,
            args: args.iter().map(|&r| EnvEntry::Register(r)).collect(),
            reg: IrTypedReg { reg, kind },
        }
    }

    /// zk_f(R1: i64, R2: f64, R3: intern) mit R1 -> rdi, R2 -> xmm0, R3 -> rbx (die adresse)
    fn emit_calls(
        others: &[(usize, (RegClass, Color))],
        chunks: Vec<IrChunk<EnvEntry, Kind>>,
    ) -> Result<Vec<String>>
    {
        emit_with(
            &[
                (1, Kind::I64, gpr(SysV64Gpr::Rdi)),
                (2, Kind::F64, xmm(SysV64Xmm::Xmm0)),
                (3, Kind::Intern, gpr(SysV64Gpr::Rbx)),
            ],
            others,
            chunks,
        )
    }

    #[test]
    fn call_of_own_function()
    {
        let lines = emit_calls(
            &[(5, gpr(SysV64Gpr::Rax))],
            vec![call(
                EnvEntry::Label("zk_f".into()),
                &[1, 2],
                IrReg::R(5),
                Kind::I64,
            )],
        )
        .unwrap();
        assert_eq!(lines, ["call    zk_f"]);
    }

    #[test]
    fn call_of_extern_function_through_plt()
    {
        let lines = emit_calls(
            &[],
            vec![call(
                EnvEntry::Label("ice_print".into()),
                &[1],
                IrReg::R(5),
                Kind::None,
            )],
        )
        .unwrap();
        assert_eq!(lines, ["call    ice_print wrt ..plt"]);
    }

    #[test]
    fn call_of_address_in_register_or_global()
    {
        let lines = emit_calls(
            &[(5, xmm(SysV64Xmm::Xmm0))],
            vec![
                call(EnvEntry::Register(3), &[1], IrReg::R(5), Kind::F64),
                call(EnvEntry::Global(256), &[], IrReg::R(6), Kind::None),
            ],
        )
        .unwrap();
        assert_eq!(lines, ["call    rbx", "call    qword [rel zkg_256]"]);
    }

    #[test]
    fn call_result_into_global()
    {
        let lines = emit_calls(
            &[],
            vec![call(
                EnvEntry::Label("zk_f".into()),
                &[],
                IrReg::G(257),
                Kind::I64,
            )],
        )
        .unwrap();
        assert_eq!(lines, ["call    zk_f", "mov     [rel zkg_257], rax"]);
    }

    /// Argumente ohne klasse (ein register vom kind none) zählen nicht für die positionen:
    /// R1 ist trotzdem das erste argument und gehört nach rdi
    #[test]
    fn call_arguments_without_class_do_not_count()
    {
        let func = FuncIr {
            chunks: vec![
                IrChunk::Func {
                    name: "zk_f".into(),
                    args: vec![tr(1)],
                },
                IrChunk::Bind {
                    val: EnvEntry::Register(1),
                    reg: IrTypedReg {
                        reg: IrReg::R(2),
                        kind: Kind::None,
                    },
                },
                call(
                    EnvEntry::Label("zk_f".into()),
                    &[2, 1],
                    IrReg::R(5),
                    Kind::None,
                ),
            ],
            regs: RegCounter::default(),
        };
        let allocs = RegAllocations {
            colors: HashMap::from([(RegNum(1), gpr(SysV64Gpr::Rdi))]),
            layout: FrameLayout::default(),
            callee_saved: vec![],
        };

        let symbols = Symbols::collect([&func]);
        let mut asm = Asm::default();
        FuncEmitter::<SysV64>::new(&func, &allocs, &symbols, &mut asm)
            .emit()
            .unwrap();

        let code = asm.finish();
        let calls: Vec<_> = code
            .lines()
            .map(str::trim)
            .filter(|line| line.starts_with("call"))
            .collect();
        assert_eq!(calls, ["call    zk_f"]);
    }

    #[test]
    fn call_argument_in_wrong_register_is_an_error()
    {
        // R3 (rbx) als erstes argument, die konvention will rdi
        let err = emit_calls(
            &[],
            vec![call(
                EnvEntry::Label("zk_f".into()),
                &[3],
                IrReg::R(5),
                Kind::None,
            )],
        )
        .unwrap_err();
        assert!(err.to_string().contains("argument 0"), "{err}");
    }

    #[test]
    fn call_result_in_wrong_register_is_an_error()
    {
        let err = emit_calls(
            &[(5, gpr(SysV64Gpr::Rbx))],
            vec![call(
                EnvEntry::Label("zk_f".into()),
                &[],
                IrReg::R(5),
                Kind::I64,
            )],
        )
        .unwrap_err();
        assert!(err.to_string().contains("result"), "{err}");
    }

    #[test]
    fn call_with_stack_arguments_is_an_error()
    {
        let regs = [
            SysV64Gpr::Rdi,
            SysV64Gpr::Rsi,
            SysV64Gpr::Rdx,
            SysV64Gpr::Rcx,
            SysV64Gpr::R8,
            SysV64Gpr::R9,
            SysV64Gpr::Rbx,
        ];
        let params: Vec<_> = (1..=7)
            .zip(regs)
            .map(|(reg, phys)| (reg, Kind::I64, gpr(phys)))
            .collect();

        let err = emit_with(
            &params,
            &[],
            vec![call(
                EnvEntry::Label("zk_f".into()),
                &[1, 2, 3, 4, 5, 6, 7],
                IrReg::R(8),
                Kind::None,
            )],
        )
        .unwrap_err();
        assert!(err.to_string().contains("stack"), "{err}");
    }

    /// The operands of an operator test: R1 -> rcx, R2 -> rsi (both of `kind`), R3 -> rbx
    fn emit_ops(kind: Kind, chunks: Vec<IrChunk<EnvEntry, Kind>>) -> Vec<String>
    {
        let lines = emit_with(
            &[
                (1, kind, gpr(SysV64Gpr::Rcx)),
                (2, kind, gpr(SysV64Gpr::Rsi)),
            ],
            &[(3, gpr(SysV64Gpr::Rbx))],
            chunks,
        )
        .unwrap();

        normalized(lines)
    }

    /// The lines with single spaces, so the expectations do not depend on the column width
    fn normalized(lines: Vec<String>) -> Vec<String>
    {
        lines
            .iter()
            .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect()
    }

    fn reg(reg: usize) -> EnvEntry
    {
        EnvEntry::Register(reg)
    }

    fn int(n: u64) -> EnvEntry
    {
        EnvEntry::Atom(Atom::Int(n))
    }

    fn bin(
        op: IrOp,
        lhs: EnvEntry,
        rhs: EnvEntry,
        dst: usize,
        kind: Kind,
    ) -> IrChunk<EnvEntry, Kind>
    {
        IrChunk::Bin {
            op,
            lhs,
            rhs,
            reg: IrTypedReg {
                reg: IrReg::R(dst),
                kind,
            },
        }
    }

    fn una(op: IrOp, arg: EnvEntry, dst: usize, kind: Kind) -> IrChunk<EnvEntry, Kind>
    {
        IrChunk::Una {
            op,
            arg,
            reg: IrTypedReg {
                reg: IrReg::R(dst),
                kind,
            },
        }
    }

    #[test]
    fn add_into_destination()
    {
        let lines = emit_ops(
            Kind::I32,
            vec![bin(IrOp::Add, reg(1), reg(2), 3, Kind::I32)],
        );
        assert_eq!(lines, ["mov ebx, ecx", "add ebx, esi"]);
    }

    #[test]
    fn sub_into_right_operand_goes_through_scratch()
    {
        let lines = emit_ops(
            Kind::I64,
            vec![bin(IrOp::Sub, reg(2), reg(1), 1, Kind::I64)],
        );
        assert_eq!(lines, ["mov r11, rsi", "sub r11, rcx", "mov rcx, r11"]);
    }

    #[test]
    fn commutative_into_right_operand_swaps()
    {
        let lines = emit_ops(
            Kind::I64,
            vec![bin(IrOp::Add, reg(1), reg(2), 2, Kind::I64)],
        );
        assert_eq!(lines, ["add rsi, rcx"]);
    }

    #[test]
    fn sub_of_itself_in_place()
    {
        let lines = emit_ops(
            Kind::I64,
            vec![bin(IrOp::Sub, reg(1), reg(1), 1, Kind::I64)],
        );
        assert_eq!(lines, ["sub rcx, rcx"]);
    }

    #[test]
    fn mul_and_bools()
    {
        let lines = emit_ops(
            Kind::I64,
            vec![bin(IrOp::Mul, reg(1), int(5), 3, Kind::I64)],
        );
        assert_eq!(lines, ["mov rbx, rcx", "imul rbx, 5"]);

        let lines = emit_ops(
            Kind::Bool,
            vec![bin(IrOp::Or, reg(1), reg(2), 3, Kind::Bool)],
        );
        assert_eq!(lines, ["mov ebx, ecx", "or ebx, esi"]);
    }

    /// At 32 bit only the lower half of a literal matters
    #[test]
    fn immediate_at_32_bit_is_reinterpreted()
    {
        let lines = emit_ops(
            Kind::U32,
            vec![bin(IrOp::Add, reg(1), int(u32::MAX.into()), 3, Kind::U32)],
        );
        assert_eq!(lines, ["mov ebx, ecx", "add ebx, -1"]);
    }

    #[test]
    fn immediate_of_64_bit_goes_through_scratch()
    {
        let lines = emit_ops(
            Kind::I64,
            vec![bin(IrOp::Sub, reg(1), int(5_000_000_000), 3, Kind::I64)],
        );
        assert_eq!(
            lines,
            ["mov r11, 5000000000", "mov rbx, rcx", "sub rbx, r11"]
        );

        // Commutative: the immediate is loaded as the left operand
        let lines = emit_ops(
            Kind::I64,
            vec![bin(IrOp::Add, reg(1), int(5_000_000_000), 3, Kind::I64)],
        );
        assert_eq!(lines, ["mov rbx, 5000000000", "add rbx, rcx"]);
    }

    #[test]
    fn result_into_global()
    {
        let lines = emit_ops(
            Kind::I64,
            vec![IrChunk::Bin {
                op: IrOp::Add,
                lhs: reg(1),
                rhs: reg(2),
                reg: IrTypedReg {
                    reg: IrReg::G(7),
                    kind: Kind::I64,
                },
            }],
        );
        assert_eq!(
            lines,
            ["mov r11, rcx", "add r11, rsi", "mov [rel zkg_7], r11"]
        );
    }

    #[test]
    fn compare_signed()
    {
        let lines = emit_ops(
            Kind::I64,
            vec![bin(IrOp::Lt, reg(1), reg(2), 3, Kind::Bool)],
        );
        assert_eq!(lines, ["cmp rcx, rsi", "setl bl", "movzx ebx, bl"]);
    }

    /// `5 < x` becomes `x > 5`, unsigned
    #[test]
    fn compare_immediate_left_is_mirrored()
    {
        let lines = emit_ops(
            Kind::U32,
            vec![bin(IrOp::Lt, int(5), reg(1), 3, Kind::Bool)],
        );
        assert_eq!(lines, ["cmp ecx, 5", "seta bl", "movzx ebx, bl"]);
    }

    #[test]
    fn compare_of_literals_is_folded()
    {
        let lines = emit_ops(
            Kind::I64,
            vec![bin(IrOp::Lte, int(3), int(2), 3, Kind::Bool)],
        );
        assert_eq!(lines, ["mov ebx, 0"]);

        let lines = emit_ops(
            Kind::I64,
            vec![bin(IrOp::Neq, int(3), int(2), 3, Kind::Bool)],
        );
        assert_eq!(lines, ["mov ebx, 1"]);
    }

    #[test]
    fn div_signed()
    {
        let lines = emit_ops(
            Kind::I64,
            vec![bin(IrOp::Div, reg(1), reg(2), 3, Kind::I64)],
        );
        assert_eq!(lines, ["mov rax, rcx", "cqo", "idiv rsi", "mov rbx, rax"]);
    }

    #[test]
    fn div_unsigned_by_immediate()
    {
        let lines = emit_ops(
            Kind::U32,
            vec![bin(IrOp::Div, reg(1), int(7), 3, Kind::U32)],
        );
        assert_eq!(
            lines,
            [
                "mov r11d, 7",
                "mov eax, ecx",
                "xor edx, edx",
                "div r11d",
                "mov ebx, eax"
            ]
        );
    }

    /// `cqo` overwrites rdx, so the divisor is moved away first
    #[test]
    fn div_by_rdx_goes_through_scratch()
    {
        let lines = emit_with(
            &[
                (1, Kind::I32, gpr(SysV64Gpr::Rcx)),
                (2, Kind::I32, gpr(SysV64Gpr::Rdx)),
            ],
            &[(3, gpr(SysV64Gpr::Rbx))],
            vec![bin(IrOp::Div, reg(1), reg(2), 3, Kind::I32)],
        )
        .unwrap();

        assert_eq!(
            normalized(lines),
            [
                "mov r11d, edx",
                "mov eax, ecx",
                "cdq",
                "idiv r11d",
                "mov ebx, eax"
            ]
        );
    }

    #[test]
    fn unary_operators()
    {
        let lines = emit_ops(Kind::I64, vec![una(IrOp::Sub, reg(1), 3, Kind::I64)]);
        assert_eq!(lines, ["mov rbx, rcx", "neg rbx"]);

        let lines = emit_ops(Kind::Bool, vec![una(IrOp::Not, reg(1), 3, Kind::Bool)]);
        assert_eq!(lines, ["mov ebx, ecx", "xor ebx, 1"]);
    }

    #[test]
    fn float_operators_are_not_supported_yet()
    {
        let err = emit_with(
            &[
                (1, Kind::F64, xmm(SysV64Xmm::Xmm1)),
                (2, Kind::F64, xmm(SysV64Xmm::Xmm2)),
            ],
            &[(3, xmm(SysV64Xmm::Xmm3))],
            vec![bin(IrOp::Add, reg(1), reg(2), 3, Kind::F64)],
        )
        .unwrap_err();

        assert!(err.to_string().contains("not supported"), "{err}");
    }
}
