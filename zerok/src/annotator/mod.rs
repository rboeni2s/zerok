/// Creates a type error at `span`, the message is formatted like with `format!`
macro_rules! err {
    ($span:expr, $($msg:tt)+) => {
        Err(($span, format!($($msg)+)))
    };
}


mod env;
mod kind;
mod program;


use crate::{
    parser::{Expr, Node, Path, ast::AstNode, atom::Atom, ops::Unaop},
    reg_util::new_register,
    symbol::Symbol,
};
use chumsky::span::SimpleSpan;
use kind::{binop_compat, cast_compat, unaop_compat};
use std::{fmt, mem, rc::Rc};


pub use env::{BUILTIN_IR_PREFIX, BUILTIN_MODULE, Env, EnvEntry, FunctionEntry};
pub use kind::Kind;


/// The type a node is expected to have, when it has to be of type `kind`.
///
/// Nothing is expected for an `AnyRef`, otherwise it would leak into the node,
/// e.g. `[1, 2]` would become a vector of `AnyRef` instead of `i32`
fn expectation_of(kind: Kind) -> Option<Kind>
{
    match kind
    {
        Kind::AnyRef => None,
        kind => Some(kind),
    }
}


/// Resolves the parsed symbol path.
///
/// TODO: THIS FUNCTION IS A PLACEHOLDER
pub fn resolve_path<'a>(path: &Path<'a>) -> Symbol<'a>
{
    Symbol {
        module: path.module.clone(),
        name: path.name,
    }
}


#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect
{
    None,
    Break
    {
        label: Rc<String>,
    },
    Continue
    {
        label: Rc<String>,
    },
}


/// The Annotations for one ast node
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Annotation
{
    /// Inferred or given type
    pub kind: Kind,

    /// store cell index, values of type none also get a register so they can be used like any other value
    pub cell: usize,

    pub effect: Effect,
}


impl Annotation
{
    /// The annotation of a node without a value, it gets a new register of type none
    fn none(env: &Env<'_, EnvEntry>) -> Self
    {
        Self {
            kind: Kind::None,
            cell: new_register(env),
            effect: Effect::None,
        }
    }
}

impl<'a> Node<'a, Option<Annotation>>
{
    /// Returns true if the type of this node is only determined by number literals, so it adapts to the expected type
    fn is_untyped_literal(&self) -> bool
    {
        match &self.inner
        {
            Expr::Atom(atom) => matches!(atom, Atom::Int(_) | Atom::Float(_)),
            Expr::Unaop { val, .. } => val.is_untyped_literal(),
            Expr::Binop { op, lhs, rhs } =>
            {
                !op.is_comparison() && lhs.is_untyped_literal() && rhs.is_untyped_literal()
            }
            Expr::Chain(ast_nodes) => ast_nodes.last().is_some_and(|ast| ast.is_untyped_literal()),
            _ => false,
        }
    }

    /// Returns true if this node ends in a return, e.g. "a; geve b;", so its own value is never used
    pub(crate) fn ends_with_return(&self) -> bool
    {
        match &self.inner
        {
            Expr::Return { .. } => true,

            // A chain ending in ";" has a nop as its last element
            Expr::Chain(ast_nodes) =>
            {
                match ast_nodes.as_slice()
                {
                    [.., last, nop] if matches!(nop.inner, Expr::Atom(Atom::Nop)) =>
                    {
                        last.ends_with_return()
                    }
                    [.., last] => last.ends_with_return(),
                    [] => false,
                }
            }

            _ => false,
        }
    }

    /// Annotates the nodes of a chain in `env`, without opening a new scope.
    /// Every node can see the bindings of the nodes before it, a later binding with the same name shadows the earlier one
    fn annotate_chain(
        ast_nodes: &mut [Self],
        env: &Rc<Env<'a, EnvEntry>>,
        expected: Option<Kind>,
    ) -> Result<Annotation, (SimpleSpan, String)>
    {
        let mut last_annotation = None;

        // Only the last expression of a chain determines its type
        let last = ast_nodes.len().saturating_sub(1);

        for (i, ast) in ast_nodes.iter_mut().enumerate()
        {
            last_annotation =
                Some(ast.annotate_expecting(env, if i == last { expected } else { None })?);
        }

        // An empty chain has no value
        Ok(last_annotation.unwrap_or_else(|| Annotation::none(env)))
    }

