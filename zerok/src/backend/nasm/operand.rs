#![allow(unused)]

//! Operands of x86-64 instructions in NASM syntax.
//!
//! ```text
//! Operand::Gpr(Rax, Width::B32)              eax
//! Operand::Xmm(Xmm3)                         xmm3
//! Operand::Imm(-5)                           -5
//! Mem::base(Rbp, -16).sized(Width::B64)      qword [rbp - 16]
//! Mem::global(256)                           [rel zkg_256]
//! Operand::Label("zk_f")                     zk_f
//! ```


use crate::{
    annotator::Kind,
    parser::atom::Atom,
    spill::{
        Color,
        FrameLayout,
        RegClass,
        arch::{
            Arch,
            RegFile,
            target::{SysV64Gpr, SysV64Xmm},
        },
    },
};
use ir::Slot;
use std::fmt::{self, Display};


/// Prefix of the labels of the global (`G`) registers.
/// It can not collide with a zk function (`zk_`), a label (`zkl_`) or the runtime (`zkrt_`).
pub const GLOBAL_PREFIX: &str = "zkg_";

/// Returns the label of the global register `G{reg}`.
pub fn global_label(reg: usize) -> String
{
    format!("{GLOBAL_PREFIX}{reg}")
}


/// The width of a value in bits.
///
/// For integers it selects the name of the register (`al`/`ax`/`eax`/`rax`) and the size of a
/// memory access (`byte`/`word`/`dword`/`qword`). For floats it selects the instruction
/// (`ss` for 32 bit, `sd` for 64 bit).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Width
{
    B8,
    B16,
    B32,
    B64,
}


impl Width
{
    /// Returns the width of a value of `kind` in a register, `None` if it needs no register.
    ///
    /// `bool` lives in 32 bit as `0` or `1`: `setcc` writes 8 bit, the emitter extends it
    /// with `movzx`. `char` is a unicode codepoint (32 bit).
    pub fn of(kind: Kind) -> Option<Self>
    {
        match kind.byte_size()?
        {
            4 => Some(Self::B32),
            8 => Some(Self::B64),
            size => unreachable!("{kind:?} has {size} bytes, which fits no register width"),
        }
    }

    /// Returns the width in bytes.
    pub fn bytes(self) -> u8
    {
        match self
        {
            Self::B8 => 1,
            Self::B16 => 2,
            Self::B32 => 4,
            Self::B64 => 8,
        }
    }

    /// Returns the size specifier of a memory operand (`qword [rbp - 8]`).
    pub fn nasm_size(self) -> &'static str
    {
        match self
        {
            Self::B8 => "byte",
            Self::B16 => "word",
            Self::B32 => "dword",
            Self::B64 => "qword",
        }
    }
}


impl SysV64Gpr
{
    /// Returns the NASM name of the register for an access of `width` bits (`rax`/`eax`/`ax`/`al`).
    pub fn name(self, width: Width) -> &'static str
    {
        use SysV64Gpr::*;

        let [b64, b32, b16, b8] = match self
        {
            Rax => ["rax", "eax", "ax", "al"],
            Rbx => ["rbx", "ebx", "bx", "bl"],
            Rcx => ["rcx", "ecx", "cx", "cl"],
            Rdx => ["rdx", "edx", "dx", "dl"],
            Rsi => ["rsi", "esi", "si", "sil"],
            Rdi => ["rdi", "edi", "di", "dil"],
            Rsp => ["rsp", "esp", "sp", "spl"],
            Rbp => ["rbp", "ebp", "bp", "bpl"],
            R8 => ["r8", "r8d", "r8w", "r8b"],
            R9 => ["r9", "r9d", "r9w", "r9b"],
            R10 => ["r10", "r10d", "r10w", "r10b"],
            R11 => ["r11", "r11d", "r11w", "r11b"],
            R12 => ["r12", "r12d", "r12w", "r12b"],
            R13 => ["r13", "r13d", "r13w", "r13b"],
            R14 => ["r14", "r14d", "r14w", "r14b"],
            R15 => ["r15", "r15d", "r15w", "r15b"],
        };

        match width
        {
            Width::B64 => b64,
            Width::B32 => b32,
            Width::B16 => b16,
            Width::B8 => b8,
        }
    }
}


impl SysV64Xmm
{
    /// Returns the NASM name of the register (`xmm0`), the same for 32 and 64 bit floats.
    pub fn name(self) -> &'static str
    {
        use SysV64Xmm::*;

        match self
        {
            Xmm0 => "xmm0",
            Xmm1 => "xmm1",
            Xmm2 => "xmm2",
            Xmm3 => "xmm3",
            Xmm4 => "xmm4",
            Xmm5 => "xmm5",
            Xmm6 => "xmm6",
            Xmm7 => "xmm7",
            Xmm8 => "xmm8",
            Xmm9 => "xmm9",
            Xmm10 => "xmm10",
            Xmm11 => "xmm11",
            Xmm12 => "xmm12",
            Xmm13 => "xmm13",
            Xmm14 => "xmm14",
            Xmm15 => "xmm15",
        }
    }
}


