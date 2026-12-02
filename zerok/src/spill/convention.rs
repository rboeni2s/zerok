//! Copies for the calling convention
//!
//! The calling convention wants function parameters, call arguments, call results and return
//! values in specific machine registers. Forcing a virtual register into such a register for its
//! whole lifetime does not work: a parameter in `rdi` may be passed on as the second argument
//! (`rsi`) of a call, or two call results in `rax` may live at the same time.
//!
//! Instead these values are copied into fresh registers right before or after where the convention
//! would need them. The colors required by the calling convention are then pinned using
//! `NodeColor::Precolored` and then moved into the copy.
//!
//! ```text
//! Func f(R0, R1)          Func f(T0, T1)          ; Pre-colored: T0 -> rdi, T1 -> rsi
//!                         R0 = T0
//!                         R1 = T1
//!
//!                                                 ; Pre-colored:
//! R5 = Call g(R1, R0, 7)  T2 = R1                 ; T2 -> rdi
//!                         T3 = R0                 ; T3 -> rsi
//!                         T4 = 7                  ; T4 -> rdx
//!                         T5 = Call g(T2, T3, T4) ; T5 -> rax
//!                         R5 = T5
//!
//! Ret R9                  T6 = R9                 ; T6 -> rax
//!                         Ret T6
//! ```
//!
//! The copies are ordinary moves: if the coloring gives both sides the same color, they can be
//! removed by coalescing. If not, they keep being separate registers and colors.


use crate::{
    annotator::{EnvEntry, Kind},
    reg_util::RegCounter,
    spill::{
        Color,
        RegClass,
        RegNum,
        arch::{Arch, ParamLoc, RegFile},
        cfg::CfgRegs,
        reg_helper::GetRegR,
    },
};
use ir::{IrChunk, IrReg, IrTypedReg};
use std::collections::HashMap;


/// Inserts "copies" of the registers for which their color is decided by the calling convention
/// right before or after the instructions. This would allow for the value contained in a register
/// decided by the calling convention to move into the "copy" register which does not need to respect the calling convention
/// and could be any free register. This will improve the graph coloring.
pub fn insert_convention_copies<A: Arch>(
    chunks: &mut Vec<IrChunk<EnvEntry, Kind>>,
    regs: &RegCounter,
)
{
    // Cache the kind for every virtual register
    let kinds: HashMap<RegNum, Kind> = chunks.iter().flat_map(|c| c.cfg_def_kinds()).collect();

    // returns a new and unused virtual register
    let fresh = |kind: Kind| {
        IrTypedReg {
            reg: IrReg::R(regs.next()),
            kind,
        }
    };

    let mut out = Vec::with_capacity(chunks.len());

    // Now go over every function definition, function call and return instruction
    // and insert the copy registers. For function definitions this needs to happen right after the definition, all other
    // instruction this needs to happen right before the instruction.
    for mut chunk in chunks.drain(..)
    {
        match &mut chunk
        {
            // Func(T..) followed by R = T
            IrChunk::Func { args, .. } =>
            {
                let mut copies = vec![];

                for (i, _) in pinned_params::<A>(args.iter().map(|arg| A::class_of(arg.kind)))
                {
                    let tmp = fresh(args[i].kind);
                    copies.push(IrChunk::Bind {
                        val: register(tmp),
                        reg: args[i],
                    });
                    args[i] = tmp;
                }

                out.push(chunk);
                out.extend(copies);
            }

            // T = arg before the call, R = T after it
            IrChunk::Call { args, reg, .. } =>
            {
                let arg_kinds: Vec<Option<Kind>> =
                    args.iter().map(|arg| entry_kind(arg, &kinds)).collect();

                let classes = arg_kinds.iter().map(|kind| kind.and_then(A::class_of));
                for (i, _) in pinned_params::<A>(classes)
                {
                    let tmp = fresh(arg_kinds[i].expect("pinned arguments have a class"));
                    out.push(IrChunk::Bind {
                        val: args[i].clone(),
                        reg: tmp,
                    });
                    args[i] = register(tmp);
                }

                let mut copy = None;
                if needs_register::<A>(reg)
                {
                    let tmp = fresh(reg.kind);
                    copy = Some(IrChunk::Bind {
                        val: register(tmp),
                        reg: *reg,
                    });
                    *reg = tmp;
                }

                out.push(chunk);
                out.extend(copy);
            }

            // T = val; Ret T
            IrChunk::Ret { val } =>
            {
                if let Some(kind) = entry_kind(val, &kinds)
                    && A::class_of(kind).is_some()
                {
                    let tmp = fresh(kind);
                    out.push(IrChunk::Bind {
                        val: val.clone(),
                        reg: tmp,
                    });
                    *val = register(tmp);
                }

                out.push(chunk);
            }

            _ => out.push(chunk),
        }
    }

    *chunks = out;
}


