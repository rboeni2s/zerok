mod control;
mod conversions;
mod labels;
mod ops;
mod vector;

use crate::{
    Env,
    ExprAst,
    ProgAst,
    annotator::{Annotation, EnvEntry, FunctionEntry, Kind, resolve_path},
    parser::{Expr, Function, atom::Atom},
    reg_util::{FnReserved, GbReserved, RegCounter},
    spill::split_functions,
    symbol::Symbol,
};
use iic_quote::iic_quote;
use ir::{IrBuilder, IrChunk, IrReg, IrTypedReg};
use std::collections::HashMap;


/// The ir of a single function, starting with its `Func` instruction
#[derive(Debug, Clone)]
pub struct FuncIr
{
    pub chunks: Vec<IrChunk<EnvEntry, Kind>>,
    pub regs: RegCounter,
}


/// Generates the ir of every function of `prog`, including the entry point
pub fn generate_ir<'a>(prog: &ProgAst<'a>, env: &Env<'a>) -> Vec<FuncIr>
{
    let mut ir = IrBuilder::<EnvEntry, Kind>::default();
    let mut prelude = IrBuilder::<EnvEntry, Kind>::default();

    // The register counter of every function by its ir name, later passes continue them
    let mut counters = HashMap::new();


    for func in &prog.functions
    {
        //HACK: Get the symbol of the function, this needs to be supplied by the annotator once the module system is fully implemented
        let symbol = Symbol::root(func.name);

        // Get the function data from the env
        let Some(FunctionEntry {
            rt_data_reg,
            ir_name,
            regs,
            ..
        }) = env.get_function(&symbol)
        else
        {
            unreachable!("The annotator has put every function into the env")
        };

        counters.insert(ir_name.clone(), regs.clone());

        // runtime data of the function: [address, flags, captures]
        let rt_data = Kind::Intern.referenced();

        prelude.append(iic_quote! {
            G(rt_data_reg, rt_data) = <mk, 3>;
            // Write the function address
            G(rt_data_reg, rt_data)<0> = EnvEntry::Label(ir_name);
            // No flags and captures for now
            G(rt_data_reg, rt_data)<1> = 0;
            G(rt_data_reg, rt_data)<2> = 0;
        });

        GenEnv {
            env,
            func,
            symbol,
            regs,
        }
        .generate_func(&mut ir);
    }

    generate_entry_point(env, &mut ir, prelude);
    counters.insert(ENTRY_POINT.to_string(), RegCounter::default());

    split_functions(ir.build())
        .map(|chunks| {
            let regs = match &chunks[0]
            {
                IrChunk::Func { name, .. } => counters[name].clone(),
                _ => unreachable!("Every function of the ir starts with its `Func`"),
            };

            FuncIr { chunks, regs }
        })
        .collect()
}


struct GenEnv<'g, 'a>
{
    env: &'g Env<'a>,
    func: &'g Function<'a, Option<Annotation>>,

    /// The fully qualified name of `func`
    symbol: Symbol<'a>,

    /// The R registers of `func`, continues the counter of the annotator
    regs: RegCounter,
}


/// The name of the entry point of the ice machine
pub const ENTRY_POINT: &str = "main";


fn generate_entry_point(
    env: &Env<'_>,
    ir: &mut IrBuilder<EnvEntry, Kind>,
    prelude: IrBuilder<EnvEntry, Kind>,
)
{
    let Some(FunctionEntry { ret, ir_name, .. }) = env.get_function(&Symbol::root("main"))
    else
    {
        unreachable!("The annotator makes sure, that there is a main function")
    };

    let result = FnReserved::Return.into();

    ir.func(ENTRY_POINT, &[])
        .append(prelude.build())
        .call(EnvEntry::Label(ir_name), &[], result, ret)
        .ret(EnvEntry::Register(result));
}