    /// Annotates this node, but if it is a chain it does not open its own scope, so its bindings stay visible in `env`.
    /// This is used for the conditions of if statements, e.g. "wenn sett x: u32 = 5; c { x }"
    fn annotate_in_scope(
        &mut self,
        env: &Rc<Env<'a, EnvEntry>>,
        expected: Option<Kind>,
    ) -> Result<Annotation, (SimpleSpan, String)>
    {
        let Expr::Chain(ast_nodes) = &mut self.inner
        else
        {
            return self.annotate_expecting(env, expected);
        };

        let annotation = match ast_nodes.as_mut_slice()
        {
            // A chain that only wraps another node does not open a scope either,
            // so parentheses around the whole condition do not hide its bindings, e.g. "sling (sett x: u32 = 0) { x }"
            [node] => node.annotate_in_scope(env, expected)?,
            ast_nodes => Self::annotate_chain(ast_nodes, env, expected)?,
        };

        self.data = Some(annotation.clone());
        Ok(annotation)
    }

    /// Annotates this node and makes sure it has the type `kind`, `what` describes the node in the error message
    fn annotate_as(
        &mut self,
        env: &Rc<Env<'a, EnvEntry>>,
        kind: Kind,
        what: impl fmt::Display,
    ) -> Result<Annotation, (SimpleSpan, String)>
    {
        let annotation = self.annotate_expecting(env, expectation_of(kind))?;
        self.expect_kind(env, annotation, kind, what)
    }

    /// Like `annotate_as`, but a chain does not open its own scope, see `annotate_in_scope`
    fn annotate_in_scope_as(
        &mut self,
        env: &Rc<Env<'a, EnvEntry>>,
        kind: Kind,
        what: impl fmt::Display,
    ) -> Result<Annotation, (SimpleSpan, String)>
    {
        let annotation = self.annotate_in_scope(env, expectation_of(kind))?;
        self.expect_kind(env, annotation, kind, what)
    }

    /// Makes sure this already annotated node has the type `kind`, `what` describes the node in the error message.
    /// A reference is dereferenced automatically, if the value it points to has the type `kind`,
    /// e.g. a "&&u32" is dereferenced twice for a "u32" and once for a "&u32"
    fn expect_kind(
        &mut self,
        env: &Rc<Env<'a, EnvEntry>>,
        mut annotation: Annotation,
        kind: Kind,
        what: impl fmt::Display,
    ) -> Result<Annotation, (SimpleSpan, String)>
    {
        // Every reference is an AnyRef as it is, so it is not dereferenced
        if kind == Kind::AnyRef && matches!(annotation.kind, Kind::Ref(_))
        {
            return Ok(annotation);
        }

        // Only dereference if this leads to `kind`, so the error message shows the original type otherwise
        if annotation.kind.dereferences_to(kind)
        {
            while let Kind::Ref(&inner) = annotation.kind
                && annotation.kind != kind
            {
                annotation = self.deref_once(env, inner);
            }
        }

        if annotation.kind != kind
        {
            return err!(
                self.span,
                "{} has to be of type {}, but is of type {}",
                what,
                kind,
                annotation.kind
            );
        }

        Ok(annotation)
    }

