//! Spill code generation
//!
//! Spilled registers are put in stack slots of their function.
//! These slots are split into two areas to differentiate pointers into the gc heap
//! from other spilled values. This is necessary for garbage collection. One area only contains
//! spilled pointers while the other area contains all other spilled values. That way the gc can still work.


use crate::{
    annotator::{EnvEntry, Kind},
    reg_util::RegCounter,
    spill::{NodeId, RegNum, cfg::CfgRegs},
};
use ir::{IrChunk, IrReg, IrTypedReg, Slot};
use std::collections::{HashMap, HashSet};


/// The spill slots of a function.
///
/// Frame layout below `rbp`:
/// ```text
/// [rbp-8]            number of pointer slots N
/// [rbp-16]           pointer slot 0
/// ...
/// [rbp-8(N+1)]       pointer slot N-1
/// ...                value slots
/// ...                saved callee saved registers (see `saved_offset`)
/// ```
///
/// The stack could look like this:
/// ```text
/// [rbp+...]  Stack-Contents of
///            the previous function
///            & caller saved
///
/// [rbp+8]    Return Addr          R
/// [rbp]      old rbp              R (G?)
/// [rbp-8]    2                    RG
/// [rbp-16]   Ptr(0)               RG
/// [rbp-24]   Ptr(1)               RG
/// [rbp-32]   Val(0)               C
/// [rbp-40]   Val(1)               C  
/// [rbp-48]   Val(2)               C
/// [rbp-56]   rbx (callee saved)   C
/// [rbp-64]   Padding (Header-Size 8*7 = 56, padded to 64)
/// [rsp]      Stackpointer of this function RC
/// ```
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct FrameLayout
{
    pub ptr_slots: usize,
    pub val_slots: usize,
}


impl FrameLayout
{
    /// Reserves a new slot for a value of kind `kind`.
    pub fn alloc(&mut self, kind: Kind) -> Slot
    {
        if kind.is_heap_ref()
        {
            self.ptr_slots += 1;
            Slot::Ptr(self.ptr_slots - 1)
        }
        else
        {
            self.val_slots += 1;
            Slot::Val(self.val_slots - 1)
        }
    }

    /// Returns the offset of `slot` relative to `rbp` (the header lives at -8).
    pub fn offset(&self, slot: Slot) -> i64
    {
        let index = match slot
        {
            Slot::Ptr(i) => i,
            Slot::Val(i) => self.ptr_slots + i,
        };

        -16 - 8 * index as i64
    }

    /// The `Frame` instruction describing this layout
    pub fn to_chunk(self) -> IrChunk<EnvEntry, Kind>
    {
        IrChunk::Frame {
            ptr_slots: self.ptr_slots,
            val_slots: self.val_slots,
        }
    }

    /// Returns the bytes needed below `rbp` for the header and all slots.
    pub fn size(&self) -> usize
    {
        8 * (1 + self.ptr_slots + self.val_slots)
    }

    /// The offset relative to `rbp` where the prologue saves the `i`-th callee saved register,
    /// right below the value slots
    pub fn saved_offset(&self, i: usize) -> i64
    {
        -16 - 8 * (self.ptr_slots + self.val_slots + i) as i64
    }

    /// The bytes the prologue reserves below `rbp`: header, slots and `saved` callee saved
    /// registers. Rounded up to 16, so `rsp` stays aligned for calls (after `push rbp` it is)
    pub fn frame_size(&self, saved: usize) -> usize
    {
        (self.size() + 8 * saved).next_multiple_of(16)
    }
}


