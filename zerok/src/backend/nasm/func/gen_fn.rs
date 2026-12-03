use crate::{
    annotator::{EnvEntry, Kind},
    backend::nasm::{
        X86Arch,
        func::{Dst, FuncEmitter, Src},
        operand::{Mem, Operand, Reg, Width},
    },
    spill::{
        RegClass,
        RegNum,
        arch::{ParamLoc, RegFile},
        convention::entry_kind,
        reg_helper::GetRegR,
    },
};
use anyhow::{Context, Result, bail};
use ir::{IrTypedReg, Slot};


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

    /// Emits asm for `base[offset] = value`. Every element is as wide as its kind, the base points to
    /// element 0 (see `docs/runtime.md`):
    ///
    /// ```text
    /// R1: &i64[2] = R3        mov     [rbx + 16], rax
    /// R1: &i32[R2] = 7        mov     dword [rbx + rcx*4], 7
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

        let base = base
            .get_r_reg_of()
            .context("the base of a memory write has to be a R register (lower_global_memory)")?;

        let mem = self.element(base, offset, elem)?;
        let (src, kind) = self.src(value, elem)?;

        self.emit_store_value(mem, src, kind, elem)
    }

    /// Emits asm for `reg = base[offset]`. The element has the kind of `reg` and is read with the
    /// same width it was written with (see [`Self::emit_mem_write`]):
    ///
    /// ```text
    /// R5: i64 = R1[2]         mov     rax, [rbx + 16]
    /// R5: i32 = R1[R2]        mov     eax, [rbx + rcx*4]
    /// R6: f64 = R1[1]         movsd   xmm0, [rbx + 8]
    /// ```
    ///
    /// After `lower_global_memory` the base and `reg` are `R` registers and the offset an
    /// immediate or a `R` register, so no scratch register is needed.
    pub(super) fn emit_mem_read(
        &mut self,
        reg: &IrTypedReg<Kind>,
        base: &EnvEntry,
        offset: &EnvEntry,
    ) -> Result<()>
    {
        let dst = match self.dst(reg)?
        {
            Some(Dst::Reg(dst)) => dst,

            Some(Dst::Mem(_)) =>
            {
                bail!("the result of a memory read has to be a R register (lower_global_memory)")
            }

            // Nothing is read for values without a width (none)
            None => return Ok(()),
        };

        let base = match base
        {
            EnvEntry::Register(base) => RegNum(*base),
            base =>
            {
                bail!(
                    "the base of a memory read has to be a R register (lower_global_memory), not {base:?}"
                )
            }
        };

        let mem = self.element(base, offset, reg.kind)?;

        self.emit_load_into(dst, Src::Mem(mem), reg.kind)
    }

    /// Emits asm for `reg = Call target(args)` with all arguments in registers:
    ///
    /// ```text
    /// Call zk_f(R1, R2)       call    zk_f                    a function of this program
    /// Call ice_print(R1)      call    ice_print wrt ..plt     an extern function
    /// Call R5(R1)             call    rbx                     an address in a register
    /// Call G256(R1)           call    qword [rel zkg_256]     an address in a global
    /// G257 = Call zk_f()      call    zk_f
    ///                         mov     [rel zkg_257], rax      a result in a global
    /// ```
    ///
    /// The register allocation already did the work of the calling convention: the arguments are
    /// copied into registers pinned to the parameter registers right before the call
    /// (`insert_convention_copies`), a result in a `R` register is pinned to the return register
    /// and nothing that lives across the call is in a caller saved register. So the arguments
    /// are only checked here.
    ///
    /// Arguments on the stack are not supported yet. The frame is a multiple of 16 bytes, so
    /// `rsp` is aligned at the call as long as nothing is pushed.
    pub(super) fn emit_call(
        &mut self,
        target: &EnvEntry,
        args: &[EnvEntry],
        reg: &IrTypedReg<Kind>,
    ) -> Result<()>
    {
        self.check_call_args(args)?;

        let target = match target
        {
            EnvEntry::Label(label) if self.symbols.is_extern(label) => Operand::Plt(label.clone()),
            EnvEntry::Label(label) => Operand::Label(label.clone()),

            EnvEntry::Register(r) =>
            {
                match self.reg(RegNum(*r))?
                {
                    Reg::Gpr(gpr) => Operand::Gpr(gpr, Width::B64),
                    Reg::Xmm(xmm) => bail!("the call target is in the float register {xmm:?}"),
                }
            }

            EnvEntry::Global(g) => Mem::global(*g).sized(Width::B64).into(),

            EnvEntry::Atom(atom) => bail!("{atom:?} can not be called"),
        };

        self.asm.ins("call", &[target]);

        // The result is in the return register of its class
        let Some(class) = A::class_of(reg.kind)
        else
        {
            return Ok(());
        };

        let ret = match class
        {
            RegClass::Gpr => Reg::Gpr(A::Gpr::RETURN),
            RegClass::Float => Reg::Xmm(A::Float::RETURN),
        };

        match self.dst(reg)?
        {
            Some(Dst::Reg(dst)) if dst == ret => (),
            Some(Dst::Reg(dst)) =>
            {
                bail!("the result of the call is in {dst:?}, the calling convention wants {ret:?}")
            }

            Some(Dst::Mem(mem)) =>
            {
                let width = Width::of(reg.kind).context("a value with a class has a width")?;
                self.emit_store(mem, ret, width);
            }

            None => (),
        }

        Ok(())
    }

    /// Checks that every argument of a call is in the register of the calling convention.
    ///
    /// The positions count only the arguments with a register class, the same way
    /// `insert_convention_copies` and `pinned_regs` count them.
    fn check_call_args(&self, args: &[EnvEntry]) -> Result<()>
    {
        let mut with_class = Vec::new();

        for (i, arg) in args.iter().enumerate()
        {
            let kind = entry_kind(arg, &self.kinds)
                .with_context(|| format!("the kind of argument {i} ({arg:?}) is unknown"))?;

            if let Some(class) = A::class_of(kind)
            {
                with_class.push((i, arg, class));
            }
        }

        let classes: Vec<_> = with_class.iter().map(|&(_, _, class)| class).collect();

        for ((i, arg, _), loc) in with_class.into_iter().zip(A::param_loc(&classes))
        {
            let ParamLoc::Reg { class, color } = loc
            else
            {
                bail!("argument {i} would be passed on the stack, that is not supported yet");
            };

            let wanted = Reg::of::<A>(class, color);

            let actual = match arg
            {
                EnvEntry::Register(r) => self.reg(RegNum(*r))?,
                arg =>
                {
                    bail!(
                        "argument {i} ({arg:?}) is no register (insert_convention_copies), the calling convention wants {wanted:?}"
                    )
                }
            };

            if actual != wanted
            {
                bail!("argument {i} is in {actual:?}, the calling convention wants {wanted:?}");
            }
        }

        Ok(())
    }

    pub(super) fn emit_cond_jump(&mut self, val: &EnvEntry, name: &str) -> Result<()>
    {
        // Get the comparison source
        let (src, kind) = self.src(
            val,
            entry_kind(val, &self.kinds).context("Comparison result has no type???")?,
        )?;

        // Get the specific register. On x86 the result of this comparison should always live in
        // a gpr register or be a constant
        let reg = match src
        {
            Src::Imm(0) => return Ok(()), // Springt nie...

            // Wird immer springen weil nicht null
            Src::Imm(_) =>
            {
                self.asm.ins("jmp", &[Operand::Label(name.into())]);
                return Ok(());
            }

            Src::Reg(Reg::Gpr(reg)) => reg,
            _ => bail!("Comparison results must always be in normal register or atom..."),
        };

        let comp_result = Operand::Gpr(
            reg,
            Width::of(kind).context("The width of the comparison result must be known")?,
        );

        self.asm
            .ins("test", &[comp_result.clone(), comp_result])
            .ins("jnz", &[Operand::Label(name.into())]);

        Ok(())
    }

    pub(super) fn emit_spill_store(&mut self, value: &EnvEntry, slot: Slot) -> Result<()>
    {
        let (Src::Reg(reg), _) = self.src(value, Kind::Intern)?
        else
        {
            bail!("Only registers are spilled, so {value:?} must be a register")
        };

        let mem = Mem::slot(&self.allocs.layout, slot);
        self.emit_store(mem, reg, Width::B64);

        Ok(())
    }

    pub(super) fn emit_spill_load(&mut self, reg: IrTypedReg<Kind>, slot: Slot) -> Result<()>
    {
        let dst = match self.dst(&reg)?
        {
            Some(Dst::Reg(dst)) => dst,
            Some(Dst::Mem(_)) => bail!("Cant load a spill to memory ({reg:?})"),
            None => return Ok(()),
        };

        let mem = Mem::slot(&self.allocs.layout, slot);
        self.emit_load_into(dst, Src::Mem(mem), reg.kind)?;
        Ok(())
    }
}
