use super::{Annotation, Effect, Env, EnvEntry, FunctionEntry, Kind, new_register};
use crate::{
    parser::{Function, Program},
    reg_util,
    symbol::Symbol,
};
use chumsky::span::SimpleSpan;
use std::rc::Rc;


impl<'a> Program<'a, Option<Annotation>>
{
    /// Annotates all functions of this program.
    pub fn annotate(&mut self, env: &Rc<Env<'a, EnvEntry>>) -> Result<(), (SimpleSpan, String)>
    {
        for function in &self.functions
        {
            let (ret, params) = function.signature()?;

            let symbol = Symbol::root(function.name);
            let entry = FunctionEntry {
                ret,
                params,
                ir_name: symbol.mangled(),
                rt_data_reg: reg_util::next_global_register(),
                regs: Default::default(),
            };

            if env.put_function(symbol, entry).is_some()
            {
                return err!(
                    function.span,
                    "Function {:?} is defined more than once",
                    function.name
                );
            }
        }

        self.check_main()?;

        for function in &mut self.functions
        {
            function.annotate(env)?;
        }

        Ok(())
    }

    /// Makes sure there is a main function, which does not take any parameters
    fn check_main(&self) -> Result<(), (SimpleSpan, String)>
    {
        let Some(main) = self
            .functions
            .iter()
            .find(|function| function.name == "main")
        else
        {
            return err!(SimpleSpan::from(0..0), "Missing main function");
        };

        if !main.params.is_empty()
        {
            return err!(main.span, "The main function can not take any parameters");
        }

        Ok(())
    }
}


impl<'a> Function<'a, Option<Annotation>>
{
    /// The return type and parameter types of this function
    fn signature(&self) -> Result<(Kind, Vec<Kind>), (SimpleSpan, String)>
    {
        // A function without a return type does not return anything
        let ret = match &self.ret
        {
            Some(ret) =>
            {
                Kind::from_type(ret)
                    .ok_or_else(|| (self.span, format!("Unknown type \"{ret}\"")))?
            }
            None => Kind::None,
        };

        let params = self
            .params
            .iter()
            .map(|param| {
                match Kind::from_type(&param.kind)
                {
                    Some(Kind::None) =>
                    {
                        Err((param.span, "Parameters can not be of type none".into()))
                    }
                    Some(kind) => Ok(kind),
                    None => Err((param.span, format!("Unknown type \"{}\"", param.kind))),
                }
            })
            .collect::<Result<_, _>>()?;

        Ok((ret, params))
    }

    /// Annotates the parameters and body of this function.
    /// The signature has to be in `env` already, if it does not then thats a programmer error
    fn annotate(&mut self, env: &Rc<Env<'a, EnvEntry>>) -> Result<(), (SimpleSpan, String)>
    {
        let FunctionEntry {
            ret, params, regs, ..
        } = env
            .get_function(&Symbol::root(self.name))
            .expect("The signature of a function has to be collected before its body is annotated");

        // Every function has its own env, so it can only see its own parameters
        // The ir generation continues with the same counter, see `FunctionEntry::regs`
        let fn_env = env.function_env(ret, regs);

        for (param, kind) in self.params.iter_mut().zip(params)
        {
            if fn_env.fetch_bound_cell(param.name).is_some()
            {
                return err!(
                    param.span,
                    "Parameter {:?} is defined more than once",
                    param.name
                );
            }

            let annotation = Annotation {
                kind,
                cell: new_register(&fn_env),
                effect: Effect::None,
            };

            fn_env.bind_cell(param.name, &annotation);
            param.data = Some(annotation);
        }

        let body = self.body.annotate_expecting(&fn_env, Some(ret))?;

        // The value of a body that ends in a return is never used, e.g. "{ geve 1; }"
        if !self.body.ends_with_return()
        {
            self.body
                .expect_kind(&fn_env, body, ret, format!("The body of {:?}", self.name))?;
        }

        Ok(())
    }
}
