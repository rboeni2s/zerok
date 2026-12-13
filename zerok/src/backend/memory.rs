//! Lowering of memory accesses for backends of real machines.
//!
//! A memory access on x86 needs its base address in a register. A base in a global (`G`)
//! register lives in memory itself, the emitter would need a scratch register for it and a
//! second one for a value that is no register (a label, a large immediate). There is only one.
//!
//! So bases in global registers are copied into fresh (`R`) registers before the register
//! allocation, which then finds a machine register for them. The same holds for the result of a
//! `MemRead` into a global register: it is read into a fresh register and then copied.
//! A global offset is copied as well, so the emitter only needs its scratch register for the
//! written value.
//!
//! ```text
//! G256: &intern[0] = zk_main      R9: &intern = G256
//!                                 R9: &intern[0] = zk_main
//!
//! R5: intern = G256[1]            R9: intern = G256
//!                                 R5: intern = R9[1]
//!
//! G257: i64 = R3[0]               R9: i64 = R3[0]
//!                                 G257: i64 = R9
//!
//! R4: &i64[G258] = R3             R9: i64 = G258
//!                                 R4: &i64[R9] = R3
//! ```
//!
//! Afterwards the base of every memory access is a `R` register, its offset is an immediate or a
//! `R` register and the result of every `MemRead` is a `R` register.

use crate::{
    annotator::{EnvEntry, Kind},
    reg_util::RegCounter,
};
use ir::{IrChunk, IrReg, IrTypedReg};


/// Copies the global bases and results of all memory accesses of a single function into fresh
/// registers (see the [module](self) documentation).
pub fn lower_global_memory(chunks: &mut Vec<IrChunk<EnvEntry, Kind>>, regs: &RegCounter)
{
    let mut out = Vec::with_capacity(chunks.len());

    for chunk in chunks.drain(..)
    {
        match chunk
        {
            IrChunk::MemWrite {
                value,
                base,
                offset,
            } =>
            {
                let base = match base.reg
                {
                    IrReg::G(global) =>
                    {
                        let fresh = fresh(regs, address_kind(base.kind));
                        out.push(copy_of_global(global, fresh));

                        // The kind of the base is kept, it is part of the written ir
                        IrTypedReg {
                            kind: base.kind,
                            ..fresh
                        }
                    }

                    IrReg::R(_) => base,
                };

                let offset = lower_global_offset(offset, regs, &mut out);
                out.push(IrChunk::MemWrite {
                    value,
                    base,
                    offset,
                });
            }

            IrChunk::MemRead { reg, base, offset } =>
            {
                let base = match base
                {
                    EnvEntry::Global(global) =>
                    {
                        let tmp = fresh(regs, Kind::Intern);
                        out.push(copy_of_global(global, tmp));
                        register_of(tmp)
                    }

                    base @ (EnvEntry::Register(_) | EnvEntry::Atom(_) | EnvEntry::Label(_)) => base,
                };

                let offset = lower_global_offset(offset, regs, &mut out);

                match reg.reg
                {
                    IrReg::R(_) => out.push(IrChunk::MemRead { reg, base, offset }),

                    IrReg::G(_) =>
                    {
                        let tmp = fresh(regs, reg.kind);
                        out.push(IrChunk::MemRead {
                            reg: tmp,
                            base,
                            offset,
                        });
                        out.push(IrChunk::Bind {
                            val: register_of(tmp),
                            reg,
                        });
                    }
                }
            }

            chunk @ (IrChunk::Bin { .. }
            | IrChunk::Una { .. }
            | IrChunk::Bind { .. }
            | IrChunk::Func { .. }
            | IrChunk::Call { .. }
            | IrChunk::Ret { .. }
            | IrChunk::Label { .. }
            | IrChunk::Jump { .. }
            | IrChunk::CondJump { .. }
            | IrChunk::MemAlloc { .. }
            | IrChunk::SpillStore { .. }
            | IrChunk::SpillLoad { .. }
            | IrChunk::Frame { .. }) => out.push(chunk),
        }
    }

    *chunks = out;
}


/// Copies the offset `offset` into a fresh register, if it is a global.
///
/// Globals are always 64 bit in memory (`resq 1`) and a 32 bit value has the upper half zeroed,
/// so the index can be read as `i64`
fn lower_global_offset(
    offset: EnvEntry,
    regs: &RegCounter,
    out: &mut Vec<IrChunk<EnvEntry, Kind>>,
) -> EnvEntry
{
    match offset
    {
        EnvEntry::Global(global) =>
        {
            let tmp = fresh(regs, Kind::I64);
            out.push(copy_of_global(global, tmp));
            register_of(tmp)
        }

        offset => offset,
    }
}


/// Returns a fresh register of `kind`.
fn fresh(regs: &RegCounter, kind: Kind) -> IrTypedReg<Kind>
{
    IrTypedReg {
        reg: IrReg::R(regs.next()),
        kind,
    }
}


/// Returns the move `reg = G{global}`.
fn copy_of_global(global: usize, reg: IrTypedReg<Kind>) -> IrChunk<EnvEntry, Kind>
{
    IrChunk::Bind {
        val: EnvEntry::Global(global),
        reg,
    }
}


/// Returns the operand of the fresh register `reg`.
fn register_of(reg: IrTypedReg<Kind>) -> EnvEntry
{
    match reg.reg
    {
        IrReg::R(reg) => EnvEntry::Register(reg),
        IrReg::G(_) => unreachable!("fresh registers are always R registers"),
    }
}


