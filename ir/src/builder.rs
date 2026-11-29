use super::{IrChunk, IrOp, IrReg, IrTypedReg};


pub struct IrBuilder<T, K>
{
    chunks: Vec<IrChunk<T, K>>,
}


impl<T, K> Default for IrBuilder<T, K>
{
    fn default() -> Self
    {
        Self {
            chunks: Default::default(),
        }
    }
}


impl<T, K> IrBuilder<T, K>
{
    /// A typed `R` register
    fn reg(reg: usize, kind: K) -> IrTypedReg<K>
    {
        IrTypedReg {
            reg: IrReg::R(reg),
            kind,
        }
    }

    pub fn chunk(&mut self, chunk: IrChunk<T, K>) -> &mut Self
    {
        self.chunks.push(chunk);
        self
    }

    pub fn binop(&mut self, op: IrOp, lhs: T, rhs: T, reg: usize, kind: K) -> &mut Self
    {
        self.chunks.push(IrChunk::Bin {
            op,
            lhs,
            rhs,
            reg: Self::reg(reg, kind),
        });

        self
    }

    pub fn unaop(&mut self, op: IrOp, arg: T, reg: usize, kind: K) -> &mut Self
    {
        self.chunks.push(IrChunk::Una {
            op,
            arg,
            reg: Self::reg(reg, kind),
        });

        self
    }

    pub fn bind(&mut self, val: T, reg: usize, kind: K) -> &mut Self
    {
        self.chunks.push(IrChunk::Bind {
            val,
            reg: Self::reg(reg, kind),
        });

        self
    }

    pub fn func(&mut self, name: impl Into<String>, args: &[IrTypedReg<K>]) -> &mut Self
    where
        K: Clone,
    {
        self.chunks.push(IrChunk::Func {
            name: name.into(),
            args: args.to_vec(),
        });

        self
    }

    /// Calls `target` (the label of a function or a register holding its address)
    pub fn call(&mut self, target: T, args: &[T], reg: usize, kind: K) -> &mut Self
    where
        T: Clone,
    {
        self.chunks.push(IrChunk::Call {
            target,
            args: args.to_vec(),
            reg: Self::reg(reg, kind),
        });

        self
    }

    pub fn ret(&mut self, val: T) -> &mut Self
    {
        self.chunks.push(IrChunk::Ret { val });
        self
    }

    pub fn label(&mut self, name: impl Into<String>) -> &mut Self
    {
        self.chunks.push(IrChunk::Label { name: name.into() });
        self
    }

    pub fn jump(&mut self, name: impl Into<String>) -> &mut Self
    {
        self.chunk(IrChunk::Jump { name: name.into() });
        self
    }

    pub fn conditional_jump(&mut self, val: T, name: impl Into<String>) -> &mut Self
    {
        self.chunk(IrChunk::CondJump {
            val,
            name: name.into(),
        });
        self
    }

    pub fn alloc(&mut self, reg: usize, size: T, kind: K) -> &mut Self
    {
        self.chunks.push(IrChunk::MemAlloc {
            reg: Self::reg(reg, kind),
            size,
        });
        self
    }

    pub fn read(&mut self, reg: usize, kind: K, base: T, offset: T) -> &mut Self
    {
        self.chunks.push(IrChunk::MemRead {
            reg: Self::reg(reg, kind),
            base,
            offset,
        });

        self
    }

    pub fn write(&mut self, reg: usize, kind: K, value: T, offset: T) -> &mut Self
    {
        self.chunks.push(IrChunk::MemWrite {
            base: Self::reg(reg, kind),
            value,
            offset,
        });

        self
    }

    pub fn append(&mut self, chunks: Vec<IrChunk<T, K>>) -> &mut Self
    {
        self.chunks.extend(chunks);
        self
    }

    pub fn within(&mut self, f: impl Fn(&mut Self)) -> &mut Self
    {
        f(self);
        self
    }

    /// Returns the built chunks
    pub fn build(self) -> Vec<IrChunk<T, K>>
    {
        self.chunks
    }
}