impl<'a> GenEnv<'_, 'a>
{
    fn generate_func(&self, ir: &mut IrBuilder<EnvEntry, Kind>)
    {
        let params = self
            .func
            .params
            .iter()
            .map(|param| {
                let annotation = param
                    .data
                    .as_ref()
                    .expect("A function parameter must be annotated");

                match self.env.get_unchecked(annotation.cell)
                {
                    EnvEntry::Register(reg) =>
                    {
                        IrTypedReg {
                            reg: IrReg::R(reg),
                            kind: annotation.kind,
                        }
                    }
                    EnvEntry::Atom(_) | EnvEntry::Global(_) | EnvEntry::Label(_) =>
                    {
                        unreachable!("Parameters are always stored in R registers")
                    }
                }
            })
            .collect::<Vec<_>>();

        ir.func(self.symbol.mangled(), &params); // Genrate function head ir
        self.generate_expr(&self.func.body, ir); // Generate function body ir

        // The value of the body is moved to the return register of the function.
        // Functions without a return value return a register of type none, which can be optimized away.
        // A body ending in a return (e.g. "{ geve 1; }") already jumped to the return label, its
        // own value is never written, so binding it would read an undefined register in dead code
        if !self.func.body.ends_with_return()
        {
            ir.bind(
                self.entry_of(&self.func.body),
                FnReserved::Return.into(),
                self.return_kind(),
            );
        }

        // Returning is done jumping to this return label (with a return in zk) or reaching it naturally trough the function control flow
        ir.label(self.return_label())
            // Maybe some side_effect or deinit code comes here
            .ret(EnvEntry::Register(FnReserved::Return.into()));
    }


