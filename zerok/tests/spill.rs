//! Tests of the register allocation: liveness and interference graph

use ir::{IrChunk, IrOp, IrReg, IrTypedReg};
use std::collections::{BTreeSet, HashMap};
use zerok::annotator::{EnvEntry, Kind};
use zerok::parser::atom::Atom;
use zerok::spill::arch::target::{SysV64, SysV64Gpr, SysV64Xmm};
use zerok::spill::arch::{Arch, EmptyFile, ParamLoc, RegFile};
use zerok::spill::cfg::{CfgRegs, cfg_successors, split_functions};
use zerok::spill::convention::insert_convention_copies;
use zerok::spill::intf_graph::{precolor, register_classes};
use zerok::spill::reg_helper::counter_after;
use zerok::spill::{
    CmdIdx,
    Color,
    FloatNode,
    GprNode,
    IntfEdge,
    IntfEntries,
    IntfGraph,
    IntfNode,
    Liveness,
    NodeColor,
    NodeId,
    RegClass,
    RegNum,
    build_interference_graph,
    neighbours,
};


fn r(reg: usize) -> EnvEntry
{
    EnvEntry::Register(reg)
}

fn tr(reg: usize) -> IrTypedReg<Kind>
{
    trk(reg, Kind::I64)
}

fn trk(reg: usize, kind: Kind) -> IrTypedReg<Kind>
{
    IrTypedReg {
        reg: IrReg::R(reg),
        kind,
    }
}

/// Die nummer eines geschriebenen R registers
trait GetR
{
    fn get_r(&self) -> usize;
}

impl GetR for IrTypedReg<Kind>
{
    fn get_r(&self) -> usize
    {
        match self.reg
        {
            IrReg::R(reg) => reg,
            IrReg::G(_) => panic!("{self:?} is not an R register"),
        }
    }
}

fn set(regs: &[usize]) -> BTreeSet<RegNum>
{
    regs.iter().copied().map(RegNum).collect()
}

fn regs(regs: &[usize]) -> Vec<RegNum>
{
    regs.iter().copied().map(RegNum).collect()
}

/// f(R1): R2 = 0; while R2 < R1 { R2 = R2 + 1 }; return R2
fn loop_chunks() -> Vec<IrChunk<EnvEntry, Kind>>
{
    vec![
        /* 0 */
        IrChunk::Func {
            name: "f".into(),
            args: vec![tr(1)],
        },
        /* 1 */
        IrChunk::Bind {
            val: EnvEntry::Atom(Atom::Int(0)),
            reg: tr(2),
        },
        /* 2 */ IrChunk::Label {
            name: "L_loop".into(),
        },
        /* 3 */
        IrChunk::Bin {
            op: IrOp::Lt,
            lhs: r(2),
            rhs: r(1),
            reg: tr(3),
        },
        /* 4 */
        IrChunk::Una {
            op: IrOp::Not,
            arg: r(3),
            reg: tr(4),
        },
        /* 5 */
        IrChunk::CondJump {
            val: r(4),
            name: "L_end".into(),
        },
        /* 6 */
        IrChunk::Bin {
            op: IrOp::Add,
            lhs: r(2),
            rhs: EnvEntry::Atom(Atom::Int(1)),
            reg: tr(2),
        },
        /* 7 */ IrChunk::Jump {
            name: "L_loop".into(),
        },
        /* 8 */ IrChunk::Label {
            name: "L_end".into(),
        },
        /* 9 */ IrChunk::Ret { val: r(2) },
    ]
}

/// Der schlüssel des virtuellen registers `reg`
fn v(reg: usize) -> NodeId
{
    NodeId::Virt(RegNum(reg))
}

/// Die virtuellen register von `ids`, bricht ab, wenn ein maschinenregister dabei ist
fn virt(ids: impl IntoIterator<Item = NodeId>) -> BTreeSet<RegNum>
{
    ids.into_iter()
        .map(|id| id.virt().expect("only virtual registers expected"))
        .collect()
}

fn interferes(graph: &IntfGraph, reg: usize) -> BTreeSet<RegNum>
{
    virt(neighbours::<GprNode>(graph, v(reg), IntfEdge::Interferes))
}

fn move_partners(graph: &IntfGraph, reg: usize) -> BTreeSet<RegNum>
{
    virt(neighbours::<GprNode>(graph, v(reg), IntfEdge::Move))
}

fn nodes<N: IntfNode>(graph: &IntfGraph) -> BTreeSet<RegNum>
{
    virt(graph.variants::<N>().map(|n| n.id()))
}

fn graph_of(chunks: &[IrChunk<EnvEntry, Kind>]) -> IntfGraph
{
    build_interference_graph::<SysV64>(&Liveness::new(chunks))
}


#[test]
fn cfg_use_def()
{
    let bin = IrChunk::Bin {
        op: IrOp::Add,
        lhs: r(1),
        rhs: EnvEntry::Atom(Atom::Int(1)),
        reg: tr(2),
    };
    assert_eq!(bin.cfg_use(), regs(&[1]));
    assert_eq!(bin.cfg_def(), regs(&[2]));
    assert_eq!(bin.cfg_def_kinds(), vec![(RegNum(2), Kind::I64)]);

    // `base` ist ein `IrTypedReg`, wird aber nur gelesen
    let write = IrChunk::MemWrite {
        value: r(1),
        base: tr(2),
        offset: r(3),
    };
    let mut uses = write.cfg_use();
    uses.sort();
    assert_eq!(uses, regs(&[1, 2, 3]));
    assert!(write.cfg_def().is_empty());

    // Parameter werden am funktionseingang geschrieben
    let func = IrChunk::<EnvEntry, Kind>::Func {
        name: "f".into(),
        args: vec![tr(1), trk(2, Kind::F64)],
    };
    assert!(func.cfg_use().is_empty());
    assert_eq!(
        func.cfg_def_kinds(),
        vec![(RegNum(1), Kind::I64), (RegNum(2), Kind::F64)]
    );
}