/// Rewrites `chunks` so that every register in `spills` lives in its own stack slot of `layout`.
/// The fresh registers of the spill code are taken from `regs`, the counter of the function.
///
/// Returns the fresh registers of the spill code. THEY SHOULD NOT BE SPILLED AGAIN!!
pub fn insert_spill_code(
    chunks: &mut Vec<IrChunk<EnvEntry, Kind>>,
    spills: &[NodeId],
    layout: &mut FrameLayout,
    regs: &RegCounter,
) -> HashSet<RegNum>
{
    // Cache the kind (type) of each virtual register, because this information is needed later...
    let mut kinds: HashMap<RegNum, Kind> = HashMap::new();
    for chunk in chunks.iter()
    {
        for (reg, kind) in chunk.cfg_def_kinds()
        {
            let prev = kinds.insert(reg, kind);

            // Assert that no virtual register is used as both pointer and value register.
            // This should not really happen, because that would be a codegen bug...
            debug_assert!(
                prev.is_none_or(|prev| prev.is_heap_ref() == kind.is_heap_ref()),
                "register {reg} is written as {prev:?} and {kind:?}"
            );
        }
    }

    // Map all NodeIDs from the graph back to a virtual register number...
    let mut spill_list = Vec::new();
    for id in spills
    {
        spill_list.extend(id.virt());
    }
    // ...and sort the spill_list so that it is stable and not dependent on the order in which it was colored
    spill_list.sort();

    // Now create a new slot in the frame layout for each (virtual) register
    // and store the newly created slot and the kind of the register.
    //
    // The decision to store the register contents in the pointer or in the value area of the frame is
    // made by FrameLayout::alloc
    let mut slots = HashMap::new();
    for reg in spill_list
    {
        let kind = kinds[&reg];
        slots.insert(reg, (layout.alloc(kind), kind));
    }

    // Fresh registers continue the counter of the function, so they never collide with its registers
    let fresh = || RegNum(regs.next());

    let mut temps = HashSet::new(); // temporary registers: DO NOT SPILL AGAIN

    // Buffer for the output chunks with added spill code
    let mut out = Vec::with_capacity(chunks.len() + 2 * slots.len());

    // Go through every instruction and:
    // * Check if it uses spilled registers
    // * Load the spilled spilled registers
    // * Apply the instruction
    // * Spill the written registers back to their slot
    for mut chunk in chunks.drain(..)
    {
        // Load every spilled register that this instruction reads
        let mut uses = chunk.cfg_use();
        uses.sort();
        uses.dedup(); // Load reads to the same register only once (imagine something like `x * x`)

        for reg in uses
        {
            // Check if this reg has an assigned spill slot on the stack?
            let Some(&(slot, kind)) = slots.get(&reg)
            else
            {
                continue;
            };

            let tmp = fresh(); // Get a new unused virtual register

            // Now change all reads of reg to reads of temp
            rename_uses(&mut chunk, reg, tmp);

            // insert an instruction that loads the spilled reg into temp
            // this will happen before the modified instruction is pushed into out
            // so that tmp contains the correct data
            out.push(IrChunk::SpillLoad {
                reg: typed(tmp, kind),
                slot,
            });
            temps.insert(tmp);
        }

        // Now write every spilled register, that this function writes back to its slot
        let mut stores = vec![];
        for reg in chunk.cfg_def()
        {
            let Some(&(slot, _)) = slots.get(&reg)
            else
            {
                continue;
            };

            let tmp = fresh();
            rename_def(&mut chunk, reg, tmp);
            stores.push(IrChunk::SpillStore {
                value: EnvEntry::Register(tmp.0),
                slot,
            });
            temps.insert(tmp);
        }

        out.push(chunk);
        out.extend(stores);
    }

    *chunks = out;
    temps
}


fn typed(reg: RegNum, kind: Kind) -> IrTypedReg<Kind>
{
    IrTypedReg {
        reg: IrReg::R(reg.0),
        kind,
    }
}


/// Replaces every read of `from` in `chunk` by `to`.
fn rename_uses(chunk: &mut IrChunk<EnvEntry, Kind>, from: RegNum, to: RegNum)
{
    let rename = |entry: &mut EnvEntry| {
        if matches!(entry, EnvEntry::Register(reg) if *reg == from.0)
        {
            *entry = EnvEntry::Register(to.0);
        }
    };

    match chunk
    {
        IrChunk::Bin { lhs, rhs, .. } =>
        {
            rename(lhs);
            rename(rhs);
        }

        IrChunk::Una { arg: val, .. }
        | IrChunk::Bind { val, .. }
        | IrChunk::Ret { val }
        | IrChunk::CondJump { val, .. }
        | IrChunk::MemAlloc { size: val, .. }
        | IrChunk::SpillStore { value: val, .. } => rename(val),

        IrChunk::Call { target, args, .. } =>
        {
            rename(target);
            args.iter_mut().for_each(rename);
        }

        IrChunk::MemRead { base, offset, .. } =>
        {
            rename(base);
            rename(offset);
        }

        IrChunk::MemWrite {
            value,
            base,
            offset,
        } =>
        {
            rename(value);
            rename(offset);

            if base.reg == IrReg::R(from.0)
            {
                base.reg = IrReg::R(to.0);
            }
        }

        // These dont read from a register:
        IrChunk::Func { .. }
        | IrChunk::Label { .. }
        | IrChunk::Jump { .. }
        | IrChunk::SpillLoad { .. }
        | IrChunk::Frame { .. } => (),
    }
}


/// Replaces the write of `from` in `chunk` by `to`.
fn rename_def(chunk: &mut IrChunk<EnvEntry, Kind>, from: RegNum, to: RegNum)
{
    let defs: &mut [IrTypedReg<Kind>] = match chunk
    {
        IrChunk::Func { args, .. } => args,

        IrChunk::Bin { reg, .. }
        | IrChunk::Una { reg, .. }
        | IrChunk::Bind { reg, .. }
        | IrChunk::Call { reg, .. }
        | IrChunk::MemAlloc { reg, .. }
        | IrChunk::MemRead { reg, .. }
        | IrChunk::SpillLoad { reg, .. } => std::slice::from_mut(reg),

        IrChunk::Ret { .. }
        | IrChunk::Label { .. }
        | IrChunk::Jump { .. }
        | IrChunk::CondJump { .. }
        | IrChunk::MemWrite { .. }
        | IrChunk::SpillStore { .. }
        | IrChunk::Frame { .. } => &mut [],
    };

    for def in defs
    {
        if def.reg == IrReg::R(from.0)
        {
            def.reg = IrReg::R(to.0);
        }
    }
}
