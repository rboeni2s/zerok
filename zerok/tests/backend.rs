use ir::{IrChunk, IrOp, IrReg, IrTypedReg};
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

fn boolean(b: bool) -> EnvEntry
{
    EnvEntry::Atom(Atom::Bool(b))
}


/// mk[] wird zum aufruf der runtime: zkrt_alloc(elementgröße, anzahl, elemente sind pointer)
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
            alloc(vec![int(4), r(300), boolean(false)], trk(256, ints)),
            alloc(vec![int(8), int(4), boolean(true)], trk(257, vectors)),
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
            alloc(vec![int(8), int(3), boolean(false)], trk(400, rt_data)),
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


fn nasm() -> Config
{
    Config {
        backend: Backend::Nasm(Target::SysV64),
        ..Default::default()
    }
}


/// Instruktionen, die der emitter noch nicht kann (float operatoren), sind ein fehler und werden nicht still ausgelassen
#[test]
fn nasm_rejects_unsupported_instructions()
{
    let funcs = vec![FuncIr {
        chunks: vec![
            IrChunk::Func {
                name: "f".into(),
                args: vec![trk(256, Kind::F64), trk(257, Kind::F64)],
            },
            IrChunk::Bin {
                op: IrOp::Add,
                lhs: r(256),
                rhs: r(257),
                reg: trk(258, Kind::F64),
            },
            IrChunk::Ret { val: r(258) },
        ],
        regs: RegCounter::starting_at(259),
    }];

    let err = compile(funcs, &nasm()).unwrap_err();
    assert!(err.to_string().contains("not supported"), "{err}");
}


/// mk[] wird ein aufruf der runtime über die plt, die argumente liegen in rdi und rsi
#[test]
fn nasm_calls_the_runtime_for_mem_alloc()
{
    let asm = compile(func_with_alloc(), &nasm()).unwrap();

    let lines: Vec<&str> = asm.lines().map(str::trim).collect();
    let call = lines
        .iter()
        .position(|line| *line == format!("call    {ALLOC} wrt ..plt"))
        .unwrap_or_else(|| panic!("no call of the runtime:\n{asm}"));

    // zkrt_alloc(elementgröße, anzahl, pointer): zwei i32 ohne pointer
    assert!(lines[..call].contains(&"mov     edi, 4"), "{asm}");
    assert!(lines[..call].contains(&"mov     esi, 2"), "{asm}");
    assert!(lines[..call].contains(&"mov     edx, 0"), "{asm}");
    assert!(lines.contains(&format!("extern {ALLOC}").as_str()), "{asm}");
}


/// main() und f(), beide ohne parameter und rückgabewert (dafür braucht es noch `Bind`):
/// das gerüst wird von nasm assembliert, ohne c runtime von ld als PIE gelinkt (das programm
/// bringt sein eigenes `_start` mit) und läuft.
/// Das laden von stack parametern prüft `backend::nasm::func::tests::prologue_and_epilogue`
#[test]
fn nasm_scaffolding_assembles_and_links()
{
    let tool_missing = |tool: &str| {
        std::process::Command::new(tool)
            .arg("--version")
            .output()
            .is_err()
    };
    if tool_missing("nasm") || tool_missing("ld")
    {
        eprintln!("nasm or ld is missing, skipping");
        return;
    }

    // Wie bei generierten funktionen ohne rückgabewert: das register wird nie geschrieben, hat
    // also keine klasse und bekommt keine kopie der aufrufkonvention
    let nop = IrChunk::Ret { val: r(0) };
    let funcs = vec![
        FuncIr {
            chunks: vec![
                IrChunk::Func {
                    name: "zk_f".into(),
                    args: vec![],
                },
                nop.clone(),
            ],
            regs: RegCounter::default(),
        },
        FuncIr {
            chunks: vec![
                IrChunk::Func {
                    name: "main".into(),
                    args: vec![],
                },
                nop,
            ],
            regs: RegCounter::default(),
        },
    ];

    let asm = compile(funcs, &nasm()).unwrap();
    assert!(asm.contains("global main"), "{asm}");

    let dir = std::env::temp_dir().join(format!("zerok_scaffolding_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (src, obj, exe) = (dir.join("prog.asm"), dir.join("prog.o"), dir.join("prog"));
    std::fs::write(&src, &asm).unwrap();

    let run = |cmd: &mut std::process::Command| {
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "{cmd:?} failed:\n{}\n{asm}",
            String::from_utf8_lossy(&out.stderr)
        );
        out
    };

    run(std::process::Command::new("nasm")
        .args(["-f", "elf64", "-o"])
        .arg(&obj)
        .arg(&src));

    // Statisch als PIE ohne dynamischen linker: absolute adressen im code wären ein fehler von
    // ld, warnungen von ld ebenso
    let link = run(std::process::Command::new("ld")
        .args(["-pie", "--no-dynamic-linker", "-o"])
        .arg(&exe)
        .arg(&obj));
    assert!(
        link.stderr.is_empty(),
        "ld warned:\n{}",
        String::from_utf8_lossy(&link.stderr)
    );

    // Der rückgabewert ist noch nicht definiert, das programm muss nur normal enden
    let status = std::process::Command::new(&exe).status().unwrap();
    assert!(status.code().is_some(), "crashed: {status:?}");

    std::fs::remove_dir_all(&dir).unwrap();
}


/// Alle beispiele laufen durch den nativen pfad (lowering, registervergabe und emitter). Ein
/// beispiel wird entweder ganz übersetzt oder scheitert sauber an der ersten instruktion, die
/// der emitter noch nicht kann
#[test]
fn nasm_pipeline_runs_on_examples()
{
    use std::rc::Rc;
    use zerok::{
        annotator::{self, Annotation},
        gen_ir::generate_ir,
        parser,
    };

    let config = nasm();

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

        // Noch kann der emitter nicht alles: dann muss es aber ein sauberer fehler sein
        let funcs = generate_ir(&program, &env);
        if let Err(err) = compile(funcs, &config)
        {
            assert!(err.to_string().contains("not supported"), "{name}: {err}");
        }
        count += 1;
    }

    assert!(count > 0, "no examples found in {dir}");
}