#[test]
fn cfg_successors_loop()
{
    assert_eq!(
        cfg_successors(&loop_chunks()),
        [
            vec![1],
            vec![2],
            vec![3],
            vec![4],
            vec![5],
            vec![8, 6],
            vec![7],
            vec![2],
            vec![9],
            vec![]
        ]
        .map(|succ| succ.into_iter().map(CmdIdx).collect::<Vec<_>>())
    );
}


#[test]
fn liveness_loop()
{
    let chunks = loop_chunks();
    let live = Liveness::new(&chunks);

    let expected_in = [
        set(&[]),
        set(&[1]),
        set(&[1, 2]),
        set(&[1, 2]),
        set(&[1, 2, 3]),
        set(&[1, 2, 4]),
        set(&[1, 2]),
        set(&[1, 2]),
        set(&[2]),
        set(&[2]),
    ];

    let expected_out = [
        set(&[1]),
        set(&[1, 2]),
        set(&[1, 2]),
        set(&[1, 2, 3]),
        set(&[1, 2, 4]),
        set(&[1, 2]),
        set(&[1, 2]),
        set(&[1, 2]),
        set(&[2]),
        set(&[]),
    ];

    assert_eq!(live.live_in, expected_in);
    assert_eq!(live.live_out, expected_out);
}


#[test]
fn register_classes_by_kind()
{
    let chunks = vec![
        IrChunk::Func {
            name: "f".into(),
            args: vec![trk(1, Kind::I64), trk(2, Kind::F32)],
        },
        IrChunk::Bin {
            op: IrOp::Lt,
            lhs: r(1),
            rhs: r(1),
            reg: trk(3, Kind::Bool),
        },
        IrChunk::Bin {
            op: IrOp::Mul,
            lhs: r(2),
            rhs: r(2),
            reg: trk(4, Kind::F64),
        },
        IrChunk::Ret { val: r(3) },
    ];

    assert_eq!(
        register_classes::<SysV64>(&chunks),
        HashMap::from([
            (RegNum(1), RegClass::Gpr),
            (RegNum(2), RegClass::Float),
            (RegNum(3), RegClass::Gpr),
            (RegNum(4), RegClass::Float),
        ])
    );
}


#[test]
fn interference_loop()
{
    let chunks = loop_chunks();

    let graph = graph_of(&chunks);

    assert_eq!(graph.iter().count(), 4);
    assert_eq!(interferes(&graph, 1), set(&[2, 3, 4]));
    assert_eq!(interferes(&graph, 2), set(&[1, 3, 4]));
    // R3 und R4 leben nie gleichzeitig und dürfen sich ein register teilen
    assert_eq!(interferes(&graph, 3), set(&[1, 2]));
    assert_eq!(interferes(&graph, 4), set(&[1, 2]));

    // `R2 = 0` bindet ein literal, das ist kein move zwischen registern
    assert!((1..=4).all(|reg| move_partners(&graph, reg).is_empty()));
}


/// f(R1): R2 = R1; return R1 + R2
#[test]
fn interference_move_exception()
{
    let chunks = vec![
        IrChunk::Func {
            name: "f".into(),
            args: vec![tr(1)],
        },
        IrChunk::Bind {
            val: r(1),
            reg: tr(2),
        },
        IrChunk::Bin {
            op: IrOp::Add,
            lhs: r(1),
            rhs: r(2),
            reg: tr(3),
        },
        IrChunk::Ret { val: r(3) },
    ];

    let graph = graph_of(&chunks);

    // R1 und R2 sind gleichzeitig live, aber durch den move ohne interferenz-kante
    assert!(interferes(&graph, 1).is_empty());
    assert!(interferes(&graph, 2).is_empty());
    assert!(interferes(&graph, 3).is_empty());

    // Stattdessen sind sie über eine move-kante verbunden
    assert_eq!(move_partners(&graph, 1), set(&[2]));
    assert_eq!(move_partners(&graph, 2), set(&[1]));
    assert!(move_partners(&graph, 3).is_empty());
}


/// f(R1): R2 = R1; R1 = R1 + 1; return R1 + R2
/// -- R1 wird überschrieben, während die kopie R2 noch lebt
#[test]
fn interference_constrained_move()
{
    let chunks = vec![
        IrChunk::Func {
            name: "f".into(),
            args: vec![tr(1)],
        },
        IrChunk::Bind {
            val: r(1),
            reg: tr(2),
        },
        IrChunk::Bin {
            op: IrOp::Add,
            lhs: r(1),
            rhs: EnvEntry::Atom(Atom::Int(1)),
            reg: tr(1),
        },
        IrChunk::Bin {
            op: IrOp::Add,
            lhs: r(1),
            rhs: r(2),
            reg: tr(3),
        },
        IrChunk::Ret { val: r(3) },
    ];

    let graph = graph_of(&chunks);

    // Beide kanten: der move bleibt bekannt, darf aber nicht verschmolzen werden
    assert_eq!(interferes(&graph, 1), set(&[2]));
    assert_eq!(move_partners(&graph, 1), set(&[2]));
}


/// f(R1, R2): return 0 -- unbenutzte parameter interferieren trotzdem
#[test]
fn interference_params()
{
    let chunks = vec![
        IrChunk::Func {
            name: "f".into(),
            args: vec![tr(1), tr(2)],
        },
        IrChunk::Ret {
            val: EnvEntry::Atom(Atom::Int(0)),
        },
    ];

    let graph = graph_of(&chunks);

    assert_eq!(interferes(&graph, 1), set(&[2]));
    assert_eq!(interferes(&graph, 2), set(&[1]));
}