    fn generate_expr(&self, expr: &ExprAst<'a>, ir: &mut IrBuilder<EnvEntry, Kind>)
    {
        match &expr.inner
        {
            // Atom: Do not generate for atoms that are unused, because these will never have side effects and will also never be read...
            //
            // Binding: The value of a binding already is in the register of its declaration...
            //
            // So in both cases no ir needs to be generated...
            Expr::Atom(Atom::Str(string)) => self.generate_string(expr, string, ir),

            Expr::Atom(_) | Expr::Binding { .. } =>
            {}

            Expr::Chain(ast_nodes) =>
            {
                for node in ast_nodes
                {
                    self.generate_expr(node, ir);
                }
            }

            Expr::Binop { op, lhs, rhs } => self.generate_binop(expr, op, lhs, rhs, ir),
            Expr::Unaop { op, val } => self.generate_unaop(expr, op, val, ir),

            // A cast copies the value into the register of the cast, which has the target type
            Expr::Decl { val, .. } | Expr::Cast { val, .. } =>
            {
                let val = self.generate_operand(val, ir);
                ir.bind(val, self.register_of(expr), kind_of(expr));
            }

            Expr::Assign { target, source } =>
            {
                // Fallunterscheidung zwischen einem vector offset und einem register, da
                // ich vector[index] zugriffe nicht als referenz zu einem element darstellen kann
                match &target.inner
                {
                    Expr::Offset {
                        target: vector,
                        offset,
                    } =>
                    {
                        self.generate_expr(vector, ir);
                        let offset = self.generate_operand(offset, ir);
                        let source = self.generate_operand(source, ir);

                        ir.write(
                            self.register_of(vector),
                            kind_of(vector),
                            source.clone(),
                            offset,
                        );
                        ir.bind(source, self.register_of(expr), kind_of(expr));
                    }

                    _ =>
                    {
                        self.generate_expr(target, ir);
                        let source = self.generate_operand(source, ir);
                        ir.bind(source, self.register_of(expr), kind_of(expr));
                    }
                }
            }

            // The value of a reference is the first (and only) element of its heap allocation
            Expr::RefAssign { target, source } =>
            {
                self.generate_expr(target, ir);
                let source = self.generate_operand(source, ir);
                let (reg, kind) = (self.register_of(target), kind_of(target));

                ir.append(iic_quote! {
                    R(reg, kind)<0> = source;
                });
            }

            Expr::Call { path, args } =>
            {
                let args = args
                    .iter()
                    .map(|arg| self.generate_operand(arg, ir))
                    .collect::<Vec<_>>();

                // TODO: Once resolving depends on the scope (imports), the annotator should store
                // the resolved symbol, instead of resolving the path a second time here
                let Some(FunctionEntry {
                    ir_name,
                    rt_data_reg,
                    ..
                }) = self.env.get_function(&resolve_path(path))
                else
                {
                    unreachable!("The annotator makes sure, that {path} exists")
                };

                // If this function is extern, call it without rt_data
                if rt_data_reg == GbReserved::Extern as usize
                {
                    ir.call(
                        EnvEntry::Label(ir_name),
                        &args,
                        self.register_of(expr),
                        kind_of(expr),
                    );
                }
                // If its not extern, try and call it with rt_data
                else
                {
                    // The address is a real operand of the call, so it is live up to the call
                    let fn_addr = self.regs.next();

                    ir.append(iic_quote! {
                        R(fn_addr, Kind::Intern) = G(rt_data_reg)<0>;
                    })
                    .call(
                        EnvEntry::Register(fn_addr),
                        &args,
                        self.register_of(expr),
                        kind_of(expr),
                    );
                }
            }

            Expr::Return { val } => self.generate_return(val.as_deref(), ir),

            Expr::If {
                condition,
                body,
                elifs,
                else_body,
            } => self.generate_if(expr, condition, body, elifs, else_body.as_deref(), ir),

            Expr::Loop { name, head, body } =>
            {
                self.generate_loop(name.as_deref(), head.as_deref(), body, ir)
            }

            Expr::Break { .. } => self.generate_break(expr, ir),
            Expr::Continue { .. } => self.generate_continue(expr, ir),

            Expr::NewVector { length, default } =>
            {
                self.generate_new_vector(expr, length, default, ir)
            }

            Expr::VectorShorthand { items } => self.generate_vector_shorthand(expr, items, ir),

            Expr::Offset { target, offset } =>
            {
                let (reg, kind) = (self.register_of(expr), kind_of(expr));
                let target = self.generate_operand(target, ir);
                let offset = self.generate_operand(offset, ir);
                ir.read(reg, kind, target, offset);
            }

            Expr::ParseError => unreachable!("The typechecker already denies parser errors"),
        }
    }


    /// Generates the ir for `expr` and returns the entry holding its value, so it can be used as an operand
    fn generate_operand(&self, expr: &ExprAst<'a>, ir: &mut IrBuilder<EnvEntry, Kind>) -> EnvEntry
    {
        self.generate_expr(expr, ir);
        self.entry_of(expr)
    }


    /// The store entry holding the value of `expr`
    fn entry_of(&self, expr: &ExprAst<'a>) -> EnvEntry
    {
        self.env.get_unchecked(cell_of(expr))
    }


    /// The return type of the function ir is generated for
    fn return_kind(&self) -> Kind
    {
        let Some(FunctionEntry { ret, .. }) = self.env.get_function(&self.symbol)
        else
        {
            unreachable!("This function must exists because it is already generating ir...")
        };

        ret
    }


    /// The register the value of `expr` is stored in
    fn register_of(&self, expr: &ExprAst<'a>) -> usize
    {
        match self.entry_of(expr)
        {
            EnvEntry::Register(reg) => reg,
            EnvEntry::Atom(atom) => panic!("The literal {atom} does not have a register"),
            EnvEntry::Global(reg) => panic!("G{reg} is not a register of the function"),
            EnvEntry::Label(name) => panic!("The address of {name} does not have a register"),
        }
    }
}


/// The store cell of an annotated node
fn cell_of(expr: &ExprAst<'_>) -> usize
{
    let Some(annotation) = &expr.data
    else
    {
        panic!("Trying to generate ir for an ast that has not yet been annotated");
    };

    annotation.cell
}


/// The type of an annotated node
fn kind_of(expr: &ExprAst<'_>) -> Kind
{
    let Some(annotation) = &expr.data
    else
    {
        panic!("Trying to generate ir for an ast that has not yet been annotated");
    };

    annotation.kind
}
