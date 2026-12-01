use anyhow::{Context, Result};
use chumsky::error::Rich;
use std::{process::ExitCode, rc::Rc};
use zerok::{
    annotator::{self, Annotation, EnvEntry},
    backend,
    config::Config,
    diagnostic,
    gen_ir::generate_ir,
    parser,
    spill::arch::target::Target,
};


fn main() -> ExitCode
{
    match run()
    {
        Err(e) =>
        {
            eprintln!("Aborted, due to {e}");
            ExitCode::FAILURE
        }

        _ => ExitCode::SUCCESS,
    }
}


fn run() -> Result<()>
{
    let source_file_path = std::env::args()
        .nth(1)
        .context("Missing source file path")?;

    let source_file_content = std::fs::read_to_string(&source_file_path)?;
    let env = Rc::new(annotator::Env::<EnvEntry>::default());

    let mut program =
        parser::parse_prog::<Option<Annotation>>(&source_file_content, &source_file_path)?;

    // Annotate the ast
    if let Err((span, msg)) = program.annotate(&env)
    {
        diagnostic::print_err(
            &source_file_path,
            &source_file_content,
            &Rich::<char>::custom(span, msg),
        )?;

        return Err(anyhow::anyhow!("Type Error"));
    }

    // TODO: Remove this debug cli and create a better cli
    let backend_sysv64 = std::env::args().any(|arg| arg == "--sysv64");
    let backend_iic = std::env::args().any(|arg| arg == "--iic");
    let backend = {
        if backend_sysv64
        {
            zerok::config::Backend::Nasm(Target::SysV64)
        }
        else if backend_iic
        {
            zerok::config::Backend::Iic {
                allocate_for: Some(Target::SysV64),
            }
        }
        else
        {
            zerok::config::Backend::Iic {
                allocate_for: Some(Target::SysV64),
            }
        }
    };

    let config = Config {
        debug_graphs: std::env::args().any(|arg| arg == "-d"),
        backend,
    };

    let funcs = generate_ir(&program, &env);
    println!("{}", backend::compile(funcs, &config)?);

    Ok(())
}