/// f(R1: i64, R2: f64): R3 = R1 + R1; R4 = R2 * R2; return g(R3, R4, R2)
/// -- int und float register leben gleichzeitig, interferieren aber nie miteinander
#[test]
fn interference_classes()
{
    let chunks = vec![
        IrChunk::Func {
            name: "f".into(),
            args: vec![trk(1, Kind::I64), trk(2, Kind::F64)],
        },
        IrChunk::Bin {
            op: IrOp::Add,
            lhs: r(1),
            rhs: r(1),
            reg: trk(3, Kind::I64),
        },
        IrChunk::Bin {
            op: IrOp::Mul,
            lhs: r(2),
            rhs: r(2),
            reg: trk(4, Kind::F64),
        },
        IrChunk::Call {
            target: EnvEntry::Label("g".into()),
            args: vec![r(3), r(4), r(2)],
            reg: trk(5, Kind::I64),
        },
        IrChunk::Ret { val: r(5) },
    ];

    let graph = graph_of(&chunks);

    assert_eq!(nodes::<GprNode>(&graph), set(&[1, 3, 5]));
    assert_eq!(nodes::<FloatNode>(&graph), set(&[2, 4]));

    // Die float register R2 und R4 leben gleichzeitig und interferieren
    let float_neighbours = |reg| {
        virt(neighbours::<FloatNode>(
            &graph,
            v(reg),
            IntfEdge::Interferes,
        ))
    };
    assert_eq!(float_neighbours(2), set(&[4]));
    assert_eq!(float_neighbours(4), set(&[2]));

    // Zwischen den klassen gibt es keine kanten, obwohl z.b. R2 und R3 gleichzeitig leben
    for reg in (1..=5).map(v)
    {
        assert!(
            graph
                .any_link(reg, IntfEdge::Interferes)
                .blinks(&graph)
                .all(|n| {
                    matches!(
                        (graph.get_entry(reg).unwrap(), n),
                        (IntfEntries::GprNode(_), IntfEntries::GprNode(_))
                            | (IntfEntries::FloatNode(_), IntfEntries::FloatNode(_))
                    )
                })
        );
    }
}


/// Nach dem aufbau ist jeder knoten ungefärbt, die farbe lässt sich am knoten setzen
#[test]
fn interference_node_color()
{
    let chunks = vec![
        IrChunk::Func {
            name: "f".into(),
            args: vec![trk(1, Kind::I64), trk(2, Kind::F64)],
        },
        IrChunk::Ret { val: r(1) },
    ];

    let mut graph = graph_of(&chunks);

    assert_eq!(
        graph.get::<GprNode>(v(1)).unwrap().color(),
        NodeColor::Uncolored
    );
    assert_eq!(
        graph.get::<FloatNode>(v(2)).unwrap().color(),
        NodeColor::Uncolored
    );

    graph
        .get_mut::<GprNode>(v(1))
        .unwrap()
        .set_color(NodeColor::Colored(Color(3)));
    graph
        .get_mut::<FloatNode>(v(2))
        .unwrap()
        .set_color(NodeColor::Precolored(Color(0)));

    assert_eq!(
        graph.get::<GprNode>(v(1)).unwrap().color().color(),
        Some(Color(3))
    );
    assert_eq!(
        graph.get::<FloatNode>(v(2)).unwrap().color().color(),
        Some(Color(0))
    );

    // Der knotentyp muss zur klasse passen
    assert!(graph.get::<FloatNode>(v(1)).is_none());
}


#[test]
fn split_functions_at_func()
{
    let chunks = vec![
        IrChunk::Func {
            name: "f".into(),
            args: vec![tr(256)],
        },
        IrChunk::Ret { val: r(256) },
        IrChunk::Func {
            name: "g".into(),
            args: vec![trk(256, Kind::F64)],
        },
        IrChunk::Bin {
            op: IrOp::Mul,
            lhs: r(256),
            rhs: r(256),
            reg: trk(257, Kind::F64),
        },
        IrChunk::Ret { val: r(257) },
    ];

    let funcs: Vec<_> = split_functions(chunks.clone()).collect();

    assert_eq!(funcs.len(), 2);
    assert_eq!(funcs[0], &chunks[0..2]);
    assert_eq!(funcs[1], &chunks[2..5]);

    // R256 ist in f ein int, in g ein float: pro funktion analysiert gibt es keinen konflikt
    let f = build_interference_graph::<SysV64>(&Liveness::new(&funcs[0]));
    let g = build_interference_graph::<SysV64>(&Liveness::new(&funcs[1]));
    assert_eq!(nodes::<GprNode>(&f), set(&[256]));
    assert_eq!(nodes::<FloatNode>(&g), set(&[256, 257]));
}


/// Wie `wenn i > 0 { pos = pos + 2; }` im qsort beispiel: der körper hat den wert none,
/// sein wertregister R3 wird nie geschrieben, aber in das ergebnisregister R4 gebunden
#[test]
fn interference_ignores_none_registers()
{
    let chunks = vec![
        IrChunk::Func {
            name: "f".into(),
            args: vec![tr(1)],
        },
        IrChunk::Bin {
            op: IrOp::Add,
            lhs: r(1),
            rhs: EnvEntry::Atom(Atom::Int(2)),
            reg: tr(2),
        },
        IrChunk::Bind {
            val: r(3),
            reg: trk(4, Kind::None),
        },
        IrChunk::Ret { val: r(2) },
    ];

    let classes = register_classes::<SysV64>(&chunks);
    assert_eq!(classes.get(&RegNum(3)), None);
    assert_eq!(classes.get(&RegNum(4)), None);

    let graph = graph_of(&chunks);

    // Nur R1 und R2 brauchen ein register
    assert_eq!(nodes::<GprNode>(&graph), set(&[1, 2]));
    assert!(graph.get_entry(v(3)).is_none());
    assert!(graph.get_entry(v(4)).is_none());
}


/// Eine soft-float architektur: floats liegen in den allgemeinen registern,
/// eigene float register gibt es nicht
struct SoftFloat;

impl Arch for SoftFloat
{
    type Gpr = SysV64Gpr;
    type Float = EmptyFile;

    fn class_of(kind: Kind) -> Option<RegClass>
    {
        match kind
        {
            Kind::None => None,
            _ => Some(RegClass::Gpr),
        }
    }

