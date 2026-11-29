use super::graph_setup::*;
use crate::spill::{
    Color,
    Liveness,
    RegNum,
    arch::{Arch, RegFile},
    cfg::CfgRegs,
    convention::pinned_regs,
    intf_graph::register_classes,
};
use ir::IrChunk;


/// Pre-colors the graph.
pub fn precolor<A: Arch>(graph: &mut IntfGraph, liveness: &Liveness)
{
    let chunks = liveness.chunks();
    let classes = register_classes::<A>(chunks);

    // registersätze für float und gpr register einfügen
    insert_phys::<A, GprNode>(graph);
    insert_phys::<A, FloatNode>(graph); // Architekturen ohne zb separate float register machen hier nix, da N=0...

    for (n, chunk) in chunks.iter().enumerate()
    {
        // Pin the registers of the calling convention to their machine registers
        for (reg, class, color) in pinned_regs::<A>(chunk, &classes)
        {
            pin(graph, reg, class, color);
        }

        // Machine registers this instruction overwrites besides its result:
        // the caller saved registers of a call and the clobbers of the architecture (e.g. a division)
        let is_call = matches!(chunk, IrChunk::Call { .. });
        let clobbers = A::clobbers(chunk);

        if !is_call && clobbers.is_empty()
        {
            continue;
        }

        // Every register that is still live after the instruction can therefore not be colored in
        // a clobbered register...
        let defs = chunk.cfg_def();
        for &x in liveness.live_out[n].iter().filter(|x| !defs.contains(x))
        {
            let Some(&class) = classes.get(&x)
            else
            {
                continue;
            };

            let mut colors: Vec<Color> = clobbers
                .iter()
                .filter(|&&(c, _)| c == class)
                .map(|&(_, color)| color)
                .collect();

            if is_call
            {
                colors.extend(caller_saved_colors::<A>(class));
            }

            // Create a interferes edge between the (live) register and all of the clobbered
            // physical registers to prevent it being colored in one of their colors
            for color in colors
            {
                graph
                    .any_link(NodeId::Virt(x), IntfEdge::Interferes)
                    .add(&NodeId::Phys(class, color));
            }
        }
    }

    debug_assert_pins_consistent(graph);
}


/// Precolors the virtual register `reg` of class `class` with `color`
fn pin(graph: &mut IntfGraph, reg: RegNum, class: RegClass, color: Color)
{
    fn set<N: IntfNode>(graph: &mut IntfGraph, reg: RegNum, color: Color)
    {
        let Some(node) = graph.get_mut::<N>(NodeId::Virt(reg))
        else
        {
            return;
        };

        // A register at two pinned positions is not a copy of `insert_convention_copies`
        debug_assert!(
            node.color().color().is_none_or(|c| c == color),
            "{reg} is pinned to {:?} and {color:?}, are the copies of the calling convention missing?",
            node.color()
        );

        node.set_color(NodeColor::Precolored(color));
    }

    match class
    {
        RegClass::Gpr => set::<GprNode>(graph, reg, color),
        RegClass::Float => set::<FloatNode>(graph, reg, color),
    }
}


/// Two interfering registers precolored with the same color can never be colored.
/// For the copies of the calling convention this can not happen, they only live across one instruction.
fn debug_assert_pins_consistent(graph: &IntfGraph)
{
    fn check<N: IntfNode>(graph: &IntfGraph)
    {
        for node in graph.variants::<N>()
        {
            let NodeColor::Precolored(color) = node.color()
            else
            {
                continue;
            };

            for other in neighbours::<N>(graph, node.id(), IntfEdge::Interferes)
            {
                debug_assert!(
                    graph
                        .get::<N>(other)
                        .is_none_or(|o| o.color() != NodeColor::Precolored(color)),
                    "{:?} and {other:?} interfere, but are both pinned to {color:?}",
                    node.id()
                );
            }
        }
    }

    if cfg!(debug_assertions)
    {
        check::<GprNode>(graph);
        check::<FloatNode>(graph);
    }
}


/// inserts a node for every physical register in the regfile into the graph
fn insert_phys<A: Arch, N: IntfNode>(graph: &mut IntfGraph)
{
    for c in 0..<N::File<A> as RegFile>::COLORS
    {
        graph.insert(N::phys(Color(c)));
    }
}


/// The colors of all caller saved registers of `class` on `A`
fn caller_saved_colors<A: Arch>(class: RegClass) -> Vec<Color>
{
    fn of<F: RegFile>() -> Vec<Color>
    {
        F::CALLER_SAVED
            .iter()
            .filter_map(|&reg| F::color_of(reg))
            .collect()
    }

    match class
    {
        RegClass::Gpr => of::<A::Gpr>(),
        RegClass::Float => of::<A::Float>(),
    }
}
