#![allow(clippy::type_complexity)]


use std::{cell::RefCell, collections::HashMap, rc::Rc};

use crate::{
    annotator::{Annotation, Kind},
    parser::atom::Atom,
    reg_util::{GbReserved, RegCounter},
    symbol::Symbol,
};


pub struct Store<T>
{
    mem: RefCell<Vec<T>>,
}


impl<T> Default for Store<T>
{
    fn default() -> Self
    {
        Self {
            mem: Default::default(),
        }
    }
}


impl<T> Store<T>
{
    /// Puts `val` into a new cell and returns the cell
    pub fn put(&self, val: T) -> usize
    {
        let mut mem = self.mem.borrow_mut();
        mem.push(val);
        mem.len() - 1
    }

    /// Reads the value of `cell`, returns `None` if the cell does not exist
    pub fn get(&self, cell: usize) -> Option<T>
    where
        T: Clone,
    {
        self.mem.borrow().get(cell).cloned()
    }
}


#[derive(Debug, Clone, PartialEq)]
pub enum EnvEntry
{
    /// A literal, which is used directly as an operand and does not need a register
    Atom(Atom),
    Register(usize),

    /// A global `G` register. The annotator never creates it, it is only used by the ir generation
    Global(usize),

    /// The address of a function or label, the ice machine resolves its name to its address.
    /// The annotator never creates it, it is only used by the ir generation
    Label(String),
}


/// A function known to the environment
#[derive(Debug, Clone, PartialEq)]
pub struct FunctionEntry
{
    pub ret: Kind,
    pub params: Vec<Kind>,
    pub rt_data_reg: usize,

    /// The name of the function in the ir, e.g. `zk_add` or `ice_print` for builtins
    pub ir_name: String,

    /// The R registers of this function (unused for builtins)
    pub regs: RegCounter,
}


pub struct Env<'a, T>
{
    parent: Option<Rc<Self>>,
    bindings: RefCell<HashMap<&'a str, (Kind, usize)>>,
    functions: Rc<RefCell<HashMap<Symbol<'a>, FunctionEntry>>>,
    loops: Rc<RefCell<Vec<(String, String)>>>, // (Name, Label)
    store: Rc<Store<T>>,

    /// The R registers of the function this environment belongs to
    regs: RegCounter,

    /// The return type of the function this environment belongs to, `None` outside of functions
    ret: Option<Kind>,
}


impl<'a, T> Default for Env<'a, T>
{
    fn default() -> Self
    {
        Self {
            bindings: Default::default(),
            functions: Rc::new(RefCell::new(builtins().collect())),
            store: Default::default(),
            parent: None,
            regs: Default::default(),
            ret: None,
            loops: Default::default(),
        }
    }
}


/// The module of the builtin functions (`zk::print`)
pub const BUILTIN_MODULE: &str = "zk";

/// Prefix of the ir name of every builtin (`ice_print`), the name the ice machine knows them by.
/// On a native target `lower_runtime_calls` renames them to their runtime symbol (`zkrt_print`).
pub const BUILTIN_IR_PREFIX: &str = "ice_";


/// The builtin functions of the module [`BUILTIN_MODULE`], they are provided by the ice machine
/// (or the runtime on a native target), so their ir name is fixed
fn builtins<'a>() -> impl Iterator<Item = (Symbol<'a>, FunctionEntry)>
{
    let string = Kind::Char.referenced();

    // (name, parameters, return type)
    let builtins = [
        // Prints a string
        ("print", vec![string], Kind::None),
        // The length of a vector (or string)
        ("len", vec![Kind::AnyRef], Kind::U64),
    ];

    builtins.into_iter().map(|(name, params, ret)| {
        (
            Symbol {
                module: vec![BUILTIN_MODULE],
                name,
            },
            FunctionEntry {
                ret,
                params,
                ir_name: format!("{BUILTIN_IR_PREFIX}{name}"),
                rt_data_reg: GbReserved::Extern as usize,
                regs: RegCounter::default(),
            },
        )
    })
}