    fn param_loc(_params: &[RegClass]) -> Vec<ParamLoc>
    {
        unimplemented!("not needed for the graph")
    }
}


/// f(R1: i64, R2: f64): return g(R1, R2)
/// -- auf soft-float landen floats in der gpr-datei und interferieren mit den ints
#[test]
fn interference_classes_by_arch()
{
    let chunks = vec![
        IrChunk::Func {
            name: "f".into(),
            args: vec![trk(1, Kind::I64), trk(2, Kind::F64)],
        },
        IrChunk::Call {
            target: EnvEntry::Label("g".into()),
            args: vec![r(1), r(2)],
            reg: trk(3, Kind::I64),
        },
        IrChunk::Ret { val: r(3) },
    ];

    let liveness = Liveness::new(&chunks);

    // x86-64: getrennte dateien, keine kante zwischen R1 und R2
    let sysv = build_interference_graph::<SysV64>(&liveness);
    assert_eq!(nodes::<GprNode>(&sysv), set(&[1, 3]));
    assert_eq!(nodes::<FloatNode>(&sysv), set(&[2]));
    assert!(interferes(&sysv, 1).is_empty());

    // Soft-float: alles in einer datei, R1 und R2 leben gleichzeitig und interferieren
    assert_eq!(
        register_classes::<SoftFloat>(&chunks),
        HashMap::from([
            (RegNum(1), RegClass::Gpr),
            (RegNum(2), RegClass::Gpr),
            (RegNum(3), RegClass::Gpr),
        ])
    );

    let soft = build_interference_graph::<SoftFloat>(&liveness);
    assert_eq!(nodes::<GprNode>(&soft), set(&[1, 2, 3]));
    assert!(nodes::<FloatNode>(&soft).is_empty());
    assert_eq!(interferes(&soft, 1), set(&[2]));
    assert_eq!(interferes(&soft, 2), set(&[1]));
}


/// Maschinenregister haben eigene schlüssel: sie kollidieren weder mit virtuellen registern
/// noch mit maschinenregistern anderer klassen, die dieselbe farbe haben
#[test]
fn phys_nodes()
{
    let mut graph = IntfGraph::default();

    graph.insert(GprNode::new(RegNum(0)));
    graph.insert(GprNode::phys(Color(0)));
    graph.insert(FloatNode::phys(Color(0)));

    // Drei verschiedene knoten, obwohl überall die 0 drin steckt
    assert_eq!(graph.iter().count(), 3);

    let rax = graph
        .get::<GprNode>(NodeId::Phys(RegClass::Gpr, Color(0)))
        .unwrap();
    let xmm0 = graph
        .get::<FloatNode>(NodeId::Phys(RegClass::Float, Color(0)))
        .unwrap();

    // Ein maschinenregister ist mit seiner eigenen farbe vorgefärbt
    assert_eq!(rax.color(), NodeColor::Precolored(Color(0)));
    assert_eq!(xmm0.color(), NodeColor::Precolored(Color(0)));

    // Die klasse im schlüssel ist immer die des knotentyps
    assert_eq!(rax.id(), NodeId::Phys(GprNode::CLASS, Color(0)));
    assert_eq!(xmm0.id(), NodeId::Phys(FloatNode::CLASS, Color(0)));
    assert_eq!(rax.id().virt(), None);

    // Das virtuelle register R0 ist ein eigener, ungefärbter knoten
    let r0 = graph.get::<GprNode>(v(0)).unwrap();
    assert_eq!(r0.color(), NodeColor::Uncolored);
    assert_eq!(r0.id().virt(), Some(RegNum(0)));
    assert_eq!(NodeId::from(RegNum(0)), v(0));
}


// --- Vorfärbung ---


/// `chunks` mit den kopien der aufrufkonvention (SysV64), frische register hinter dem höchsten
fn lowered(mut chunks: Vec<IrChunk<EnvEntry, Kind>>) -> Vec<IrChunk<EnvEntry, Kind>>
{
    let regs = counter_after(&chunks);
    insert_convention_copies::<SysV64>(&mut chunks, &regs);
    chunks
}

/// Interferenzgraph von `chunks` inklusive vorfärbung (SysV64)
fn precolored_graph_of(chunks: &[IrChunk<EnvEntry, Kind>]) -> IntfGraph
{
    let liveness = Liveness::new(chunks);
    let mut graph = build_interference_graph::<SysV64>(&liveness);
    precolor::<SysV64>(&mut graph, &liveness);
    graph
}

fn gpr(reg: SysV64Gpr) -> NodeId
{
    NodeId::Phys(RegClass::Gpr, SysV64Gpr::color_of(reg).unwrap())
}

/// Alle maschinenregister, mit denen `reg` über eine kante vom typ `edge` verbunden ist
fn phys_partners<N: IntfNode>(graph: &IntfGraph, reg: usize, edge: IntfEdge) -> BTreeSet<NodeId>
{
    neighbours::<N>(graph, v(reg), edge)
        .filter(|id| id.virt().is_none())
        .collect()
}

/// Die farbe des virtuellen registers `reg` der klasse `N`
fn color_of<N: IntfNode>(graph: &IntfGraph, reg: usize) -> NodeColor
{
    graph.get::<N>(v(reg)).unwrap().color()
}

fn pinned_gpr(reg: SysV64Gpr) -> NodeColor
{
    NodeColor::Precolored(SysV64Gpr::color_of(reg).unwrap())
}

fn pinned_xmm(reg: SysV64Xmm) -> NodeColor
{
    NodeColor::Precolored(SysV64Xmm::color_of(reg).unwrap())
}