/// A machine register of either class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Reg
{
    Gpr(SysV64Gpr),
    Xmm(SysV64Xmm),
}


impl Reg
{
    /// Returns the machine register of `color` in the register file of `class` on `A`.
    ///
    /// The color comes from `RegAllocations::colors`, for example.
    pub fn of<A>(class: RegClass, color: Color) -> Self
    where
        A: Arch<Gpr = SysV64Gpr, Float = SysV64Xmm>,
    {
        match class
        {
            RegClass::Gpr => Self::Gpr(A::Gpr::reg_of(color)),
            RegClass::Float => Self::Xmm(A::Float::reg_of(color)),
        }
    }

    /// Returns the operand to access this register with `width` bits.
    ///
    /// The width only matters for general purpose registers.
    pub fn sized(self, width: Width) -> Operand
    {
        match self
        {
            Self::Gpr(reg) => Operand::Gpr(reg, width),
            Self::Xmm(reg) => Operand::Xmm(reg),
        }
    }
}


/// The base of a memory operand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemBase
{
    /// `[reg + ...]`
    Reg(SysV64Gpr),

    /// `[rel label + ...]`, relative to `rip`
    Rel(String),

    /// `[rel label wrt ..got]`: the entry of `label` in the global offset table, it holds the
    /// address of an extern symbol (position independent code).
    Got(String),
}


/// A memory operand: `size [base + index*scale + disp]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mem
{
    pub base: MemBase,

    /// Index register and scale (1, 2, 4 or 8), only with a register base.
    pub index: Option<(SysV64Gpr, u8)>,

    pub disp: i64,

    /// The size specifier, needed when no register operand gives NASM the size
    /// (`mov qword [rbp - 8], 0`).
    pub size: Option<Width>,
}


impl Mem
{
    /// Creates the operand `[base + disp]`.
    pub fn base(base: SysV64Gpr, disp: i64) -> Self
    {
        Self {
            base: MemBase::Reg(base),
            index: None,
            disp,
            size: None,
        }
    }

    /// Creates the operand `[base + index*scale + disp]`.
    pub fn indexed(base: SysV64Gpr, index: SysV64Gpr, scale: u8, disp: i64) -> Self
    {
        debug_assert!(matches!(scale, 1 | 2 | 4 | 8), "invalid scale {scale}");
        debug_assert_ne!(index, SysV64Gpr::Rsp, "rsp can not be an index register");

        Self {
            index: Some((index, scale)),
            ..Self::base(base, disp)
        }
    }

    /// Creates the operand `[rel label]`.
    pub fn rel(label: impl Into<String>) -> Self
    {
        Self {
            base: MemBase::Rel(label.into()),
            index: None,
            disp: 0,
            size: None,
        }
    }

    /// Creates the operand `[rel label wrt ..got]`, the entry that holds the address of the
    /// extern symbol `label`.
    pub fn got(label: impl Into<String>) -> Self
    {
        Self {
            base: MemBase::Got(label.into()),
            ..Self::rel("")
        }
    }

    /// Creates the operand of the global register `G{reg}`: `[rel zkg_{reg}]`.
    pub fn global(reg: usize) -> Self
    {
        Self::rel(global_label(reg))
    }

    /// Creates the operand of the spill code stack slot `slot`: `[rbp + offset]`.
    pub fn slot(layout: &FrameLayout, slot: Slot) -> Self
    {
        Self::base(SysV64Gpr::FRAME_POINTER, layout.offset(slot))
    }

    /// Returns the same operand with the size specifier `width`.
    pub fn sized(self, width: Width) -> Self
    {
        Self {
            size: Some(width),
            ..self
        }
    }
}


impl Display for Mem
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        if let Some(size) = self.size
        {
            write!(f, "{} ", size.nasm_size())?;
        }

        match &self.base
        {
            MemBase::Reg(reg) => write!(f, "[{}", reg.name(Width::B64))?,
            MemBase::Rel(label) => write!(f, "[rel {label}")?,
            MemBase::Got(label) =>
            {
                debug_assert!(
                    self.index.is_none() && self.disp == 0,
                    "a got entry has no offset"
                );
                return write!(f, "[rel {label} wrt ..got]");
            }
        }

        if let Some((index, scale)) = self.index
        {
            write!(f, " + {}*{scale}", index.name(Width::B64))?;
        }

        match self.disp
        {
            0 => (),
            disp if disp < 0 => write!(f, " - {}", disp.unsigned_abs())?,
            disp => write!(f, " + {disp}")?,
        }

        write!(f, "]")
    }
}


/// An operand of an instruction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Operand
{
    /// A general purpose register, accessed with `width` bits.
    Gpr(SysV64Gpr, Width),

    Xmm(SysV64Xmm),

    /// An immediate. Most instructions only take 32 bit (sign extended), see
    /// [`Operand::fits_imm32`].
    Imm(i64),

    Mem(Mem),

    /// A symbol: the target of a `call`/`jmp` to a label of this program.
    ///
    /// Never use it as an immediate (`mov rax, label`), that is an absolute address and not
    /// position independent. Take addresses with `lea reg, [rel label]` instead.
    Label(String),

    /// `label wrt ..plt`: the target of a `call` to an extern function, through the procedure
    /// linkage table (position independent code).
    Plt(String),
}