/// Returns the kind of a register holding the base address of a `MemWrite`, whose base has `kind`.
///
/// The ir generation always writes the kind of the vector (a reference) as the kind of the base,
/// the NASM emitter derives the kind of the element from it and rejects other kinds.
///
/// A base address always lives in a general purpose register, so should a base still carry an
/// element kind (e.g. `f64`), the copy gets [`Kind::Intern`] instead. That way it does not end up
/// in a float register before the emitter can report the actual error.
fn address_kind(kind: Kind) -> Kind
{
    match kind.is_heap_ref()
    {
        true => kind,
        false => Kind::Intern,
    }
}


#[cfg(test)]
mod tests
{
    use super::*;
    use crate::parser::atom::Atom;

    fn typed(reg: IrReg, kind: Kind) -> IrTypedReg<Kind>
    {
        IrTypedReg { reg, kind }
    }

    #[test]
    fn write_with_global_base()
    {
        let intern_ref = Kind::Intern.referenced();
        let mut chunks = vec![IrChunk::MemWrite {
            value: EnvEntry::Label("zk_main".into()),
            base: typed(IrReg::G(256), intern_ref),
            offset: EnvEntry::Atom(Atom::Int(0)),
        }];

        let expected = vec![
            IrChunk::Bind {
                val: EnvEntry::Global(256),
                reg: typed(IrReg::R(300), intern_ref),
            },
            IrChunk::MemWrite {
                value: EnvEntry::Label("zk_main".into()),
                base: typed(IrReg::R(300), intern_ref),
                offset: EnvEntry::Atom(Atom::Int(0)),
            },
        ];

        lower_global_memory(&mut chunks, &RegCounter::starting_at(300));
        assert_eq!(chunks, expected);
    }

    /// Bei einem element kind (hier f64) muss die basis trotzdem in einem gpr landen
    #[test]
    fn base_of_element_kind_becomes_intern()
    {
        let mut chunks = vec![IrChunk::MemWrite {
            value: EnvEntry::Register(5),
            base: typed(IrReg::G(256), Kind::F64),
            offset: EnvEntry::Atom(Atom::Int(1)),
        }];
        lower_global_memory(&mut chunks, &RegCounter::starting_at(300));

        let IrChunk::Bind { reg, .. } = &chunks[0]
        else
        {
            panic!("expected a copy of the base, got {chunks:?}");
        };
        assert_eq!(*reg, typed(IrReg::R(300), Kind::Intern));

        let IrChunk::MemWrite { base, .. } = &chunks[1]
        else
        {
            panic!("expected the write, got {chunks:?}");
        };
        assert_eq!(*base, typed(IrReg::R(300), Kind::F64));
    }

    #[test]
    fn read_from_global_base_into_global()
    {
        let mut chunks = vec![IrChunk::MemRead {
            reg: typed(IrReg::G(257), Kind::I64),
            base: EnvEntry::Global(256),
            offset: EnvEntry::Register(3),
        }];
        lower_global_memory(&mut chunks, &RegCounter::starting_at(300));

        assert_eq!(
            chunks,
            vec![
                IrChunk::Bind {
                    val: EnvEntry::Global(256),
                    reg: typed(IrReg::R(300), Kind::Intern),
                },
                IrChunk::MemRead {
                    reg: typed(IrReg::R(301), Kind::I64),
                    base: EnvEntry::Register(300),
                    offset: EnvEntry::Register(3),
                },
                IrChunk::Bind {
                    val: EnvEntry::Register(301),
                    reg: typed(IrReg::G(257), Kind::I64),
                },
            ]
        );
    }

    /// Ein globaler offset landet in einem frischen register, bei write und read
    #[test]
    fn global_offsets_are_copied()
    {
        let vec_i64 = Kind::I64.referenced();
        let mut chunks = vec![
            IrChunk::MemWrite {
                value: EnvEntry::Register(3),
                base: typed(IrReg::R(4), vec_i64),
                offset: EnvEntry::Global(258),
            },
            IrChunk::MemRead {
                reg: typed(IrReg::R(5), Kind::I64),
                base: EnvEntry::Register(4),
                offset: EnvEntry::Global(258),
            },
        ];
        lower_global_memory(&mut chunks, &RegCounter::starting_at(300));

        assert_eq!(
            chunks,
            vec![
                IrChunk::Bind {
                    val: EnvEntry::Global(258),
                    reg: typed(IrReg::R(300), Kind::I64),
                },
                IrChunk::MemWrite {
                    value: EnvEntry::Register(3),
                    base: typed(IrReg::R(4), vec_i64),
                    offset: EnvEntry::Register(300),
                },
                IrChunk::Bind {
                    val: EnvEntry::Global(258),
                    reg: typed(IrReg::R(301), Kind::I64),
                },
                IrChunk::MemRead {
                    reg: typed(IrReg::R(5), Kind::I64),
                    base: EnvEntry::Register(4),
                    offset: EnvEntry::Register(301),
                },
            ]
        );
    }

    #[test]
    fn register_accesses_stay()
    {
        let chunks = vec![
            IrChunk::MemWrite {
                value: EnvEntry::Atom(Atom::Int(1)),
                base: typed(IrReg::R(4), Kind::I64.referenced()),
                offset: EnvEntry::Atom(Atom::Int(0)),
            },
            IrChunk::MemRead {
                reg: typed(IrReg::R(5), Kind::I64),
                base: EnvEntry::Register(4),
                offset: EnvEntry::Atom(Atom::Int(0)),
            },
        ];

        let mut lowered = chunks.clone();
        lower_global_memory(&mut lowered, &RegCounter::starting_at(300));
        assert_eq!(lowered, chunks);
    }
}