/// Jede verwendbare farbe jeder klasse bekommt genau einen, mit sich selbst vorgefärbten knoten
#[test]
fn precolor_phys_nodes()
{
    let chunks = vec![IrChunk::Func {
        name: "f".into(),
        args: vec![],
    }];

    let graph = precolored_graph_of(&chunks);

    for c in 0..SysV64Gpr::COLORS
    {
        let node = graph
            .get::<GprNode>(NodeId::Phys(RegClass::Gpr, Color(c)))
            .unwrap();
        assert_eq!(node.color(), NodeColor::Precolored(Color(c)));
    }

    for c in 0..SysV64Xmm::COLORS
    {
        let node = graph
            .get::<FloatNode>(NodeId::Phys(RegClass::Float, Color(c)))
            .unwrap();
        assert_eq!(node.color(), NodeColor::Precolored(Color(c)));
    }

    assert_eq!(graph.iter().count(), SysV64Gpr::COLORS + SysV64Xmm::COLORS);
}


/// f(R1: i64, R2: f64, R3: i64, R4..R9: i64)
/// -- gpr und float zählen getrennt, ab dem 7. gpr parameter geht es auf den stack
#[test]
fn convention_func_params()
{
    let mut args = vec![trk(1, Kind::I64), trk(2, Kind::F64), trk(3, Kind::I64)];
    args.extend((4..=9).map(tr));

    let chunks = lowered(vec![
        IrChunk::Func {
            name: "f".into(),
            args,
        },
        IrChunk::Label { name: "L".into() },
    ]);

    // Register parameter werden durch frische register ersetzt (ab 256, siehe `RegCounter`) und danach kopiert,
    // stack parameter bleiben wie sie sind
    let mut args = vec![
        trk(256, Kind::I64),
        trk(257, Kind::F64),
        trk(258, Kind::I64),
    ];
    args.extend((259..=262).map(tr));
    args.extend([tr(8), tr(9)]);

    let mut expected = vec![IrChunk::Func {
        name: "f".into(),
        args,
    }];
    expected.push(IrChunk::Bind {
        val: r(256),
        reg: tr(1),
    });
    expected.push(IrChunk::Bind {
        val: r(257),
        reg: trk(2, Kind::F64),
    });
    expected.extend((258..=262).map(|t| {
        IrChunk::Bind {
            val: r(t),
            reg: tr(t - 255),
        }
    }));
    expected.push(IrChunk::Label { name: "L".into() });

    assert_eq!(chunks, expected);

    let graph = precolored_graph_of(&chunks);

    assert_eq!(color_of::<GprNode>(&graph, 256), pinned_gpr(SysV64Gpr::Rdi));
    assert_eq!(
        color_of::<FloatNode>(&graph, 257),
        pinned_xmm(SysV64Xmm::Xmm0)
    );
    assert_eq!(color_of::<GprNode>(&graph, 258), pinned_gpr(SysV64Gpr::Rsi));
    assert_eq!(color_of::<GprNode>(&graph, 262), pinned_gpr(SysV64Gpr::R9));

    // Die eigentlichen parameter und die stack parameter werden frei gefärbt
    for reg in [1, 3, 7, 8, 9]
    {
        assert_eq!(color_of::<GprNode>(&graph, reg), NodeColor::Uncolored);
    }

    // Die kopie wird zur move kante, es gibt keine hinweise direkt an die maschinenregister mehr
    assert_eq!(move_partners(&graph, 1), set(&[256]));
    assert!(phys_partners::<GprNode>(&graph, 1, IntfEdge::Move).is_empty());
}


/// f(R1): R2 = g(R1); R3 = R1 + R2; return R3
/// -- R1 lebt über den call und darf in keinem caller-saved register liegen
#[test]
fn convention_call()
{
    let chunks = lowered(vec![
        IrChunk::Func {
            name: "f".into(),
            args: vec![tr(1)],
        },
        IrChunk::Call {
            target: EnvEntry::Label("g".into()),
            args: vec![r(1)],
            reg: tr(2),
        },
        IrChunk::Bin {
            op: IrOp::Add,
            lhs: r(1),
            rhs: r(2),
            reg: tr(3),
        },
        IrChunk::Ret { val: r(3) },
    ]);

    let expected = vec![
        IrChunk::Func {
            name: "f".into(),
            args: vec![tr(256)],
        },
        IrChunk::Bind {
            val: r(256),
            reg: tr(1),
        },
        IrChunk::Bind {
            val: r(1),
            reg: tr(257),
        },
        IrChunk::Call {
            target: EnvEntry::Label("g".into()),
            args: vec![r(257)],
            reg: tr(258),
        },
        IrChunk::Bind {
            val: r(258),
            reg: tr(2),
        },
        IrChunk::Bin {
            op: IrOp::Add,
            lhs: r(1),
            rhs: r(2),
            reg: tr(3),
        },
        IrChunk::Bind {
            val: r(3),
            reg: tr(259),
        },
        IrChunk::Ret { val: r(259) },
    ];
    assert_eq!(chunks, expected);

    let graph = precolored_graph_of(&chunks);

    // Clobber: R1 interferiert mit allen caller-saved und mit keinem callee-saved register
    let caller_saved = SysV64Gpr::CALLER_SAVED
        .iter()
        .map(|&reg| gpr(reg))
        .collect();
    assert_eq!(
        phys_partners::<GprNode>(&graph, 1, IntfEdge::Interferes),
        caller_saved
    );

    // Das ergebnis wird vom call selbst geschrieben, lebt also nicht über ihn hinweg
    assert!(phys_partners::<GprNode>(&graph, 258, IntfEdge::Interferes).is_empty());

    // Parameter, argument, ergebnis und rückgabewert sind gepinnt
    assert_eq!(color_of::<GprNode>(&graph, 256), pinned_gpr(SysV64Gpr::Rdi));
    assert_eq!(color_of::<GprNode>(&graph, 257), pinned_gpr(SysV64Gpr::Rdi));
    assert_eq!(color_of::<GprNode>(&graph, 258), pinned_gpr(SysV64Gpr::Rax));
    assert_eq!(color_of::<GprNode>(&graph, 259), pinned_gpr(SysV64Gpr::Rax));

    // ...und über die kopien mit den eigentlichen registern verbunden
    assert_eq!(move_partners(&graph, 1), set(&[256, 257]));
    assert_eq!(move_partners(&graph, 2), set(&[258]));
    assert_eq!(move_partners(&graph, 3), set(&[259]));
}


