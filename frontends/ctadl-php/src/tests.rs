use super::*;

fn import_str(src: &str) -> ProgramInfo {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.php");
    std::fs::write(&path, src).unwrap();
    import_php(&path).unwrap()
}

/// Every regression case parses, lowers and verifies.
#[test]
fn regression_cases_lower_and_verify() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../nightly/tests/php");
    let mut n = 0;
    for e in std::fs::read_dir(&dir).unwrap() {
        let p = e.unwrap().path();
        if p.extension().and_then(|e| e.to_str()) != Some("php") {
            continue;
        }
        let info = import_php(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
        if let Err(e) = info.program.verify() {
            panic!("{}: {e:?}", p.display());
        }
        n += 1;
    }
    assert!(n > 0);
}

fn function<'p>(info: &'p ProgramInfo, name: &str) -> &'p FunctionData {
    info.program
        .functions
        .iter()
        .find(|f| f.name == name)
        .unwrap_or_else(|| panic!("no function {name}"))
}

/// The IR text of function `name`, with globals and locals spelled by name.
fn ir(info: &ProgramInfo, name: &str) -> String {
    let f = function(info, name);
    let mut text = f.to_string();
    // Highest index first, so `$#1` does not rewrite the front of `$#12`.
    for (i, g) in info.program.globals.iter_enumerated().rev() {
        text = text.replace(&format!("$#{}", i.index()), &format!("${}", g.name));
    }
    for (i, l) in f.locals.iter_enumerated().rev() {
        text = text.replace(&format!("%L{}", i.index()), &format!("%{}", l.name));
    }
    text
}

#[test]
fn a_superglobal_element_is_a_field_of_its_global() {
    let info = import_str("<?php $a = $_GET['id']; echo $a;");
    let main = ir(&info, "__php_main__::t.php");
    assert!(main.contains("$_GET.id"), "{main}");
    assert!(main.contains("direct-call echo("), "{main}");
}

/// Assigning a whole superglobal, or passing one by reference, writes nothing: a global is never
/// rebound (G4), and its elements stay sources.
#[test]
fn a_whole_superglobal_is_never_rebound() {
    let info = import_str(
        "<?php $_POST = array_map('trim', $_POST);
         function f(&$a) { $a = []; }
         f($_GET);
         echo $_POST['x'];",
    );
    info.program.verify().unwrap();
    let main = ir(&info, "__php_main__::t.php");
    assert!(main.contains("$_POST.x"), "{main}");
}

#[test]
fn global_declarations_and_globals_array_name_one_slot() {
    let info = import_str(
        "<?php $g = $_GET['x'];
         function a() { global $g; return $g; }
         function b() { return $GLOBALS['g']; }
         function c() { global $unused; }
         echo a();",
    );
    assert!(ir(&info, "a").contains("$GLOBALS.g"));
    assert!(ir(&info, "b").contains("$GLOBALS.g"));
    let main = ir(&info, "__php_main__::t.php");
    // Top level stores the global and re-reads it after a call.
    assert!(main.contains("store $GLOBALS.g"), "{main}");
    assert!(main.contains("= $GLOBALS.g"), "{main}");
    // It re-reads only the globals it names.
    assert!(!main.contains("$GLOBALS.unused"), "{main}");
}

#[test]
fn a_by_reference_parameter_is_passed_in_a_cell() {
    let info = import_str(
        "<?php function fill(&$out, $v) { $out = $v; }
         $x = 'a'; fill($x, $_GET['y']); echo $x;",
    );
    let fill = ir(&info, "fill");
    assert!(fill.contains("@p0.%ref"), "{fill}");
    let main = ir(&info, "__php_main__::t.php");
    assert!(main.contains(".%ref"), "{main}");
}

#[test]
fn an_undefined_callee_is_declared_with_its_widest_arity() {
    let info = import_str("<?php exec('a'); exec('a', $o, $r);");
    let exec = function(&info, "exec");
    assert!(exec.blocks.is_empty());
    assert_eq!(exec.params.parameters.len(), 3);
}

/// The callees of each call `name` makes, in order: a direct call's explicit edges, or
/// `lua-call <method>` for a call left to name dispatch.
fn calls(info: &ProgramInfo, name: &str) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    for b in function(info, name).blocks.iter() {
        for s in b.statements.iter() {
            match &s.kind {
                StatementKind::CallAssign {
                    style:
                        CallStyle::DirectCall {
                            call_edges: CallEdges::Explicit(edges),
                        },
                    ..
                } => {
                    let mut edges: Vec<String> = edges.iter().cloned().collect();
                    edges.sort();
                    out.push(edges);
                }
                StatementKind::CallAssign {
                    style: CallStyle::LuaCall { method, .. },
                    ..
                } => out.push(vec![format!("lua-call {method}")]),
                _ => {}
            }
        }
    }
    out
}

