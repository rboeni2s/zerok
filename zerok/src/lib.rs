#![feature(hash_set_entry)]


pub mod annotator;
pub mod backend;
pub mod config;
pub mod diagnostic;
pub mod gen_ir;
pub mod parser;
pub mod reg_util;
pub mod spill;
pub mod symbol;

use crate::{
    annotator::{Annotation, EnvEntry},
    parser::ast::AstNode,
};

pub type ExprAst<'a> = AstNode<'a, parser::Expr<'a, Option<Annotation>>, Option<Annotation>>;
pub type ProgAst<'a> = parser::Program<'a, Option<Annotation>>;
pub type Env<'a> = annotator::Env<'a, EnvEntry>;