/// f(R1: f64): R2 = g(1, 2.0, R1); return R2
/// -- literale werden ebenfalls in ihr register kopiert
#[test]
fn convention_call_literal_args()
{
    let chunks = lowered(vec![
        IrChunk::Func {
            name: "f".into(),
            args: vec![trk(1, Kind::F64)],
        },
        IrChunk::Call {
            target: EnvEntry::Label("g".into()),
            args: vec![
                EnvEntry::Atom(Atom::Int(1)),
                EnvEntry::Atom(Atom::Float(2.0)),
                r(1),
            ],
            reg: trk(2, Kind::F64),
        },
        IrChunk::Ret { val: r(2) },
    ]);

    assert_eq!(
        chunks[2..=5],
        [
            IrChunk::Bind {
                val: EnvEntry::Atom(Atom::Int(1)),
                reg: trk(257, Kind::I32),
            },
            IrChunk::Bind {
                val: EnvEntry::Atom(Atom::Float(2.0)),
                reg: trk(258, Kind::F32),
            },
            IrChunk::Bind {
                val: r(1),
                reg: trk(259, Kind::F64),
            },
            IrChunk::Call {
                target: EnvEntry::Label("g".into()),
                args: vec![r(257), r(258), r(259)],
                reg: trk(260, Kind::F64),
            },
        ]
    );

    let graph = precolored_graph_of(&chunks);

    // R1 ist parameter von f (xmm0) und das zweite float argument von g (xmm1)
    assert_eq!(
        color_of::<FloatNode>(&graph, 256),
        pinned_xmm(SysV64Xmm::Xmm0)
    );
    assert_eq!(color_of::<GprNode>(&graph, 257), pinned_gpr(SysV64Gpr::Rdi));
    assert_eq!(
        color_of::<FloatNode>(&graph, 258),
        pinned_xmm(SysV64Xmm::Xmm0)
    );
    assert_eq!(
        color_of::<FloatNode>(&graph, 259),
        pinned_xmm(SysV64Xmm::Xmm1)
    );

    // Float ergebnis und rückgabewert liegen in xmm0
    assert_eq!(
        color_of::<FloatNode>(&graph, 260),
        pinned_xmm(SysV64Xmm::Xmm0)
    );
    assert_eq!(
        color_of::<FloatNode>(&graph, 261),
        pinned_xmm(SysV64Xmm::Xmm0)
    );
}


/// Ohne die kopien wäre R1 parameter (rdi) und argument (rsi) zugleich: das ist ein fehler
#[test]
#[should_panic(expected = "are the copies of the calling convention missing?")]
fn precolor_without_copies_panics()
{
    let chunks = vec![
        IrChunk::Func {
            name: "f".into(),
            args: vec![tr(1)],
        },
        IrChunk::Call {
            target: EnvEntry::Label("g".into()),
            args: vec![EnvEntry::Atom(Atom::Int(0)), r(1)],
            reg: tr(2),
        },
        IrChunk::Ret { val: r(2) },
    ];

    precolored_graph_of(&chunks);
}


/// Prüft eine fertige färbung: jeder knoten hat eine farbe und interferierende knoten
/// (auch maschinenregister) haben nie dieselbe
fn assert_valid_coloring<N: IntfNode>(graph: &IntfGraph)
{
    for node in graph.variants::<N>()
    {
        let color = node
            .color()
            .color()
            .unwrap_or_else(|| panic!("{:?} has no color", node.id()));

        for other in neighbours::<N>(graph, node.id(), IntfEdge::Interferes)
        {
            assert_ne!(
                graph.get::<N>(other).unwrap().color().color(),
                Some(color),
                "{:?} and {other:?} interfere, but share {color:?}",
                node.id()
            );
        }
    }
}


/// f(R1, R2): R3 = g(R2, R1); R4 = R1 + R3; return R4
/// -- die parameter werden vertauscht weitergegeben, R1 lebt über den call.
/// Mit reinen hinweisen hätte R1 rdi bekommen und das argument in rsi wäre falsch gewesen
#[test]
fn convention_swapped_args()
{
    let mut chunks = vec![
        IrChunk::Func {
            name: "f".into(),
            args: vec![tr(1), tr(2)],
        },
        IrChunk::Call {
            target: EnvEntry::Label("g".into()),
            args: vec![r(2), r(1)],
            reg: tr(3),
        },
        IrChunk::Bin {
            op: IrOp::Add,
            lhs: r(1),
            rhs: r(3),
            reg: tr(4),
        },
        IrChunk::Ret { val: r(4) },
    ];

    let regs = counter_after(&chunks);
    let (graph, _) = color_and_spill::<SysV64>(&mut chunks, &regs, &Config::default());
    assert_valid_coloring::<GprNode>(&graph);

    let color = |entry: &EnvEntry| {
        let EnvEntry::Register(reg) = entry
        else
        {
            panic!("{entry:?} is not a register")
        };
        color_of::<GprNode>(&graph, *reg).color().unwrap()
    };
    let reg = |reg: SysV64Gpr| SysV64Gpr::color_of(reg).unwrap();

    for chunk in &chunks
    {
        match chunk
        {
            IrChunk::Func { args, .. } =>
            {
                let colors: Vec<_> = args.iter().map(|a| color(&r(a.get_r()))).collect();
                assert_eq!(colors, [reg(SysV64Gpr::Rdi), reg(SysV64Gpr::Rsi)]);
            }

            IrChunk::Call { args, reg: res, .. } =>
            {
                let colors: Vec<_> = args.iter().map(color).collect();
                assert_eq!(colors, [reg(SysV64Gpr::Rdi), reg(SysV64Gpr::Rsi)]);
                assert_eq!(color(&r(res.get_r())), reg(SysV64Gpr::Rax));
            }

            IrChunk::Ret { val } => assert_eq!(color(val), reg(SysV64Gpr::Rax)),
            _ => (),
        }
    }

    // R1 lebt über den call, also in einem callee-saved register
    let r1 = color_of::<GprNode>(&graph, 1).color().unwrap();
    assert!(
        SysV64Gpr::CALLEE_SAVED
            .iter()
            .any(|&callee| SysV64Gpr::color_of(callee) == Some(r1))
    );
}


