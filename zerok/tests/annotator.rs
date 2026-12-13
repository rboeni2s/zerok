mod common;

use common::*;
use std::rc::Rc;
use zerok::annotator::{Annotation, Env, Kind};
use zerok::parser;


/// Parses and annotates `input`, returning the type of the whole program or the type error message
fn kind_of(input: &str) -> Result<Kind, String>
{
    let mut ast = parser::parse_expr::<Option<Annotation>>(input, "").expect("Parsing failed");

    ast.annotate(&Rc::new(Env::default()))
        .map(|annotation| annotation.kind)
        .map_err(|(_, msg)| msg)
}


#[test]
fn literals_default_to_i32_and_f32()
{
    assert_eq!(kind_of("39"), Ok(Kind::I32));
    assert_eq!(kind_of("39f"), Ok(Kind::F32));
    assert_eq!(kind_of("3.5f"), Ok(Kind::F32));
    assert_eq!(kind_of("-1 + 2 * 3"), Ok(Kind::I32));
}


#[test]
fn literals_take_the_expected_type()
{
    assert_eq!(kind_of("sett a: u64 = 1; a"), Ok(Kind::U64));
    assert_eq!(kind_of("sett a: f64 = 1.5f * 2f; a"), Ok(Kind::F64));
    assert_eq!(kind_of("sett a: i64 = (1; 2 + 3)"), Ok(Kind::I64));

    // The literal takes the type of the other operand, no matter on which side it is
    assert_eq!(kind_of("sett a: u32 = 1; a + 1"), Ok(Kind::U32));
    assert_eq!(kind_of("sett a: u32 = 1; 1 + a"), Ok(Kind::U32));
    assert_eq!(kind_of("sett a: f64 = 1f; 2f * a"), Ok(Kind::F64));
}


#[test]
fn type_errors()
{
    // Integers and floats can not be mixed
    assert!(kind_of("1 + 1f").is_err());
    assert!(kind_of("sett a: f32 = 1").is_err());
    assert!(kind_of("sett a: i32 = 1f").is_err());

    // Different number types can not be mixed
    assert!(kind_of("sett a: u32 = 1; sett b: u64 = 2; a + b").is_err());

    // Unsigned numbers can not be negated
    assert!(kind_of("sett a: u32 = -1").is_err());
    assert!(kind_of("sett a: i32 = -1; a").is_ok());

    // Literals must fit into their type
    assert!(kind_of("sett a: i32 = 2147483648").is_err());
    assert!(kind_of("sett a: i64 = 2147483648").is_ok());
    assert!(kind_of("sett a: u32 = 4294967296").is_err());
}