impl Operand
{
    /// Returns the immediate of a literal.
    ///
    /// Returns `None` for floats (they live in `.rodata`) and literals that need no register
    /// (`Atom::Nop`) or are no immediate (`Atom::Str`, strings are built on the heap).
    pub fn imm_of(atom: &Atom) -> Option<Self>
    {
        match atom
        {
            // Integers are stored as their bits: the emitter picks the width from the kind
            Atom::Int(num) => Some(Self::Imm(*num as i64)),
            Atom::Char(c) => Some(Self::Imm(i64::from(u32::from(*c)))),
            Atom::Bool(b) => Some(Self::Imm(i64::from(*b))),
            Atom::Float(_) | Atom::Str(_) | Atom::Nop => None,
        }
    }

    /// Returns whether this is an immediate that most instructions accept directly (sign extended
    /// 32 bit).
    ///
    /// Larger immediates only work with `mov r64, imm64`.
    pub fn fits_imm32(&self) -> bool
    {
        matches!(self, Self::Imm(imm) if i32::try_from(*imm).is_ok())
    }

    /// Returns the same operand with `width` bits.
    ///
    /// Only general purpose registers and memory operands change.
    pub fn sized(self, width: Width) -> Self
    {
        match self
        {
            Self::Gpr(reg, _) => Self::Gpr(reg, width),
            Self::Mem(mem) => Self::Mem(mem.sized(width)),
            other @ (Self::Xmm(_) | Self::Imm(_) | Self::Label(_) | Self::Plt(_)) => other,
        }
    }
}


impl From<Mem> for Operand
{
    fn from(mem: Mem) -> Self
    {
        Self::Mem(mem)
    }
}


impl Display for Operand
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        match self
        {
            Self::Gpr(reg, width) => f.write_str(reg.name(*width)),
            Self::Xmm(reg) => f.write_str(reg.name()),
            Self::Imm(imm) => write!(f, "{imm}"),
            Self::Mem(mem) => write!(f, "{mem}"),
            Self::Label(label) => f.write_str(label),
            Self::Plt(label) => write!(f, "{label} wrt ..plt"),
        }
    }
}


#[cfg(test)]
mod tests
{
    use super::*;
    use crate::spill::arch::target::SysV64;

    #[test]
    fn register_names_by_width()
    {
        let names: Vec<_> = [Width::B64, Width::B32, Width::B16, Width::B8]
            .map(|w| SysV64Gpr::Rsi.name(w))
            .into();
        assert_eq!(names, ["rsi", "esi", "si", "sil"]);
        assert_eq!(SysV64Gpr::R10.name(Width::B32), "r10d");
        assert_eq!(SysV64Xmm::Xmm15.name(), "xmm15");
    }

    #[test]
    fn widths_of_kinds()
    {
        assert_eq!(Width::of(Kind::None), None);
        assert_eq!(Width::of(Kind::I32), Some(Width::B32));
        assert_eq!(Width::of(Kind::Bool), Some(Width::B32));
        assert_eq!(Width::of(Kind::I64.referenced()), Some(Width::B64));
        assert_eq!(Width::of(Kind::F32), Some(Width::B32));
    }

    #[test]
    fn memory_operands()
    {
        assert_eq!(Mem::base(SysV64Gpr::Rbp, -16).to_string(), "[rbp - 16]");
        assert_eq!(Mem::base(SysV64Gpr::Rbp, 24).to_string(), "[rbp + 24]");
        assert_eq!(
            Mem::indexed(SysV64Gpr::Rax, SysV64Gpr::Rcx, 8, 0)
                .sized(Width::B64)
                .to_string(),
            "qword [rax + rcx*8]"
        );
        assert_eq!(Mem::global(256).to_string(), "[rel zkg_256]");
        assert_eq!(
            Mem::got("ice_print").sized(Width::B64).to_string(),
            "qword [rel ice_print wrt ..got]"
        );
        assert_eq!(
            Operand::Plt("ice_print".into()).to_string(),
            "ice_print wrt ..plt"
        );

        let layout = FrameLayout {
            ptr_slots: 1,
            val_slots: 2,
        };
        assert_eq!(Mem::slot(&layout, Slot::Val(1)).to_string(), "[rbp - 32]");
    }

    #[test]
    fn operands()
    {
        let color = SysV64Gpr::color_of(SysV64Gpr::Rdi).unwrap();
        let reg = Reg::of::<SysV64>(RegClass::Gpr, color);

        assert_eq!(reg.sized(Width::B32).to_string(), "edi");
        assert_eq!(Operand::imm_of(&Atom::Char('a')), Some(Operand::Imm(97)));
        assert!(Operand::Imm(i64::from(i32::MIN)).fits_imm32());
        assert!(!Operand::Imm(1 << 40).fits_imm32());
        assert_eq!(
            Operand::from(Mem::rel("zkc_0"))
                .sized(Width::B64)
                .to_string(),
            "qword [rel zkc_0]"
        );
    }
}