// ---------------------------------------------------------------------------------------------
// Spilling
// ---------------------------------------------------------------------------------------------

use ir::Slot;
use zerok::config::Config;
use zerok::spill::spill_code::insert_spill_code;
use zerok::spill::{FrameLayout, check_allocatable, color_and_spill};


/// Pointer- und wert-slots werden getrennt gezählt, pointer liegen direkt unter dem header
#[test]
fn frame_layout_separates_pointers()
{
    let mut layout = FrameLayout::default();

    let v0 = layout.alloc(Kind::I64);
    let p0 = layout.alloc(Kind::I64.referenced());
    let v1 = layout.alloc(Kind::F64);
    let p1 = layout.alloc(Kind::Char.referenced());

    assert_eq!([v0, v1], [Slot::Val(0), Slot::Val(1)]);
    assert_eq!([p0, p1], [Slot::Ptr(0), Slot::Ptr(1)]);

    // [rbp-8] header, dann pointer, dann werte
    assert_eq!(layout.offset(p0), -16);
    assert_eq!(layout.offset(p1), -24);
    assert_eq!(layout.offset(v0), -32);
    assert_eq!(layout.offset(v1), -40);
    assert_eq!(layout.size(), 8 * 5);
}


/// f(R256): R257 = R256 * R256; ret R257 -- mit R256 ausgelagert
#[test]
fn spill_code_load_before_store_after()
{
    let mut chunks = vec![
        IrChunk::Func {
            name: "f".into(),
            args: vec![tr(256)],
        },
        IrChunk::Bin {
            op: IrOp::Mul,
            lhs: r(256),
            rhs: r(256),
            reg: tr(257),
        },
        IrChunk::Ret { val: r(257) },
    ];

    let mut layout = FrameLayout::default();
    let regs = counter_after(&chunks);
    let temps = insert_spill_code(
        &mut chunks,
        &[NodeId::Virt(RegNum(256))],
        &mut layout,
        &regs,
    );

    let expected = vec![
        // Der parameter wird durch ein frisches register ersetzt und sofort gespeichert
        IrChunk::Func {
            name: "f".into(),
            args: vec![tr(258)],
        },
        IrChunk::SpillStore {
            value: r(258),
            slot: Slot::Val(0),
        },
        // `x * x` lädt nur einmal
        IrChunk::SpillLoad {
            reg: tr(259),
            slot: Slot::Val(0),
        },
        IrChunk::Bin {
            op: IrOp::Mul,
            lhs: r(259),
            rhs: r(259),
            reg: tr(257),
        },
        IrChunk::Ret { val: r(257) },
    ];

    assert_eq!(chunks, expected);
    assert_eq!(temps, [RegNum(258), RegNum(259)].into_iter().collect());
    assert_eq!(
        layout,
        FrameLayout {
            ptr_slots: 0,
            val_slots: 1,
        }
    );
}


/// Ein ausgelagerter pointer landet in einem pointer slot
#[test]
fn spill_code_pointer_slot()
{
    let ptr = Kind::I32.referenced();
    let mut chunks = vec![
        IrChunk::Func {
            name: "f".into(),
            args: vec![trk(256, ptr)],
        },
        IrChunk::Ret { val: r(256) },
    ];

    let mut layout = FrameLayout::default();
    let regs = counter_after(&chunks);
    insert_spill_code(
        &mut chunks,
        &[NodeId::Virt(RegNum(256))],
        &mut layout,
        &regs,
    );

    assert_eq!(
        chunks[2],
        IrChunk::SpillLoad {
            reg: trk(258, ptr),
            slot: Slot::Ptr(0)
        }
    );
    assert_eq!(
        layout,
        FrameLayout {
            ptr_slots: 1,
            val_slots: 0,
        }
    );
}


/// f(R256): `values` produkte von R256, erst danach aufsummiert -- alle leben gleichzeitig
fn pressure_chunks(values: usize) -> Vec<IrChunk<EnvEntry, Kind>>
{
    let mut chunks = vec![IrChunk::Func {
        name: "f".into(),
        args: vec![tr(256)],
    }];

    for n in 0..values
    {
        chunks.push(IrChunk::Bin {
            op: IrOp::Mul,
            lhs: r(256),
            rhs: EnvEntry::Atom(Atom::Int(n as u64 + 2)),
            reg: tr(257 + n),
        });
    }

    // Erst jetzt alles aufsummieren, damit alle werte bis hier leben
    let mut acc = 257;
    for n in 1..values
    {
        let next = 257 + values + n;
        chunks.push(IrChunk::Bin {
            op: IrOp::Add,
            lhs: r(acc),
            rhs: r(257 + n),
            reg: tr(next),
        });
        acc = next;
    }

    chunks.push(IrChunk::Ret { val: r(acc) });
    chunks
}


#[test]
fn color_and_spill_resolves_pressure()
{
    let mut chunks = pressure_chunks(16);
    let regs = counter_after(&chunks);
    let (graph, layout) = color_and_spill::<SysV64>(&mut chunks, &regs, &Config::default());

    // Mehr als 13 gpr werte gleichzeitig: es muss ausgelagert worden sein...
    assert!(layout.val_slots > 0);
    assert_eq!(layout.ptr_slots, 0);

    // Der frame steht direkt hinter dem `Func` und beschreibt alle slots
    assert_eq!(
        chunks[1],
        IrChunk::Frame {
            ptr_slots: 0,
            val_slots: layout.val_slots,
        }
    );

    // ...und am ende hat jedes register eine farbe
    for node in graph.variants::<GprNode>()
    {
        assert!(
            matches!(
                node.color(),
                NodeColor::Colored(_) | NodeColor::Precolored(_)
            ),
            "{:?} is {:?}",
            node.id(),
            node.color()
        );
    }
}