/// A method call whose receiver class the front end knows calls the methods that class and its
/// subclasses run for that name; any other receiver is dispatched by name.
#[test]
fn a_method_call_on_a_known_class_calls_its_hierarchys_methods() {
    let info = import_str(
        "<?php
         trait T { function m() { return 1; } }
         class P {
             private P $dep;
             function m() { return 0; }
             function go() { return $this->m(); }
             static function s() {}
             function late() { return static::s(); }
             function own() { return self::s(); }
         }
         class C extends P { use T; static function s() {} }
         interface I { function run($v); }
         class R1 implements I { function run($v) {} }
         abstract class R2 implements I {}
         class R3 extends R2 { function run($v) {} }
         class Magic extends P { function __call($n, $a) {} }
         function f(I $i, ?P $p, $u, $w) {
             $i->run(1);
             $p->go();
             $u->go();
             $x = new C();
             $x->go();
             $y = null;
             $y = new P();
             $y->go();
             $w = new P();
             $w = g();
             $w->go();
             (new R1())->run(2);
             $i->other();
         }
         function h(P $p) { $p->dep->go(); }
         function helper() {}
         $o = new P(); $o->run(1); $o->helper(3);",
    );
    info.program.verify().unwrap();
    let s = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    // `$this` in `P` is a `P`, a `C` (whose trait's `m` wins over the inherited one) or a
    // `Magic`, which inherits `P::m`.
    assert_eq!(calls(&info, "P::go"), [s(&["P::m", "T::m"])]);
    // `static::` is late bound; `self::` is not.
    assert_eq!(calls(&info, "P::late"), [s(&["C::s", "P::s"])]);
    assert_eq!(calls(&info, "P::own"), [s(&["P::s"])]);
    assert_eq!(
        calls(&info, "f"),
        [
            // A parameter declared as an interface: every implementation, abstract ones left out.
            s(&["R1::run", "R3::run"]),
            // A nullable class parameter.
            s(&["P::go"]),
            // An untyped parameter is dispatched by name.
            s(&["lua-call go"]),
            // A local only ever assigned `new C` (or null) is a `C`, and no subclass.
            s(&["P::go"]),
            s(&["P::go"]),
            // A local assigned anything else is not known, whatever else it holds.
            s(&["g"]),
            s(&["lua-call go"]),
            s(&["R1::run"]),
            // No class in the hierarchy runs `other`: it is called by name.
            s(&["other"]),
        ]
    );
    // A typed property names its class.
    assert_eq!(calls(&info, "h"), [s(&["P::go"])]);
    let main = calls(&info, "__php_main__::t.php");
    // `P` has no `run`, so the call is by name; an undeclared method named like a free function
    // is an external of its own.
    assert!(main.contains(&s(&["lua-call run"])), "{main:?}");
    assert!(main.contains(&s(&["%method::helper"])), "{main:?}");
    let main = ir(&info, "__php_main__::t.php");
    assert!(main.contains("lua<P>"), "{main}");
    let Dispatch::Lua { methods, .. } = &info.vmt.dispatch else {
        panic!("expected the name-dispatch table");
    };
    assert!(
        methods
            .iter()
            .any(|(c, m, f)| &**c == "R1" && &**m == "run" && &**f == "R1::run")
    );
}

#[test]
fn a_name_defined_twice_is_renamed_not_merged() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.php"), "<?php function helper() {}").unwrap();
    std::fs::write(dir.path().join("b.php"), "<?php function helper() {}").unwrap();
    // A call the front end cannot resolve (`C` inside `namespace N` names `N\C`, and `use` is not
    // followed) still names `C::m`, which `c.php` defines: it calls that, not a new external.
    std::fs::write(
        dir.path().join("c.php"),
        "<?php class C { static function m() {} }",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("d.php"),
        "<?php namespace N; use C; function f() { return C::m(); }",
    )
    .unwrap();
    let info = import_php(dir.path()).unwrap();
    info.program.verify().unwrap();
    let names: Vec<&str> = info
        .program
        .functions
        .iter()
        .map(|f| f.name.as_str())
        .collect();
    assert!(names.contains(&"helper"), "{names:?}");
    assert!(names.contains(&"helper%1"), "{names:?}");
    assert!(names.contains(&"__php_main__::a.php"), "{names:?}");
}

#[test]
fn a_closure_is_a_function_pointer_and_its_captures_live_in_its_global() {
    let info = import_str("<?php $t = 1; $f = function () use ($t) { return $t; }; $f();");
    let closure = info
        .program
        .functions
        .iter()
        .find(|f| f.name.starts_with("{closure}@t.php:1:"))
        .expect("the closure is lowered");
    let body = closure.to_string();
    assert!(body.contains(".t"), "{body}");
    let main = ir(&info, "__php_main__::t.php");
    assert!(main.contains(&format!("ptr<{}>", closure.name)), "{main}");
    assert!(main.contains("funcptr-call"), "{main}");
}