#[test]
fn casts()
{
    assert_eq!(kind_of("sett a: u32 = 1; a as i64"), Ok(Kind::I64));
    assert_eq!(kind_of("sett a: f32 = 1.5f; a as u64 * 2"), Ok(Kind::U64));
    assert_eq!(
        kind_of("sett a: i32 = -1; sett b: u32 = a as u32; b"),
        Ok(Kind::U32)
    );

    // Literals take the target type of the cast
    assert_eq!(kind_of("4000000000 as u64"), Ok(Kind::U64));
    assert!(kind_of("4000000000 as i32").is_err());

    // Integer literals can be cast to floats
    assert_eq!(kind_of("5 as f64"), Ok(Kind::F64));

    // Only numbers can be cast
    assert!(kind_of(r#""text" as u32"#).is_err());
    assert!(kind_of("1 as string").is_err());
    assert!(kind_of("1 as foo").is_err());
}


/// Parses and annotates the program `input`, returning the type error message if there is one
fn check_program(input: &str) -> Result<(), String>
{
    let mut program = parser::parse_prog::<Option<Annotation>>(input, "").expect("Parsing failed");

    program
        .annotate(&Rc::new(Env::default()))
        .map_err(|(_, msg)| msg)
}


#[test]
fn functions()
{
    assert!(check_program("op main() {}").is_ok());
    assert!(check_program("op main() -> i32 { 1 }").is_ok());
    assert!(check_program("op add(a: i32, b: i32) -> i32 { a + b } op main() {}").is_ok());

    // The body has to return the return type, functions without one return nothing
    assert!(check_program("op main() -> u64 { sett a: i32 = 1; a }").is_err());
    assert!(check_program("op main() { 1 }").is_err());
    assert!(check_program("op main() { 1; }").is_ok());

    // The return type is the expected type of the body, so literals take it
    assert!(check_program("op main() -> u64 { 4000000000 }").is_ok());

    // Parameters are only visible inside their function
    assert!(check_program("op f(a: i32) {} op main() -> i32 { a }").is_err());

    // Signatures have to be valid and unique
    assert!(check_program("op main(a: foo) {}").is_err());
    assert!(check_program("op main() -> foo {}").is_err());
    assert!(check_program("op f(a: i32, a: i32) {} op main() {}").is_err());
    assert!(check_program("op main() {} op main() {}").is_err());

    // There has to be a main function without parameters
    assert!(check_program("op f() {}").is_err());
    assert!(check_program("op main(a: i32) {}").is_err());
}


#[test]
fn calls()
{
    let add = "op add(a: i32, b: i32) -> i32 { a + b }";

    assert!(check_program(&format!("{add} op main() -> i32 {{ add(1, 2) }}")).is_ok());
    assert!(
        check_program(&format!(
            "{add} op main() -> i32 {{ add(add(1, 2), 3) * 2 }}"
        ))
        .is_ok()
    );

    // Calls can come before the definition of the function, so recursion works
    assert!(check_program("op main() -> i32 { f(1) } op f(n: i32) -> i32 { f(n - 1) }").is_ok());
    assert!(check_program("op main() { even(1); } op even(n: u32) -> u32 { odd(n) } op odd(n: u32) -> u32 { even(n) }").is_ok());

    // Arguments take the type of their parameter
    assert!(check_program("op f(a: u64) {} op main() { f(4000000000); }").is_ok());
    assert!(check_program("op f(a: i32) {} op main() { f(1f); }").is_err());
    assert!(check_program("op f(a: i32) {} op main() { sett a: u32 = 1; f(a); }").is_err());

    // Number of arguments
    assert!(check_program(&format!("{add} op main() {{ add(1); }}")).is_err());
    assert!(check_program(&format!("{add} op main() {{ add(1, 2, 3); }}")).is_err());

    // Unknown functions
    assert!(check_program("op main() { nope(); }").is_err());

    // Builtins are in the module zk, their ir name (ice_print) can not be called
    assert!(check_program("op main() { zk::print(\"abc\"); }").is_ok());
    assert!(check_program("op main() { ice_print(\"abc\"); }").is_err());
    assert!(check_program("op main() { zk::nope(); }").is_err());
    assert!(check_program("op main() -> u64 { zk::len(\"abc\") }").is_ok());
    assert!(check_program("op main() -> u32 { zk::len(\"abc\") }").is_err());

    // zk::len takes every vector, the vector does not take the type of the parameter
    assert!(check_program("op main() -> u64 { zk::len([1, 2]) }").is_ok());
    assert!(check_program("op main() -> u64 { zk::len([3: ja]) }").is_ok());
    assert!(check_program("op main() -> u64 { sett v: [[u32]] = [[1]]; zk::len(v) }").is_ok());
    assert!(check_program("op main() -> u64 { zk::len(5) }").is_err());

    // The type of its parameter can not be written in the source
    assert!(check_program("op main() { sett x: &_ = \"a\"; }").is_err());
    assert!(
        check_program("op print(s: string) {} op main() { zk::print(\"abc\"); print(\"abc\"); }")
            .is_ok()
    );

    // A call to a function without a return type has no value
    assert!(check_program("op f() {} op main() -> i32 { f() + 1 }").is_err());
    assert!(check_program("op f() {} op main() { f() }").is_ok());
}


#[test]
fn returns()
{
    assert!(check_program("op main() -> i32 { geve 1 }").is_ok());
    assert!(check_program("op main() -> i32 { geve 1; }").is_ok());
    assert!(check_program("op main() -> i32 { sett a: i32 = 1; geve a; }").is_ok());
    assert!(check_program("op main() { geve }").is_ok());
    assert!(check_program("op main() { geve; }").is_ok());

    // The returned value has to have the return type of the function
    assert!(check_program("op main() -> i32 { geve 1f }").is_err());
    assert!(check_program("op main() -> i32 { sett a: u32 = 1; geve a }").is_err());
    assert!(check_program("op main() { geve 1 }").is_err());
    assert!(check_program("op main() -> i32 { geve }").is_err());

    // Literals take the return type of the function
    assert!(check_program("op main() -> u64 { geve 4000000000 }").is_ok());

    // A return in the middle of a body does not change the type of the body
    assert!(check_program("op main() -> i32 { geve 1; 2 }").is_ok());
    assert!(check_program("op main() -> i32 { geve 1; 2f }").is_err());

    // Returns inside of expressions
    assert!(check_program("op main() -> i32 { 1 + geve 2 }").is_ok());
    assert!(check_program("op main() -> i32 { sett a: i32 = (geve 1); a }").is_ok());

    // Return types of other functions do not matter
    assert!(check_program("op f() -> u64 { geve 1 } op main() -> i32 { geve 1 }").is_ok());

    // There is no function to return from outside of functions
    assert!(kind_of("geve 1").is_err());
}


#[test]
fn none_values()
{
    // None can not be the type of a parameter or the target of a cast
    assert!(check_program("op f(x: none) {} op main() {}").is_err());
    assert!(kind_of("keenop as none").is_err());
    assert!(kind_of("1 as none").is_err());

    // But it can be the type of a binding and the return type of a function
    assert_eq!(kind_of("sett x: none = keenop; x"), Ok(Kind::None));
    assert!(check_program("op main() -> none { geve keenop }").is_ok());
}


#[test]
fn booleans()
{
    assert_eq!(kind_of("ja"), Ok(Kind::Bool));
    assert_eq!(kind_of("sett b: bool = nee; b"), Ok(Kind::Bool));
    assert!(check_program("op f(b: bool) -> bool { b } op main() { f(ja); }").is_ok());

    // Booleans are not numbers
    assert!(kind_of("sett b: i32 = ja").is_err());
    assert!(kind_of("sett b: bool = 1").is_err());
    assert!(kind_of("ja + nee").is_err());
    assert!(kind_of("-ja").is_err());
    assert!(kind_of("ja as i32").is_err());
}


#[test]
fn ifs()
{
    // An if with an else has the type of its branches, without an else it has no value
    assert_eq!(kind_of("wenn ja { 1 } anners { 2 }"), Ok(Kind::I32));
    assert_eq!(
        kind_of("wenn ja { 1 } wenn anners nee { 2 } anners { 3 }"),
        Ok(Kind::I32)
    );
    assert_eq!(kind_of("wenn ja { 1 }"), Ok(Kind::None));
    assert_eq!(
        kind_of("wenn ja { 1 } wenn anners nee { 2 }"),
        Ok(Kind::None)
    );

    // The expected type is passed on to the branches
    assert_eq!(
        kind_of("sett x: u64 = wenn ja { 4000000000 } anners { 1 }; x"),
        Ok(Kind::U64)
    );

    // Conditions have to be bools
    assert!(kind_of("wenn 1 { 1 } anners { 2 }").is_err());
    assert!(kind_of("wenn ja { 1 } wenn anners 1 { 2 } anners { 3 }").is_err());
    assert!(kind_of("wenn { 1 }").is_err());
    assert!(kind_of("wenn ja; { 1 }").is_err());

    // With an else all branches have to have the same type, without one the values are not used
    assert!(kind_of("wenn ja { 1 } anners { 1f }").is_err());
    assert!(kind_of("wenn ja { 1 } wenn anners nee { 1f } anners { 2 }").is_err());
    assert!(kind_of("wenn ja { 1 } wenn anners nee { 1f }").is_ok());

    // Bindings of a condition are visible in its body and all later branches
    assert_eq!(
        kind_of("wenn sett x: u32 = 5; ja { x } anners { x }"),
        Ok(Kind::U32)
    );
    assert_eq!(
        kind_of(
            "wenn sett x: u32 = 5; nee { x } wenn anners sett y: u32 = x; ja { y } anners { x + y }"
        ),
        Ok(Kind::U32)
    );

    // But not after the if, in earlier branches or from one body to another
    assert!(kind_of("wenn sett x: u32 = 5; ja { x } anners { x }; x").is_err());
    assert!(kind_of("wenn nee { y } wenn anners sett y: i32 = 1; ja { y } anners { 1 }").is_err());
    assert!(kind_of("wenn ja { sett y: i32 = 1; y } anners { y }").is_err());

    // A branch that returns has the return type of the function
    assert!(
        check_program("op f(b: bool) -> i32 { wenn b { geve 1 } anners { 2 } } op main() {}")
            .is_ok()
    );
    assert!(
        check_program(
            "op f(b: bool) -> i32 { wenn b { 1 } anners { 2 } } op main() -> i32 { f(ja) + f(nee) }"
        )
        .is_ok()
    );
}


/// Parses and annotates the program `input` and returns the annotated body of its first function
fn annotated_body(input: &str) -> Result<Node<'_, Option<Annotation>>, String>
{
    let mut program = parser::parse_prog::<Option<Annotation>>(input, "").expect("Parsing failed");

    program
        .annotate(&Rc::new(Env::default()))
        .map_err(|(_, msg)| msg)?;

    Ok(program.functions.remove(0).body)
}


fn deref<'a>(val: Node<'a, Option<Annotation>>) -> Node<'a, Option<Annotation>>
{
    unaop(Unaop::Deref, val)
}


#[test]
fn auto_deref()
{
    let main = "op main() {}";

    // A reference is dereferenced where the value it points to is expected
    assert_eq!(
        annotated_body(&format!("op f(a: &u32) {{ sett x: u32 = a; }} {main}")),
        Ok(chain![decl("x", "u32", deref(binding("a"))), nop()])
    );
    assert_eq!(
        annotated_body(&format!("op f(a: &u32) -> u32 {{ a }} {main}")),
        Ok(deref(chain![binding("a")]))
    );
    assert_eq!(
        annotated_body(&format!(
            "op f(a: &u32) {{ g(a); }} op g(b: u32) {{}} {main}"
        )),
        Ok(chain![call("g", vec![deref(binding("a"))]), nop()])
    );
    assert_eq!(
        annotated_body(&format!("op f(a: &bool) {{ wenn a {{}}; }} {main}")),
        Ok(chain![
            if_(deref(chain![binding("a")]), chain![], vec![], None),
            nop()
        ])
    );

    // References to references are dereferenced as often as needed
    assert_eq!(
        annotated_body(&format!(
            "op f(a: &&u32) {{ sett x: u32 = a; sett y: &u32 = a; }} {main}"
        )),
        Ok(chain![
            decl("x", "u32", deref(deref(binding("a")))),
            decl("y", ref_type("u32"), deref(binding("a"))),
            nop()
        ])
    );

    // A reference is not dereferenced if the reference itself is expected
    assert_eq!(
        annotated_body(&format!(
            "op f(a: &u32) -> &u32 {{ sett x: &u32 = a; x }} {main}"
        )),
        Ok(chain![
            decl("x", ref_type("u32"), binding("a")),
            binding("x")
        ])
    );

    // Only references are dereferenced, and only to the type they point to
    assert_eq!(
        annotated_body(&format!("op f(a: &u32) {{ sett x: i32 = a; }} {main}")),
        Err("The value of \"x\" has to be of type i32, but is of type &u32".into())
    );
    assert!(annotated_body(&format!("op f(a: u32) {{ sett x: &u32 = a; }} {main}")).is_err());
    assert!(annotated_body(&format!("op f(a: &u32) -> i32 {{ a }} {main}")).is_err());

    // Operators do not dereference their operands
    assert!(annotated_body(&format!("op f(a: &u32) -> u32 {{ a + 1 }} {main}")).is_err());
}


#[test]
fn references()
{
    assert_eq!(kind_of("&1"), Ok(Kind::Ref(&Kind::I32)));
    assert_eq!(kind_of("&&ja"), Ok(Kind::Ref(&Kind::Ref(&Kind::Bool))));
    assert_eq!(kind_of("sett a: u64 = 1; &a"), Ok(Kind::Ref(&Kind::U64)));
    assert_eq!(kind_of("&(1 + 2)"), Ok(Kind::Ref(&Kind::I32)));

    // Literals take the type the expected reference points to
    assert_eq!(
        kind_of("sett a: &u64 = &4000000000; a"),
        Ok(Kind::Ref(&Kind::U64))
    );
    assert_eq!(
        kind_of("sett a: &&f64 = &&1f; a"),
        Ok(Kind::Ref(&Kind::Ref(&Kind::F64)))
    );
    assert!(kind_of("sett a: &u32 = &4294967296").is_err());

    // A reference is dereferenced automatically, so a new reference can be used as a value right away
    assert_eq!(kind_of("sett a: u64 = &1; a"), Ok(Kind::U64));

    // The referenced value has to have the right type
    assert!(kind_of("sett a: u32 = 1; sett b: &u64 = &a").is_err());
    assert!(kind_of("sett a: &u32 = &ja").is_err());

    // There are no references to none
    assert!(kind_of("&keenop").is_err());
    assert!(kind_of("&(1;)").is_err());
}


#[test]
fn writing_through_references()
{
    // A write evaluates to its target, like an assignment
    assert_eq!(
        kind_of("sett a: &u32 = &1; a &= 5"),
        Ok(Kind::Ref(&Kind::U32))
    );
    assert_eq!(
        kind_of("sett a: &u32 = &1; sett b: u32 = 2; a &= b + 1; a"),
        Ok(Kind::Ref(&Kind::U32))
    );

    // The written value has to be of the type the reference points to
    assert!(kind_of("sett a: &u32 = &1; a &= ja").is_err());
    assert!(kind_of("sett a: &u32 = &1; a &= 4294967296").is_err());

    // A reference to a reference is only dereferenced once, so a reference is written into it
    assert!(kind_of("sett a: &&u32 = &&1; a &= &5").is_ok());
    assert!(kind_of("sett a: &&u32 = &&1; a &= 5").is_err());

    // Only references can be written through, but they do not have to be assignable
    assert!(kind_of("sett a: u32 = 1; a &= 2").is_err());
    assert!(kind_of("&1 &= 2").is_ok());
}


#[test]
fn casts_dereference()
{
    let main = "op main() {}";

    // A cast dereferences until the value has the target type
    assert_eq!(
        annotated_body(&format!("op f(a: &u32) {{ a as u32; }} {main}")),
        Ok(chain![cast(deref(binding("a")), "u32"), nop()])
    );
    assert_eq!(
        annotated_body(&format!("op f(a: &&u32) {{ a as &u32; a as u32; }} {main}")),
        Ok(chain![
            cast(deref(binding("a")), ref_type("u32")),
            cast(deref(deref(binding("a"))), "u32"),
            nop()
        ])
    );

    // ... or is no reference anymore, then it is a normal cast
    assert_eq!(
        annotated_body(&format!("op f(a: &u32) {{ a as f64; }} {main}")),
        Ok(chain![cast(deref(binding("a")), "f64"), nop()])
    );

    // A reference is not dereferenced if it already has the target type
    assert_eq!(
        annotated_body(&format!("op f(a: &u32) {{ a as &u32; }} {main}")),
        Ok(chain![cast(binding("a"), ref_type("u32")), nop()])
    );

    // References can not be cast to other references, the error shows the original type
    assert_eq!(
        annotated_body(&format!("op f(a: &u32) {{ a as &u64; }} {main}")),
        Err("Cannot cast a value of type &u32 to &u64".into())
    );
    assert!(annotated_body(&format!("op f(a: &u32) {{ a as bool; }} {main}")).is_err());
    assert!(annotated_body(&format!("op f(a: u32) {{ a as &u32; }} {main}")).is_err());

    // Values can be read from a reference inside of expressions
    assert_eq!(
        kind_of("sett a: &u32 = &1; a &= 1 + a as u32; a as u32"),
        Ok(Kind::U32)
    );
    assert!(kind_of("sett a: &u32 = &1; a &= 1 + a").is_err());
}
