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

#[test]
fn smoke() {
    let info = import_str("<?php $a = $_GET['x']; echo $a;");
    info.program.verify().unwrap();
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

#[test]
fn a_method_call_dispatches_by_name_when_a_class_declares_it() {
    let info = import_str(
        "<?php class A { function run($v) { echo $v; } }
         function helper() {}
         $o = new A(); $o->run(1); $o->other(2); $o->helper(3);",
    );
    info.program.verify().unwrap();
    let main = ir(&info, "__php_main__::t.php");
    assert!(main.contains("lua-call"), "{main}");
    assert!(main.contains("lua<A>"), "{main}");
    assert!(main.contains("direct-call other("), "{main}");
    // An undeclared method named like a free function is an external of its own.
    assert!(main.contains("direct-call %method::helper("), "{main}");
    let Dispatch::Lua { methods, .. } = &info.vmt.dispatch else {
        panic!("expected the name-dispatch table");
    };
    assert!(
        methods
            .iter()
            .any(|(c, m, f)| &**c == "A" && &**m == "run" && &**f == "A::run")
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
