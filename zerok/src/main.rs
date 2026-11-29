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

    // TODO: Fill the config from the command line.
    let config = Config {
        debug_graphs: std::env::args().any(|arg| arg == "-d"),
        backend: zerok::config::Backend::Nasm(Target::SysV64),
    };

    let funcs = generate_ir(&program, &env);
    println!("{}", backend::compile(funcs, &config)?);

    Ok(())
}