#[test]
fn check_allocatable_bound()
{
    // Ein call der 16 floats gleichzeitig liest, SysV hat nur 15 vergebbare xmm register
    let call = |n: usize| {
        let mut chunks = vec![IrChunk::Func {
            name: "f".into(),
            args: (0..n).map(|i| trk(256 + i, Kind::F64)).collect(),
        }];
        chunks.push(IrChunk::Call {
            target: EnvEntry::Label("g".into()),
            args: (0..n).map(|i| r(256 + i)).collect(),
            reg: tr(1000),
        });
        chunks
    };

    assert!(check_allocatable::<SysV64>(&call(15)).is_ok());
    assert!(check_allocatable::<SysV64>(&call(16)).is_err());
}


/// Auch ohne spills bekommt jede funktion einen (leeren) frame, der gc erwartet den header immer
#[test]
fn color_and_spill_inserts_empty_frame()
{
    let mut chunks = pressure_chunks(3);
    let regs = counter_after(&chunks);
    let (_, layout) = color_and_spill::<SysV64>(&mut chunks, &regs, &Config::default());

    assert_eq!(layout, FrameLayout::default());
    assert_eq!(
        chunks[1],
        IrChunk::Frame {
            ptr_slots: 0,
            val_slots: 0,
        }
    );
    assert_eq!(
        chunks
            .iter()
            .filter(|c| matches!(c, IrChunk::Frame { .. }))
            .count(),
        1
    );
}


/// f(R1): R2 = <adresse von g>; R3 = call R2(R1); return R3
/// -- das ziel eines indirekten calls ist ein operand: es lebt bis zum call und darf sich kein
/// register mit den argumenten teilen
#[test]
fn indirect_call_target_is_live()
{
    let call = IrChunk::Call {
        target: r(2),
        args: vec![r(1)],
        reg: tr(3),
    };
    assert_eq!(call.cfg_use(), regs(&[2, 1]));

    let mut chunks = vec![
        IrChunk::Func {
            name: "f".into(),
            args: vec![tr(1)],
        },
        IrChunk::Bind {
            val: EnvEntry::Label("g".into()),
            reg: trk(2, Kind::Intern),
        },
        call,
        IrChunk::Ret { val: r(3) },
    ];

    let regs = counter_after(&chunks);
    let (graph, _) = color_and_spill::<SysV64>(&mut chunks, &regs, &Config::default());
    assert_valid_coloring::<GprNode>(&graph);

    // Das argument liegt beim call in rdi, das ziel also woanders
    let IrChunk::Call {
        target: EnvEntry::Register(target),
        args,
        ..
    } = chunks
        .iter()
        .find(|c| matches!(c, IrChunk::Call { .. }))
        .unwrap()
    else
    {
        panic!("the target must stay a register")
    };

    let EnvEntry::Register(arg) = args[0]
    else
    {
        panic!("arguments are copied into registers")
    };

    assert_eq!(color_of::<GprNode>(&graph, arg), pinned_gpr(SysV64Gpr::Rdi));
    assert_ne!(
        color_of::<GprNode>(&graph, *target).color(),
        SysV64Gpr::color_of(SysV64Gpr::Rdi)
    );
}


/// f(R1: kind, R2: kind): R3 = R1 / R2; R4 = R3 + R1; return R4 -- R1 lebt über die division
fn div_chunks(kind: Kind) -> Vec<IrChunk<EnvEntry, Kind>>
{
    vec![
        IrChunk::Func {
            name: "f".into(),
            args: vec![trk(1, kind), trk(2, kind)],
        },
        IrChunk::Bin {
            op: IrOp::Div,
            lhs: r(1),
            rhs: r(2),
            reg: trk(3, kind),
        },
        IrChunk::Bin {
            op: IrOp::Add,
            lhs: r(3),
            rhs: r(1),
            reg: trk(4, kind),
        },
        IrChunk::Ret { val: r(4) },
    ]
}


/// Eine ganzzahlige division überschreibt rax und rdx, egal welche breite oder welches vorzeichen
#[test]
fn int_div_clobbers_rax_rdx()
{
    for kind in [Kind::I64, Kind::I32, Kind::U32, Kind::U64]
    {
        let graph = precolored_graph_of(&lowered(div_chunks(kind)));

        // R1 lebt über die division, darf also weder in rax noch in rdx liegen
        assert_eq!(
            phys_partners::<GprNode>(&graph, 1, IntfEdge::Interferes),
            BTreeSet::from([gpr(SysV64Gpr::Rax), gpr(SysV64Gpr::Rdx)]),
            "{kind:?}"
        );

        // Das ergebnis und der divisor (stirbt an der division) sind frei
        assert!(phys_partners::<GprNode>(&graph, 3, IntfEdge::Interferes).is_empty());
        assert!(phys_partners::<GprNode>(&graph, 2, IntfEdge::Interferes).is_empty());
    }
}


/// divsd hat keine festen register
#[test]
fn float_div_has_no_clobbers()
{
    let graph = precolored_graph_of(&lowered(div_chunks(Kind::F64)));
    assert!(phys_partners::<FloatNode>(&graph, 1, IntfEdge::Interferes).is_empty());
}


/// Nach der färbung liegt R1 nicht in rax oder rdx
#[test]
fn int_div_coloring_avoids_rax_rdx()
{
    let mut chunks = div_chunks(Kind::I64);
    let regs = counter_after(&chunks);
    let (graph, _) = color_and_spill::<SysV64>(&mut chunks, &regs, &Config::default());
    assert_valid_coloring::<GprNode>(&graph);

    let r1 = color_of::<GprNode>(&graph, 1).color();
    for clobbered in [SysV64Gpr::Rax, SysV64Gpr::Rdx]
    {
        assert_ne!(r1, SysV64Gpr::color_of(clobbered));
    }
}
