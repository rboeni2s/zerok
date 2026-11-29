use ir::{IrChunk, IrReg, IrTypedReg};
use zerok::annotator::{EnvEntry, Kind};
use zerok::backend::{
    compile,
    runtime::{ALLOC, lower_runtime_calls},
};
use zerok::config::{Backend, Config};
use zerok::gen_ir::FuncIr;
use zerok::parser::atom::Atom;
use zerok::reg_util::RegCounter;
use zerok::spill::arch::target::Target;


fn r(reg: usize) -> EnvEntry
{
    EnvEntry::Register(reg)
}

fn trk(reg: usize, kind: Kind) -> IrTypedReg<Kind>
{
    IrTypedReg {
        reg: IrReg::R(reg),
        kind,
    }
}

fn alloc(args: Vec<EnvEntry>, reg: IrTypedReg<Kind>) -> IrChunk<EnvEntry, Kind>
{
    IrChunk::Call {
        target: EnvEntry::Label(ALLOC.into()),
        args,
        reg,
    }
}

fn int(n: u64) -> EnvEntry
{
    EnvEntry::Atom(Atom::Int(n))
}


/// mk[] wird zum aufruf der runtime, das zweite argument sagt, ob die elemente pointer sind
#[test]
fn mem_alloc_becomes_runtime_call()
{
    let ints = Kind::I32.referenced();
    let vectors = Kind::I32.referenced().referenced();

    let mut chunks = vec![
        IrChunk::MemAlloc {
            reg: trk(256, ints),
            size: r(300),
        },
        IrChunk::MemAlloc {
            reg: trk(257, vectors),
            size: int(4),
        },
    ];

    lower_runtime_calls(&mut chunks, &RegCounter::starting_at(400));

    assert_eq!(
        chunks,
        [
            alloc(vec![r(300), int(0)], trk(256, ints)),
            alloc(vec![int(4), int(1)], trk(257, vectors)),
        ]
    );
}


/// Das ergebnis eines calls ist immer ein R register, ein global wird danach beschrieben
#[test]
fn mem_alloc_into_global()
{
    let rt_data = Kind::Intern.referenced();
    let global = IrTypedReg {
        reg: IrReg::G(256),
        kind: rt_data,
    };

    let mut chunks = vec![IrChunk::MemAlloc {
        reg: global,
        size: int(3),
    }];

    lower_runtime_calls(&mut chunks, &RegCounter::starting_at(400));

    assert_eq!(
        chunks,
        [
            alloc(vec![int(3), int(0)], trk(400, rt_data)),
            IrChunk::Bind {
                val: r(400),
                reg: global,
            },
        ]
    );
}


fn func_with_alloc() -> Vec<FuncIr>
{
    vec![FuncIr {
        chunks: vec![
            IrChunk::Func {
                name: "f".into(),
                args: vec![],
            },
            IrChunk::MemAlloc {
                reg: trk(256, Kind::I32.referenced()),
                size: int(2),
            },
            IrChunk::Ret { val: r(256) },
        ],
        regs: RegCounter::starting_at(257),
    }]
}


/// Für den im bleibt mk[] ein eingebauter befehl, auch mit der registervergabe
#[test]
fn iic_keeps_mem_alloc()
{
    for allocate_for in [None, Some(Target::SysV64)]
    {
        let config = Config {
            backend: Backend::Iic { allocate_for },
            ..Default::default()
        };

        let iic = compile(func_with_alloc(), &config).unwrap();
        assert!(iic.contains("mk[] 2"), "{iic}");
        assert!(!iic.contains(ALLOC), "{iic}");
    }
}


/// Den emitter gibt es noch nicht
#[test]
fn nasm_is_not_implemented_yet()
{
    let config = Config {
        backend: Backend::Nasm(Target::SysV64),
        ..Default::default()
    };

    assert!(compile(func_with_alloc(), &config).is_err());
}


/// Alle beispiele laufen durch den nativen pfad (lowering und registervergabe), bis zum fehlenden emitter
#[test]
fn nasm_pipeline_runs_on_examples()
{
    use std::rc::Rc;
    use zerok::{
        annotator::{self, Annotation},
        gen_ir::generate_ir,
        parser,
    };

    let config = Config {
        backend: Backend::Nasm(Target::SysV64),
        ..Default::default()
    };

    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../zk_src");
    let mut count = 0;

    for entry in std::fs::read_dir(dir).unwrap()
    {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|ext| ext != "zk")
        {
            continue;
        }

        let source = std::fs::read_to_string(&path).unwrap();
        let name = path.to_string_lossy();
        let env = Rc::new(annotator::Env::<EnvEntry>::default());
        let mut program = parser::parse_prog::<Option<Annotation>>(&source, &name).unwrap();
        program.annotate(&env).unwrap();

        let funcs = generate_ir(&program, &env);
        let err = compile(funcs, &config).unwrap_err();
        assert!(err.to_string().contains("not implemented"), "{name}: {err}");
        count += 1;
    }

    assert!(count > 0, "no examples found in {dir}");
}
