use crate::{
    annotator::{EnvEntry, Kind},
    config::Config,
    reg_util::RegCounter,
    spill::{
        IntfGraph,
        Liveness,
        RegClass,
        RegNum,
        arch::{Arch, RegFile},
        build_interference_graph,
        cfg::CfgRegs,
        convention::insert_convention_copies,
        intf_graph::{color, debug, precolor, register_classes},
        spill_code::{FrameLayout, insert_spill_code},
    },
};
use ir::IrChunk;
use std::collections::{HashMap, HashSet};


/// Determines the register colors and spills registers where needed.
///
/// First inserts the copies of the calling convention of `A`, then
/// colors the graph and inserts spill code until no register is spilled anymore
/// (Chaitin-Briggs). Returns the colored graph and the stack slots
/// used by the spill code.
///
/// Finally a `Frame` instruction with the stack slots is inserted right after the head (`IrChunk::Func`) of
/// the function.
///
/// `regs` is the register counter of the function, the spill code takes its fresh registers from it.
/// With `config.debug_graphs` the graph of every round is saved.
///
/// # Panics
///
/// Panics if an instruction needs more registers of a class at the same time than `A` has,
/// because then spilling can never succeed.
pub fn color_and_spill<A: Arch>(
    func_chunk: &mut Vec<IrChunk<EnvEntry, Kind>>,
    regs: &RegCounter,
    config: &Config,
) -> (IntfGraph, FrameLayout)
{
    let dbg_graph = |prefix: &str, chunks: &[IrChunk<EnvEntry, Kind>], graph: &IntfGraph| {
        if config.debug_graphs
        {
            debug::save_graph_as_dot::<A>(
                format!("{prefix}_{}", debug::get_fn_name_or(chunks, "UNKNOWN")),
                graph,
            )
            .expect("Failed to write debug graph");
        }
    };

    // Copy parameters, arguments, results and return values into registers pinned to the
    // machine registers of the calling convention (see `convention`)
    insert_convention_copies::<A>(func_chunk, regs);

    // check if this function can even be colored (A <= k)
    if let Err(msg) = check_allocatable::<A>(func_chunk)
    {
        panic!(
            "{} can not be register allocated: {msg}",
            debug::get_fn_name_or(func_chunk, "UNKNOWN")
        );
    }

    let mut pass = 0;
    let mut layout = FrameLayout::default();

    // Frische register des spill codes: unendliche spill kosten
    let mut no_spill = HashSet::new();

    loop
    {
        // Perform the liveness analysis
        let liveness = Liveness::new(func_chunk);

        // Built the interference graph based on the liveness analysis
        let mut graph = build_interference_graph::<A>(&liveness);

        // Now Precolor the graph based on the architecture A's calling conventions
        precolor::<A>(&mut graph, &liveness);
        dbg_graph(&format!("PRE_{pass}"), func_chunk, &graph);

        // Finally try and color the graph
        let spills = color::<A>(&mut graph, &no_spill);
        dbg_graph(&format!("COL_{pass}"), func_chunk, &graph);

        // Return the graph and insert the stackframe info if there are no spills
        if spills.is_empty()
        {
            assert!(
                matches!(&func_chunk[0], IrChunk::Func { .. }),
                "Somehow the first instruction of this FUNCTION-ir wasnt a function definition. This shouldnt be possible..."
            );
            func_chunk.insert(1, layout.to_chunk());
            return (graph, layout);
        }

        // Ein register des spill codes lebt nur über eine instruktion,
        // es erneut auszulagern würde nie terminieren
        debug_assert!(
            spills
                .iter()
                .filter_map(|s| s.virt())
                .all(|r| !no_spill.contains(&r)),
            "a register of the spill code was spilled again"
        );

        // If there are spills: Generate spill code and try again
        no_spill.extend(insert_spill_code(func_chunk, &spills, &mut layout, regs));
        pass += 1;
    }
}


/// Checks the bound `A <= k` for every register class: no instruction must need more registers
/// of a class at the same time than the class has colors.
pub fn check_allocatable<A: Arch>(chunks: &[IrChunk<EnvEntry, Kind>]) -> Result<(), String>
{
    let classes = register_classes::<A>(chunks);

    let colors = |class| {
        match class
        {
            RegClass::Gpr => <A::Gpr as RegFile>::COLORS,
            RegClass::Float => <A::Float as RegFile>::COLORS,
        }
    };

    // register count per class
    let count = |regs: Vec<RegNum>| {
        let mut per_class: HashMap<RegClass, HashSet<RegNum>> = HashMap::new();

        for reg in regs
        {
            if let Some(&class) = classes.get(&reg)
            {
                per_class.entry(class).or_default().insert(reg);
            }
        }

        per_class
    };

    for (n, chunk) in chunks.iter().enumerate()
    {
        for (what, regs) in [("reads", chunk.cfg_use()), ("writes", chunk.cfg_def())]
        {
            for (class, regs) in count(regs)
            {
                let k = colors(class);
                if regs.len() > k
                {
                    return Err(format!(
                        "instruction {n} {what} {} {class:?} registers, but there are only {k}",
                        regs.len()
                    ));
                }
            }
        }
    }

    Ok(())
}