/// Returns the pinned registers of `chunk` and their machine registers (class and color).
pub fn pinned_regs<A: Arch>(
    chunk: &IrChunk<EnvEntry, Kind>,
    classes: &HashMap<RegNum, RegClass>,
) -> Vec<(RegNum, RegClass, Color)>
{
    // Registers by their class, everything else (literals on the stack, ...) by its kind
    let class_of = |entry: &EnvEntry| {
        match entry.get_r_reg_of()
        {
            Some(r) => classes.get(&r).copied(),
            None => entry_kind(entry, &HashMap::new()).and_then(A::class_of),
        }
    };

    match chunk
    {
        IrChunk::Func { args, .. } =>
        {
            pinned_params::<A>(args.iter().map(|arg| A::class_of(arg.kind)))
                .into_iter()
                .filter_map(|(i, (class, color))| Some((args[i].get_r_reg_of()?, class, color)))
                .collect()
        }

        IrChunk::Call { args, reg, .. } =>
        {
            let mut pinned: Vec<_> = pinned_params::<A>(args.iter().map(class_of))
                .into_iter()
                .filter_map(|(i, (class, color))| Some((args[i].get_r_reg_of()?, class, color)))
                .collect();

            if let Some(r) = reg.get_r_reg_of()
                && let Some(class) = A::class_of(reg.kind)
                && let Some(color) = return_color::<A>(class)
            {
                pinned.push((r, class, color));
            }

            pinned
        }

        IrChunk::Ret { val } =>
        {
            val.get_r_reg_of()
                .zip(class_of(val))
                .and_then(|(r, class)| Some((r, class, return_color::<A>(class)?)))
                .into_iter()
                .collect()
        }

        _ => vec![],
    }
}


/// The positions of all parameters with a class (`None` = needs no register), that are passed in a
/// register, together with that register (class and color).
///
/// Parameters without a class do not count for the positions.
fn pinned_params<A: Arch>(
    classes: impl IntoIterator<Item = Option<RegClass>>,
) -> Vec<(usize, (RegClass, Color))>
{
    let with_class: Vec<(usize, RegClass)> = classes
        .into_iter()
        .enumerate()
        .filter_map(|(i, class)| Some((i, class?)))
        .collect();

    let locations = A::param_loc(&with_class.iter().map(|&(_, c)| c).collect::<Vec<_>>());

    with_class
        .into_iter()
        .zip(locations)
        .filter_map(|((i, _), loc)| {
            match loc
            {
                ParamLoc::Reg { class, color } => Some((i, (class, color))),
                ParamLoc::Stack(_) => None,
            }
        })
        .collect()
}


/// The color of the return register of `class` on `A`
pub fn return_color<A: Arch>(class: RegClass) -> Option<Color>
{
    fn of<F: RegFile>() -> Option<Color>
    {
        F::color_of(F::RETURN)
    }

    match class
    {
        RegClass::Gpr => of::<A::Gpr>(),
        RegClass::Float => of::<A::Float>(),
    }
}


/// Whether a written register (e.g. the result of a call) lives in a machine register on `A`
fn needs_register<A: Arch>(reg: &IrTypedReg<Kind>) -> bool
{
    matches!(reg.reg, IrReg::R(_)) && A::class_of(reg.kind).is_some()
}


/// The kind of an operand, `None` if it is unknown (a register that is never written).
///
/// The NASM emitter uses it too, so both agree on the positions of the call arguments
pub fn entry_kind(entry: &EnvEntry, kinds: &HashMap<RegNum, Kind>) -> Option<Kind>
{
    match entry
    {
        EnvEntry::Register(reg) => kinds.get(&RegNum(*reg)).copied(),
        EnvEntry::Atom(atom) => Some(Kind::of_atom(atom, None)),

        // Adressen von funktionen und labels
        EnvEntry::Label(_) => Some(Kind::Intern),

        // TODO: Der kind eines globalen registers steht nicht im operanden.
        // Bisher halten globals nur interne daten (runtime data), sind also adressen
        EnvEntry::Global(_) => Some(Kind::Intern),
    }
}


fn register(reg: IrTypedReg<Kind>) -> EnvEntry
{
    match reg.reg
    {
        IrReg::R(r) => EnvEntry::Register(r),
        IrReg::G(g) => EnvEntry::Global(g),
    }
}
