use super::{IrChunk, IrOp, IrReg, IrTypedReg, Slot};


pub trait ToIIC
{
    const SEPERATOR: &str = ", ";
    fn to_iic(&self) -> String;
}


impl<T> ToIIC for Vec<T>
where
    T: ToIIC,
{
    fn to_iic(&self) -> String
    {
        self.iter()
            .map(|e| e.to_iic())
            .intersperse(T::SEPERATOR.to_string())
            .collect()
    }
}


impl ToIIC for IrOp
{
    fn to_iic(&self) -> String
    {
        match self
        {
            IrOp::Add => "+",
            IrOp::Sub => "-",
            IrOp::Mul => "*",
            IrOp::Div => "/",
            IrOp::Lt => "<",
            IrOp::Lte => "<=",
            IrOp::Eq => "==",
            IrOp::Neq => "!=",
            IrOp::Gt => ">",
            IrOp::Gte => ">=",
            IrOp::And => "and",
            IrOp::Or => "or",
            IrOp::Not => "not",
        }
        .into()
    }
}


impl ToIIC for IrReg
{
    fn to_iic(&self) -> String
    {
        match self
        {
            IrReg::R(val) => format!("R{val}"),
            IrReg::G(val) => format!("G{val}"),
        }
    }
}

impl<K> ToIIC for IrTypedReg<K>
where
    K: ToIIC,
{
    fn to_iic(&self) -> String
    {
        format!("{}: {}", self.reg.to_iic(), self.kind.to_iic())
    }
}

impl<T, K> ToIIC for IrChunk<T, K>
where
    T: ToIIC,
    K: ToIIC,
    Vec<T>: ToIIC,
{
    const SEPERATOR: &str = "\n";

    fn to_iic(&self) -> String
    {
        match self
        {
            IrChunk::Bin { op, lhs, rhs, reg } =>
            {
                format!(
                    "    {} = {} {} {}",
                    reg.to_iic(),
                    lhs.to_iic(),
                    op.to_iic(),
                    rhs.to_iic()
                )
            }

            IrChunk::Una { op, arg, reg } =>
            {
                format!("    {} = {} {}", reg.to_iic(), op.to_iic(), arg.to_iic())
            }

            IrChunk::Bind { val, reg } => format!("    {} = {}", reg.to_iic(), val.to_iic()),
            IrChunk::Func { name, args } => format!("\ndefine {name}({}):", args.to_iic()),
            IrChunk::Ret { val } => format!("    ret {}", val.to_iic()),
            IrChunk::Call { target, args, reg } =>
            {
                format!(
                    "    {} = call {}({})",
                    reg.to_iic(),
                    target.to_iic(),
                    args.to_iic()
                )
            }

            IrChunk::Label { name } => format!("{name}:"),
            IrChunk::Jump { name } => format!("    goto {name}"),
            IrChunk::CondJump { val, name } => format!("    if {} goto {name}", val.to_iic()),
            IrChunk::MemAlloc { reg, size } =>
            {
                format!("    {} = mk[] {}", reg.to_iic(), size.to_iic())
            }
            IrChunk::MemWrite {
                value,
                base,
                offset,
            } =>
            {
                format!(
                    "    {}[{}] = {}",
                    base.to_iic(),
                    offset.to_iic(),
                    value.to_iic()
                )
            }
            IrChunk::MemRead { reg, base, offset } =>
            {
                format!(
                    "    {} = {}[{}]",
                    reg.to_iic(),
                    base.to_iic(),
                    offset.to_iic()
                )
            }

            IrChunk::SpillStore { value, slot } =>
            {
                format!("    {} = {}", slot.to_iic(), value.to_iic())
            }

            IrChunk::SpillLoad { reg, slot } =>
            {
                format!("    {} = {}", reg.to_iic(), slot.to_iic())
            }

            // Simulate a stackframe using two arrays
            IrChunk::Frame {
                ptr_slots,
                val_slots,
            } =>
            {
                [(Slot::Val(0), *val_slots), (Slot::Ptr(0), *ptr_slots)]
                    .into_iter()
                    .filter(|&(_, count)| count > 0)
                    .map(|(slot, count)| format!("{}: im_spill_stub = mk[] {count}", slot.area()))
                    .intersperse("\n".to_string())
                    .collect()
            }
        }
    }
}


impl ToIIC for Slot
{
    fn to_iic(&self) -> String
    {
        match self
        {
            Slot::Ptr(n) | Slot::Val(n) => format!("{}[{n}]", self.area()),
        }
    }
}


impl Slot
{
    /// The name of the array holding the slots of this kind in the iic
    fn area(&self) -> &'static str
    {
        match self
        {
            Slot::Ptr(_) => "RSPTR",
            Slot::Val(_) => "RSVAL",
        }
    }
}
