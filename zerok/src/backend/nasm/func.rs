//! The NASM code of a single function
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

use super::{
    X86Arch,
    operand::{Mem, Operand, Reg, Width},
    symbols::Symbols,
    writer::Asm,
};
use crate::{
    annotator::Kind,
    backend::RegAllocations,
    gen_ir::FuncIr,
    spill::{
        RegNum,
        arch::{ParamLoc, target::SysV64Gpr},
        cfg::CfgRegs,
        reg_helper::GetRegR,
    },
};
use anyhow::{Context, bail};
use ir::{IrChunk, IrTypedReg, Slot, ToIIC};
use std::{collections::HashMap, marker::PhantomData};


/// Offset of the first parameter passed on the stack relative to `rbp`:
/// above the saved `rbp` and the return address (SysV64)
const STACK_PARAMS_OFFSET: i64 = 16;


/// Writes the code of one function into an [`Asm`]
pub struct FuncEmitter<'a, A>
{
    func: &'a FuncIr,
    allocs: &'a RegAllocations,
    #[allow(
        dead_code,
        reason = "needed to choose between labels and extern symbols"
    )]
    symbols: &'a Symbols,
    asm: &'a mut Asm,

    /// The kind of every register written in the function
    #[allow(dead_code, reason = "needed for the widths and signedness of operands")]
    kinds: HashMap<RegNum, Kind>,

    _arch: PhantomData<A>,
}


impl<'a, A: X86Arch> FuncEmitter<'a, A>
{
    pub fn new(
        func: &'a FuncIr,
        allocs: &'a RegAllocations,
        symbols: &'a Symbols,
        asm: &'a mut Asm,
    ) -> Self
    {
        let kinds = func
            .chunks
            .iter()
            .flat_map(|chunk| chunk.cfg_def_kinds())
            .collect();

        Self {
            func,
            allocs,
            symbols,
            asm,
            kinds,
            _arch: PhantomData,
        }
    }

    /// Writes the function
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

            // The IIC of each instruction as a comment, so the code can be traced back.
            // Not for `Func` (the label says it all) and `Frame` (its IIC are the spill arrays of the ice machine)
            if !matches!(chunk, IrChunk::Func { .. } | IrChunk::Frame { .. })
            {
                for line in iic.lines().filter(|line| !line.trim().is_empty())
                {
                    self.asm.comment(line.trim());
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

                IrChunk::Ret { .. } => self.epilogue(),

                _ => bail!("{name}: `{iic}` is not supported by the NASM emitter yet"),
            }
        }

        Ok(())
    }

    /// The prologue at the `Frame` of the function (right after its `Func`).
    ///
    /// It only uses immediates, `rbp` and `rsp`: the parameters still are in their registers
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

        // Header: the number of pointer slots, the gc reads it in every frame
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
            self.asm
                .ins(store_mnemonic(reg), &[slot.into(), reg.sized(Width::B64)]);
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
        let with_class: Vec<_> = params
            .iter()
            .filter(|param| A::class_of(param.kind).is_some())
            .collect();

        let classes: Vec<_> = with_class
            .iter()
            .filter_map(|param| A::class_of(param.kind))
            .collect();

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

    /// The epilogue at a `Ret`. The return value already is in its register (calling convention)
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

    /// The machine register of the virtual register `reg`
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


/// The move from memory into `reg` for a value of `width` bits
fn load_mnemonic(reg: Reg, width: Width) -> &'static str
{
    match (reg, width)
    {
        (Reg::Gpr(_), _) => "mov",
        (Reg::Xmm(_), Width::B32) => "movss",
        (Reg::Xmm(_), _) => "movsd",
    }
}


/// The move of a whole register (64 bit) into memory
fn store_mnemonic(reg: Reg) -> &'static str
{
    load_mnemonic(reg, Width::B64)
}


#[cfg(test)]
mod tests
{
    use super::*;
    use crate::{
        annotator::EnvEntry,
        reg_util::RegCounter,
        spill::{
            Color,
            FrameLayout,
            RegClass,
            arch::{RegFile, target::SysV64},
        },
    };
    use ir::IrReg;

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

    #[test]
    fn unsupported_chunks_are_errors()
    {
        let func = FuncIr {
            chunks: vec![
                IrChunk::Func {
                    name: "zk_f".into(),
                    args: vec![],
                },
                IrChunk::Jump {
                    name: "zkl_f_0".into(),
                },
            ],
            regs: RegCounter::default(),
        };

        let allocs = RegAllocations {
            colors: HashMap::new(),
            layout: FrameLayout::default(),
            callee_saved: vec![],
        };

        let mut asm = Asm::default();
        let err = FuncEmitter::<SysV64>::new(&func, &allocs, &Symbols::default(), &mut asm)
            .emit()
            .unwrap_err();

        assert!(err.to_string().contains("goto zkl_f_0"), "{err}");
    }
}
