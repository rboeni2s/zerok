use crate::{
    annotator::{EnvEntry, Kind},
    parser::atom::Atom,
    reg_util::RegCounter,
};
use ir::{IrChunk, IrReg, IrTypedReg};


/// Prefix of every symbol of the runtime.
pub const RUNTIME_PREFIX: &str = "zkrt_";


/// `zkrt_alloc(element_size, element_count, holds_pointer) -> pointer to the first element`
///
/// Allocates a zeroed object of `element_count` elements with `element_size` bytes each on the gc heap.
/// `holds_pointer` (`bool`) is a flag indicating wether or not the elements are pointers into the gc heap.
pub const ALLOC: &str = "zkrt_alloc";


/// Replaces every `MemAlloc` of a single function by a call of [`ALLOC`]:
///
/// ```text
/// R5: &i32 = mk[] R3          R5: &i32 = call zkrt_alloc(4, R3, false)
/// R7: &&i32 = mk[] 4          R7: &&i32 = call zkrt_alloc(8, 4, true)
///
/// G256: &intern = mk[] 3      R9: &intern = call zkrt_alloc(8, 3, false)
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

        let element = element_kind(reg.kind);
        let element_size = element
            .byte_size()
            .unwrap_or_else(|| panic!("mk[] allocates elements of {element:?}, which has no size"));

        let args = vec![
            EnvEntry::Atom(Atom::Int(element_size as u64)),
            size,
            EnvEntry::Atom(Atom::Bool(element.is_heap_ref())),
        ];
        let call = |reg| {
            IrChunk::Call {
                target: EnvEntry::Label(ALLOC.into()),
                args,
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


/// The kind of the elements of an object of kind `kind` (a reference).
fn element_kind(kind: Kind) -> Kind
{
    match kind
    {
        Kind::Ref(element) => *element,
        _ => panic!("mk[] writes {kind:?}, which is no reference"),
    }
}