    /// Wraps this node, which is a reference to `inner`, into a dereference of it and returns the annotation of the dereference.
    /// The dereference gets its own register for the read value
    fn deref_once(&mut self, env: &Rc<Env<'a, EnvEntry>>, inner: Kind) -> Annotation
    {
        let span = self.span;
        let val = mem::replace(self, AstNode::new(Expr::ParseError, span));

        let annotation = Annotation {
            kind: inner,
            cell: new_register(env),
            effect: Effect::None,
        };

        *self = AstNode::new(
            Expr::Unaop {
                op: Unaop::Deref,
                val: Box::new(val),
            },
            span,
        );
        self.data = Some(annotation.clone());

        annotation
    }

    pub fn annotate(
        &mut self,
        env: &Rc<Env<'a, EnvEntry>>,
    ) -> Result<Annotation, (SimpleSpan, String)>
    {
        self.annotate_expecting(env, None)
    }

    /// Annotates this node, `expected` is the type the surrounding expression expects (if known) and is used to
    /// determine the type of number literals
    fn annotate_expecting(
        &mut self,
        env: &Rc<Env<'a, EnvEntry>>,
        expected: Option<Kind>,
    ) -> Result<Annotation, (SimpleSpan, String)>
    {
        let span = self.span;
        let annotation: Annotation = match &mut self.inner
        {
            // Typecheck and annotate the atoms
            Expr::Atom(atom) =>
            {
                match atom
                {
                    Atom::Nop => Ok(Annotation::none(env)),

                    // A string is a "[char]", which is created on the heap like a vector shorthand, so it needs a register
                    Atom::Str(_) =>
                    {
                        Ok(Annotation {
                            kind: Kind::Char.referenced(),
                            cell: new_register(env),
                            effect: Effect::None,
                        })
                    }

                    atom =>
                    {
                        let kind = Kind::of_atom(atom, expected);

                        if !kind.fits(atom)
                        {
                            return err!(span, "Literal {} does not fit into {}", atom, kind);
                        }

                        Ok(Annotation {
                            kind,
                            cell: env.put(EnvEntry::Atom(atom.clone())),
                            effect: Effect::None,
                        })
                    }
                }
            }

            Expr::Binop { op, lhs, rhs } =>
            {
                // All operators except comparisons return the type of their operands, so the expected type is passed on to the operands.
                // Untyped literals take the type of the other operand, so the operand with a known type is annotated first
                let expected = if op.is_comparison() { None } else { expected };

                let (lhs, rhs) = if lhs.is_untyped_literal() && !rhs.is_untyped_literal()
                {
                    let rhs = rhs.annotate_expecting(&env.child_env(), expected)?.kind;
                    let lhs = lhs.annotate_expecting(&env.child_env(), Some(rhs))?.kind;
                    (lhs, rhs)
                }
                else
                {
                    let lhs = lhs.annotate_expecting(&env.child_env(), expected)?.kind;
                    let rhs = rhs.annotate_expecting(&env.child_env(), Some(lhs))?.kind;
                    (lhs, rhs)
                };

                match binop_compat(op, lhs, rhs, env)
                {
                    Some(ret) =>
                    {
                        Ok(Annotation {
                            kind: ret,
                            cell: new_register(env),
                            effect: Effect::None,
                        })
                    }
                    None =>
                    {
                        err!(
                            span,
                            "Cannot apply {:?} to arguments of type {} and {}",
                            op,
                            lhs,
                            rhs
                        )
                    }
                }
            }

            Expr::Unaop { op, val } =>
            {
                // The value of a reference is expected to be of the type the reference points to, e.g. "&1" as a "&u32" is "&(1 as u32)".
                // If something else than a reference is expected, it is passed on, so that the reference can be dereferenced to it
                let expected = match (&*op, expected)
                {
                    (Unaop::Ref, Some(Kind::Ref(inner))) => Some(*inner),
                    _ => expected,
                };

                let val = val.annotate_expecting(&env.child_env(), expected)?.kind;

                match unaop_compat(op, val, env)
                {
                    Some(ret) =>
                    {
                        Ok(Annotation {
                            kind: ret,
                            cell: new_register(env),
                            effect: Effect::None,
                        })
                    }

                    None => err!(span, "Cannot apply {:?} to argument of type {}", op, val),
                }
            }

            Expr::Decl { name, kind, val } =>
            {
                let Some(kind) = Kind::from_type(kind)
                else
                {
                    return err!(span, "Unknown type \"{}\"", kind);
                };

                val.annotate_as(&env.child_env(), kind, format!("The value of {name:?}"))?;

                let annotation = Annotation {
                    kind,
                    cell: new_register(env),
                    effect: Effect::None,
                };

                env.bind_cell(name, &annotation);

                Ok(annotation)
            }

            Expr::Binding { name } =>
            {
                let Some((kind, cell)) = env.fetch_bound_cell(name)
                else
                {
                    return err!(span, "Unknown binding {:?}", name);
                };

                Ok(Annotation {
                    kind,
                    cell,
                    effect: Effect::None,
                })
            }

            Expr::Cast { val, kind } =>
            {
                let Some(kind) = Kind::from_type(kind)
                else
                {
                    return err!(span, "Unknown type \"{}\"", kind);
                };

                if kind == Kind::None
                {
                    return err!(span, "Cannot cast to none");
                }

                // A char can only be cast from a u32, so e.g. "65 as char" casts a u32 literal
                let expected = if kind == Kind::Char { Kind::U32 } else { kind };
                let original = val
                    .annotate_expecting(&env.child_env(), Some(expected))?
                    .kind;

                // A cast also dereferences, until the value has the target type or is no reference anymore,
                // e.g. "a as u32" and "a as u64" read the u32 a "&u32" points to.
                // A "&char" is also a string, so it is only dereferenced for a char, otherwise "text" as u32 would be 't'
                let mut from = original;
                while let Kind::Ref(&inner) = from
                    && from != kind
                    && (inner != Kind::Char || kind == Kind::Char)
                {
                    from = val.deref_once(env, inner).kind;
                }

                if !cast_compat(from, kind)
                {
                    return err!(span, "Cannot cast a value of type {} to {}", original, kind);
                }

                Ok(Annotation {
                    kind,
                    cell: new_register(env),
                    effect: Effect::None,
                })
            }

            // A chain has its own scope, so its bindings are not visible after it
            Expr::Chain(ast_nodes) => Self::annotate_chain(ast_nodes, &env.child_env(), expected),

            Expr::Call { path, args } =>
            {
                let name = path.to_string();

                let Some(FunctionEntry { ret, params, .. }) = env.get_function(&resolve_path(path))
                else
                {
                    return err!(span, "Unknown function {:?}", name);
                };

                if args.len() != params.len()
                {
                    return err!(
                        span,
                        "Function {:?} takes {} argument(s), but {} were given",
                        name,
                        params.len(),
                        args.len()
                    );
                }

                for (i, (arg, param)) in args.iter_mut().zip(params).enumerate()
                {
                    arg.annotate_as(
                        &env.child_env(),
                        param,
                        format!("Argument {} of {:?}", i + 1, name),
                    )?;
                }

                // Every call gets a register, even if the function does not return anything (it then returns 0)
                Ok(Annotation {
                    kind: ret,
                    cell: new_register(env),
                    effect: Effect::None,
                })
            }

            Expr::Return { val } =>
            {
                let Some(ret) = env.ret()
                else
                {
                    return err!(span, "Cannot return outside of a function");
                };

                let val = match val
                {
                    Some(val) => val.annotate_as(&env.child_env(), ret, "The returned value")?,

                    // A return without a value returns nothing
                    None if ret == Kind::None => Annotation::none(env),
                    None =>
                    {
                        return err!(span, "A function returning {} has to return a value", ret);
                    }
                };

                // A return takes the type and cell of its value, so a body ending in a return has the right type
                Ok(val)
            }

            Expr::If {
                condition,
                body,
                elifs,
                else_body,
            } =>
            {
                // Without an else there is no value if no condition is true, so the if is of type none then
                let has_else = else_body.is_some();
                let expected = if has_else { expected } else { None };

                // The bindings of a condition are visible in its body and in all later branches, but not after the if
                let mut scope = env.child_env();

                condition.annotate_in_scope_as(&scope, Kind::Bool, "The condition")?;

                let kind = body.annotate_expecting(&scope.child_env(), expected)?.kind;

                // Each elif sees the bindings of all conditions before it
                for (elif_cond, elif_body) in elifs
                {
                    scope = scope.child_env();

                    elif_cond.annotate_in_scope_as(&scope, Kind::Bool, "The condition")?;

                    // Without an else the values of the branches are not used, so their types do not matter
                    if has_else
                    {
                        elif_body.annotate_as(&scope.child_env(), kind, "This branch of the if")?;
                    }
                    else
                    {
                        elif_body.annotate_expecting(&scope.child_env(), Some(kind))?;
                    }
                }

                match else_body
                {
                    None => Ok(Annotation::none(env)),

                    Some(else_body) =>
                    {
                        else_body.annotate_as(&scope.child_env(), kind, "This branch of the if")?;

                        // Every branch writes its value into the register of the if
                        Ok(Annotation {
                            kind,
                            cell: new_register(env),
                            effect: Effect::None,
                        })
                    }
                }
            }

            Expr::Loop { name, head, body } =>
            {
                let loop_name = match name
                {
                    Some(name) => name.to_string(),
                    None => "".into(),
                };

                // The bindings of the head are visible in the body, e.g. "sling sett x: u32 = 0 { x = x + 1 }".
                // The head is evaluated once before the loop and the loop evaluates to the cell of the head,
                // so changes to that cell in the body are visible in the value of the loop
                let scope = env.child_env();
                let annotation = match head
                {
                    Some(head) =>
                    {
                        Annotation {
                            effect: Effect::None,
                            ..head.annotate_in_scope(&scope, expected)?
                        }
                    }
                    None => Annotation::none(env),
                };

                // replace the loop name with the label
                *name = Some(env.enter_loop(loop_name));
                let body_result = body.annotate(&scope.child_env());
                env.exit_loop();
                body_result?;

                Ok(annotation)
            }

            Expr::Break { name } =>
            {
                match env.is_in_loop(*name)
                {
                    Some(label) =>
                    {
                        Ok(Annotation {
                            effect: Effect::Break {
                                label: label.into(),
                            },
                            ..Annotation::none(env)
                        })
                    }

                    None =>
                    {
                        err!(
                            span,
                            "Cannot break outside of a loop {}",
                            name.unwrap_or_default()
                        )
                    }
                }
            }

            Expr::Continue { name } =>
            {
                match env.is_in_loop(*name)
                {
                    Some(label) =>
                    {
                        Ok(Annotation {
                            effect: Effect::Continue {
                                label: label.into(),
                            },
                            ..Annotation::none(env)
                        })
                    }

                    None =>
                    {
                        err!(
                            span,
                            "Cannot continue outside of a loop {}",
                            name.unwrap_or_default()
                        )
                    }
                }
            }

            Expr::Assign { target, source } =>
            {
                let target = target.annotate(env)?;
                let _source = source.annotate_as(env, target.kind, "This Value")?;

                let target_cell = env.get(target.cell);

                match matches!(target_cell, None | Some(EnvEntry::Atom(_)))
                {
                    true => err!(span, "Value is not assignable"),
                    false => Ok(target),
                }
            }

            // The target does not have to be assignable, because the value it points to is written and not the target itself.
            // A "&&u32" is only dereferenced once, so a "&u32" is written into it
            Expr::RefAssign { target, source } =>
            {
                let target = target.annotate(env)?;

                let Kind::Ref(&inner) = target.kind
                else
                {
                    return err!(
                        span,
                        "Can only write through a reference, but the target is of type {}",
                        target.kind
                    );
                };

                source.annotate_as(env, inner, "The written value")?;

                // Like an assignment, this evaluates to its target
                Ok(target)
            }

            Expr::NewVector { length, default } =>
            {
                let kind = match expected
                {
                    Some(kind) =>
                    {
                        match kind
                        {
                            Kind::Ref(kind) => *kind,
                            kind => kind,
                        }
                    }

                    // If the expected type is not know, use the type of the default item
                    None => default.annotate(env)?.kind,
                };

                length.annotate_as(env, Kind::U64, "The length of the vector")?;
                default.annotate_as(env, kind, "The default value of the vector")?;

                Ok(Annotation {
                    kind: kind.referenced(),
                    cell: new_register(env),
                    effect: Effect::None,
                })
            }

            Expr::VectorShorthand { items } =>
            {
                let kind = match expected
                {
                    Some(kind) =>
                    {
                        match kind
                        {
                            Kind::Ref(kind) => *kind,
                            kind => kind,
                        }
                    }

                    // If the expected type is not know, try and use the type if the first item
                    None =>
                    {
                        if items.is_empty()
                        {
                            return err!(
                                span,
                                "Cannot use vector shorthand to create a vector of an unknown type"
                            );
                        }

                        items[0].annotate(env)?.kind
                    }
                };

                for item in items
                {
                    item.annotate_as(env, kind, "The element of the vector")?;
                }

                Ok(Annotation {
                    kind: kind.referenced(),
                    cell: new_register(env),
                    effect: Effect::None,
                })
            }

            // Ich kann auf der ice maschiene keine referenz zu eínem einzelnen element auf dem heap haben...
            // Also kann der index in einen vector immer nur eine kopie des elementsa zurück geben und nicht eine referenz zu dem element
            Expr::Offset { target, offset } =>
            {
                let vector = target.annotate(&env.child_env())?.kind;

                let Kind::Ref(&element) = vector
                else
                {
                    return err!(
                        span,
                        "Can only index into a vector, but the target is of type {}",
                        vector
                    );
                };

                offset.annotate_as(&env.child_env(), Kind::U64, "The index into the vector")?;

                Ok(Annotation {
                    kind: element,
                    cell: new_register(env),
                    effect: Effect::None,
                })
            }

            Expr::ParseError =>
            {
                err!(
                    span,
                    "Jemand hat sich noch nicht überlegt, ob der Typ-Checker bei ParserFehler trotzdem versuchen könnte das Programm nach dem Fehler zu checken..."
                )
            }
        }?;

        self.data = Some(annotation.clone());
        Ok(annotation)
    }
}
