#![feature(iter_intersperse)]

mod builder;
mod iic;

pub use builder::IrBuilder;
pub use iic::ToIIC;


pub trait ToIrVal<T>
{
    fn to_ir_val(self) -> T;
}


/// Values that already are ir values (e.g. computed operands) are passed through
impl<T> ToIrVal<T> for T
{
    fn to_ir_val(self) -> T
    {
        self
    }
}


/// Converts to an operand, that reads the (function local) `R` register `self`
pub trait ToIrReg<T>
{
    fn to_ir_reg(self) -> T;
}


/// Converts to an operand, that reads the global `G` register `self`
pub trait ToIrGlobal<T>
{
    fn to_ir_global(self) -> T;
}


#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum IrOp
{
    Add,
    Sub,
    Mul,
    Div,
    Lt,
    Lte,
    Eq,
    Neq,
    Gt,
    Gte,
    And,
    Or,
    Not,
}


#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum IrReg
{
    R(usize),
    G(usize),
}


/// A register that is written to, together with the type of the value it holds
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub struct IrTypedReg<K>
{
    pub reg: IrReg,
    pub kind: K,
}


#[derive(Debug, Clone, PartialEq)]
pub enum IrChunk<T, K>
{
    Bin
    {
        op: IrOp,
        lhs: T,
        rhs: T,
        reg: IrTypedReg<K>,
    },

    Una
    {
        op: IrOp,
        arg: T,
        reg: IrTypedReg<K>,
    },

    Bind
    {
        val: T, reg: IrTypedReg<K>
    },

    Func
    {
        name: String,
        args: Vec<IrTypedReg<K>>,
    },

    /// Calls `target` (the label of a function or a register holding its address) with `args`
    Call
    {
        target: T,
        args: Vec<T>,
        reg: IrTypedReg<K>,
    },

    Ret
    {
        val: T
    },

    Label
    {
        name: String
    },

    Jump
    {
        name: String
    },

    CondJump
    {
        val: T, name: String
    },

    MemAlloc
    {
        reg: IrTypedReg<K>, size: T
    },

    MemWrite
    {
        value: T,
        base: IrTypedReg<K>,
        offset: T,
    },

    MemRead
    {
        reg: IrTypedReg<K>,
        base: T,
        offset: T,
    },

    /// Writes `value` into the stack slot `slot` of the current function (for the spill code)
    SpillStore
    {
        value: T, slot: Slot
    },

    /// Reads the stack slot `slot` of the current function into `reg` (for the spill code)
    SpillLoad
    {
        reg: IrTypedReg<K>, slot: Slot
    },

    /// The spill slots of the current function, inserted right after its `Func` by the register
    /// allocation. In machine code it becomes the prologue (header, zeroed pointer slots, reserved stack)
    Frame
    {
        ptr_slots: usize, val_slots: usize
    },
}


/// A stack slot of a function for spilled registers.
///
/// Pointer slots hold addresses into the gc heap and will be scanned by the gc,
/// value slots hold everything else.
#[derive(Debug, Copy, Clone, Eq, PartialEq, Hash)]
pub enum Slot
{
    Ptr(usize),
    Val(usize),
}