impl<'a, T> Env<'a, T>
{
    /// Puts `entry` into a new store cell and returns the cell
    pub fn put(&self, entry: T) -> usize
    {
        self.store.put(entry)
    }

    /// Gets the entry of `cell`, returns `None` if the cell does not exist
    pub fn get(&self, cell: usize) -> Option<T>
    where
        T: Clone,
    {
        self.store.get(cell)
    }

    /// Writes a function to the environment, if a function by that same name was already present it returns the old one
    pub fn put_function(&self, symbol: Symbol<'a>, function: FunctionEntry)
    -> Option<FunctionEntry>
    {
        self.functions.borrow_mut().insert(symbol, function)
    }

    /// Returns a function, if it exists
    pub fn get_function(&self, symbol: &Symbol<'a>) -> Option<FunctionEntry>
    {
        self.functions.borrow().get(symbol).cloned()
    }

    /// Gets the entry of `cell`, panics if it does not exist
    pub fn get_unchecked(&self, cell: usize) -> T
    where
        T: Clone,
    {
        self.get(cell)
            .unwrap_or_else(|| panic!("Cell {cell} does not exist in the store"))
    }


    /// Creates child environment of `Self`
    pub fn child_env(self: &Rc<Self>) -> Rc<Self>
    {
        Rc::new(Self {
            parent: Some(self.clone()),
            bindings: Default::default(),
            store: self.store.clone(),
            functions: self.functions.clone(),
            regs: self.regs.clone(),
            ret: self.ret,
            loops: self.loops.clone(),
        })
    }

    /// Creates the child environment for the body of a function, which returns `ret`
    /// and takes its registers from `regs`
    pub fn function_env(self: &Rc<Self>, ret: Kind, regs: RegCounter) -> Rc<Self>
    {
        Rc::new(Self {
            parent: Some(self.clone()),
            bindings: Default::default(),
            store: self.store.clone(),
            functions: self.functions.clone(),
            regs,
            ret: Some(ret),
            loops: self.loops.clone(),
        })
    }

    /// The R registers of the function this environment belongs to
    pub fn regs(&self) -> &RegCounter
    {
        &self.regs
    }

    /// The return type of the function this environment belongs to, `None` outside of functions
    pub fn ret(&self) -> Option<Kind>
    {
        self.ret
    }

    /// Binds a store cell to a store entry
    pub fn bind_cell(&self, name: &'a str, annotation: &Annotation)
    {
        self.bindings
            .borrow_mut()
            .insert(name, (annotation.kind, annotation.cell));
    }

    /// Gets the store cell `name`
    pub fn fetch_bound_cell(&self, name: &str) -> Option<(Kind, usize)>
    {
        match self.bindings.borrow().get(name).copied()
        {
            Some(binding) => Some(binding),
            None =>
            {
                match &self.parent
                {
                    Some(parent) => parent.fetch_bound_cell(name),
                    None => None,
                }
            }
        }
    }

    /// Enters a loop and returns its label.
    ///
    /// The label is only unique inside of the function, it is numbered with the register counter of
    /// the function (the numbers do not need to be contiguous). The ir generation prefixes it with
    /// the function, see `gen_ir::labels`
    pub fn enter_loop(&self, name: String) -> String
    {
        self.loops
            .borrow_mut()
            .push_mut((name, format!("loop{}", self.regs.next())))
            .1
            .to_string()
    }

    /// Checks whether or not the env is in loop `name` and returns its unique label,
    /// `None` refers to the inner most loop, regardless of its name
    pub fn is_in_loop(&self, name: Option<&str>) -> Option<String>
    {
        let loops = self.loops.borrow();

        match name
        {
            Some(name) => loops.iter().rev().find(|(n, _)| n.as_str() == name),
            None => loops.last(),
        }
        .map(|(_, label)| label.to_string())
    }

    /// Exits the inner most loop, returns `Some((loop_name, loop_label))` or `None` if this was called outside a loop
    pub fn exit_loop(&self) -> Option<(String, String)>
    {
        self.loops.borrow_mut().pop()
    }
}
