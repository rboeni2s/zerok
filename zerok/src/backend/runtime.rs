use crate::{
    annotator::{EnvEntry, Kind},
    parser::atom::Atom,
    reg_util::RegCounter,
};
use ir::{IrChunk, IrReg, IrTypedReg};


/// Prefix of every symbol of the runtime.
pub const RUNTIME_PREFIX: &str = "zkrt_";


/// `zkrt_alloc(len, pointer_elements) -> pointer to the first element`
///
/// Allocates a zeroed object of `len` elements on the gc heap,
/// `pointer_elements` (0 or 1) is a flag indicating wether or not the reserved space is used for pointers of values
pub const ALLOC: &str = "zkrt_alloc";


/// Replaces every `MemAlloc` of a single function by a call of [`ALLOC`]:
///
/// ```text
/// R5: &i32 = mk[] R3          R5: &i32 = call zkrt_alloc(R3, 0)
/// R7: &&i32 = mk[] 4          R7: &&i32 = call zkrt_alloc(4, 1)
///
/// G256: &intern = mk[] 3      R9: &intern = call zkrt_alloc(3, 0)
///                             G256: &intern = R9
/// ```
pub fn lower_runtime_calls(chunks: &mut Vec<IrChunk<EnvEntry, Kind>>, regs: &RegCounter)
{
    let mut out = Vec::with_capacity(chunks.len());

    for chunk in chunks.drain(..)
    {
        let IrChunk::MemAlloc { reg, size } = chunk
        else
        {
            out.push(chunk);
            continue;
        };

        let pointer_elements = u64::from(has_pointer_elements(reg.kind));
        let call = |reg| {
            IrChunk::Call {
                target: EnvEntry::Label(ALLOC.into()),
                args: vec![size.clone(), EnvEntry::Atom(Atom::Int(pointer_elements))],
                reg,
            }
        };

        match reg.reg
        {
            IrReg::R(_) => out.push(call(reg)),

            IrReg::G(_) =>
            {
                let tmp = regs.next();

                out.push(call(IrTypedReg {
                    reg: IrReg::R(tmp),
                    kind: reg.kind,
                }));
                out.push(IrChunk::Bind {
                    val: EnvEntry::Register(tmp),
                    reg,
                });
            }
        }
    }

    *chunks = out;
}


/// Whether the elements of an object of kind `kind` (a reference) point into the gc heap.
fn has_pointer_elements(kind: Kind) -> bool
{
    match kind
    {
        Kind::Ref(element) => element.is_heap_ref(),
        _ =>
        {
            debug_assert!(false, "mk[] writes {kind:?}, which is no reference");
            false
        }
    }
}
