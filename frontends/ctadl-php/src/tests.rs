use super::*;

fn import_str(src: &str) -> ProgramInfo {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.php");
    std::fs::write(&path, src).unwrap();
    import_php(&path).unwrap().program_info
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
        let info = import_php(&p)
            .unwrap_or_else(|e| panic!("{}: {e}", p.display()))
            .program_info;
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

/// A write to `$r` after `$r = &$a['k']` writes `$a['k']` too, up to the end of the block that
/// holds the reference assignment.
#[test]
fn a_reference_assignment_binds_to_the_end_of_its_block() {
    let info = import_str(
        "<?php function f($c, $t, $u) {
             $a = ['k' => 1];
             if ($c) { $r = &$a['k']; $r = $t; }
             $r = $u;
             return $a;
         }",
    );
    let f = ir(&info, "f");
    assert!(f.contains("store %a.k := %t"), "{f}");
    assert!(!f.contains("store %a.k := %u"), "{f}");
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
            // No class in the hierarchy runs `other`: it is called by name, and, since `Magic`
            // declares `__call`, through `__call` too.
            s(&["other"]),
            s(&["lua-call __call"]),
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

/// `new $c(...)` creates each class the source says `$c` can name, calling each one's
/// constructor; when it cannot say, the value is untagged and no constructor is called.
#[test]
fn a_computed_class_name_creates_each_class_it_can_name() {
    let info = import_str(
        "<?php
         class Fs_A { function __construct($x) {} function d() {} }
         class Fs_B { function __construct($x) {} function d() {} }
         abstract class Fs_Base { function __construct($x) {} }
         class Other { function __construct($x) {} function d() {} }
         function lit() { $c = 'Fs_A'; $o = new $c(1); $o->d(); }
         function pattern($k) { $k = \"fs_$k\"; $o = new $k(1); $o->d(); }
         function choice($f) { $c = $f ? Fs_A::class : '\\\\Other'; new $c(1); }
         function branch($f) { if ($f) { $c = 'Fs_A'; } else { $c = 'Fs_B'; } new $c(1); }
         function looped() { $c = 'Fs_A'; while (g()) { new $c(1); $c = h(); } }
         function param($c) { new $c(1); }
         function shared() { $c = 'Fs_A'; $f = function () use (&$c) { $c = 'Other'; }; new $c(1); }
         function nomatch($k) { $c = \"Nope_$k\"; new $c(1); }
         function computed($a, $b) { $c = $a . $b; new $c(1); }",
    );
    info.program.verify().unwrap();
    let s = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(
        calls(&info, "lit"),
        [s(&["Fs_A::__construct"]), s(&["Fs_A::d"])]
    );
    // A name with a computed part matches every instantiable class the import declares.
    assert_eq!(
        calls(&info, "pattern"),
        [
            s(&["Fs_A::__construct", "Fs_B::__construct"]),
            s(&["Fs_A::d", "Fs_B::d"])
        ]
    );
    assert_eq!(
        calls(&info, "choice"),
        [s(&["Fs_A::__construct", "Other::__construct"])]
    );
    assert!(ir(&info, "choice").contains("lua<Other>"));
    // Only a plain assignment in a statement list enclosing the `new` counts, with nothing
    // between them or around them in a loop that may write the name.
    assert_eq!(calls(&info, "branch"), Vec::<Vec<String>>::new());
    assert_eq!(calls(&info, "looped"), [s(&["g"]), s(&["h"])]);
    for f in ["param", "shared", "nomatch", "computed"] {
        assert_eq!(calls(&info, f), Vec::<Vec<String>>::new(), "{f}");
    }
}

/// `$f(...)`, `call_user_func` and `call_user_func_array` call each function the source says the
/// callable string can name; when it cannot say, the call stays a call through a value or of
/// the external `call_user_func`.
#[test]
fn a_callable_string_calls_each_function_it_can_name() {
    let info = import_str(
        "<?php
         namespace N;
         function cb_a($x) {}
         function cb_b($x) {}
         class K { static function m($x) {} }
         function lit() { $f = 'N\\\\cb_a'; $f(1); }
         function pattern($k) { $f = \"n\\\\cb_$k\"; $f(1); }
         function builtin($f) { $f = $f ? 'strval' : 'N\\\\cb_b'; $f(1); }
         function user() { call_user_func('n\\\\CB_A', 1); call_user_func_array('strval', [1]); }
         function relative() { call_user_func('cb_a', 1); }
         function param($f) { $f(1); call_user_func($f, 1); }
         function method() { call_user_func('N\\\\K::m', 1); }
         function packed($a) { call_user_func_array('N\\\\cb_a', $a); }
         function nomatch($k) { $f = \"nope_$k\"; $f(1); }",
    );
    info.program.verify().unwrap();
    let s = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(calls(&info, "N\\lit"), [s(&["N\\cb_a"])]);
    // A name with a computed part matches every function the import defines.
    assert_eq!(calls(&info, "N\\pattern"), [s(&["N\\cb_a", "N\\cb_b"])]);
    // A name the import does not define is an external, named from the global namespace.
    assert_eq!(calls(&info, "N\\builtin"), [s(&["N\\cb_b", "strval"])]);
    assert_eq!(calls(&info, "N\\user"), [s(&["N\\cb_a"]), s(&["strval"])]);
    assert_eq!(calls(&info, "N\\relative"), [s(&["cb_a"])]);
    for f in ["param", "nomatch"] {
        let body = ir(&info, &format!("N\\{f}"));
        assert!(body.contains("funcptr-call"), "{f}: {body}");
    }
    assert_eq!(calls(&info, "N\\param"), [s(&["call_user_func"])]);
    assert_eq!(calls(&info, "N\\method"), [s(&["call_user_func"])]);
    assert_eq!(calls(&info, "N\\packed"), [s(&["call_user_func_array"])]);
}

/// Inside a `foreach` over an array literal, the loop variable is one of the elements, so a
/// callable string or class name built from it names only what the elements spell out.
#[test]
fn a_foreach_over_an_array_literal_names_only_its_elements() {
    let info = import_str(
        "<?php
         function is_a1() {} function is_b1() {} function is_c1() {}
         class Fe_A {} class Fe_B {} class Fe_C {}
         function each() {
             foreach (array('a1', 'b1') as $t) { $f = 'is_' . $t; if (call_user_func($f)) { break; } }
         }
         function keyed() { foreach (['x' => 'A1'] as $k => $t) { $f = 'is_' . $t; $f(); } }
         function colon() { foreach (['a1'] as $t): $f = 'is_' . $t; $f(); endforeach; }
         function classes() { foreach (['Fe_A', 'Fe_B'] as $c) { new $c(); } }
         function key() { foreach (['a1'] as $t => $v) { $f = 'is_' . $t; $f(); } }
         function written() { foreach (['a1'] as $t) { $t = g(); $f = 'is_' . $t; $f(); } }
         function inner() { foreach (['a1'] as $t) { while (g()) { $f = 'is_' . $t; $f(); $t = h(); } } }
         function by_ref() { foreach (['a1'] as &$t) { $f = 'is_' . $t; $f(); } }
         function spread($a) { foreach (['a1', ...$a] as $t) { $f = 'is_' . $t; $f(); } }
         function param($a) { foreach ($a as $t) { $f = 'is_' . $t; $f(); } }",
    );
    info.program.verify().unwrap();
    let s = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(calls(&info, "each"), [s(&["is_a1", "is_b1"])]);
    assert_eq!(calls(&info, "keyed"), [s(&["is_a1"])]);
    assert_eq!(calls(&info, "colon"), [s(&["is_a1"])]);
    assert!(ir(&info, "classes").contains("lua<Fe_A>"));
    assert!(ir(&info, "classes").contains("lua<Fe_B>"));
    assert!(!ir(&info, "classes").contains("lua<Fe_C>"));
    // Otherwise the loop variable is any string, and the name matches every function.
    let all = s(&["is_a1", "is_b1", "is_c1"]);
    assert_eq!(calls(&info, "written"), [s(&["g"]), all.clone()]);
    assert_eq!(calls(&info, "inner"), [s(&["g"]), all.clone(), s(&["h"])]);
    for f in ["key", "by_ref", "spread", "param"] {
        assert_eq!(calls(&info, f), vec![all.clone()], "{f}");
    }
}

/// A property every write of which in the import is `new` (or `null`) holds those classes, so a
/// call on it is direct; any other write leaves it to name dispatch.
#[test]
fn a_property_written_only_new_holds_that_class() {
    let info = import_str(
        "<?php
         class Ftp { function mdel($f) {} }
         class Other { function mdel($f) {} }
         enum Suit { case A; }
         function fill(&$x) {}
         class Fs {
             public $ftp;
             public $def = Suit::A;
             function __construct(public $prom) {
                 $this->ftp = new Ftp();
                 $this->both = new Ftp();
                 $this->nulled = null;
                 $this->nulled = new Ftp();
                 $c = 'Ftp';
                 $this->computed = new $c();
                 $this->lazy ??= new Ftp();
                 $this->any = new Ftp();
                 $this->any = g();
                 $this->ref = new Ftp();
                 $r = &$this->ref;
                 [$this->listed] = h();
                 fill($this->arg);
                 $this->pat_x = new Ftp();
                 $this->def = new Ftp();
                 $this->prom = new Ftp();
             }
             function go() {
                 $this->ftp->mdel(1);
                 $this->both->mdel(1);
                 $this->nulled->mdel(1);
                 $this->computed->mdel(1);
                 $this->lazy->mdel(1);
                 $this->any->mdel(1);
                 $this->ref->mdel(1);
                 $this->listed->mdel(1);
                 $this->arg->mdel(1);
                 $this->pat_x->mdel(1);
                 $this->def->mdel(1);
                 $this->prom->mdel(1);
             }
         }
         function elsewhere($o, $k) { $o->both = new Other(); $o->{'pat_' . $k} = 1; }
         class Dyn { function set($k, $v) { $this->$k = $v; } function go() { $this->ftp->mdel(1); } }
         class Magic { function __set($n, $v) {} function go() { $this->ftp->mdel(1); } }",
    );
    info.program.verify().unwrap();
    let s = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let by_name = s(&["lua-call mdel"]);
    let go = calls(&info, "Fs::go");
    assert_eq!(
        go[..5],
        [
            s(&["Ftp::mdel"]),
            // Written `new` of two classes, by any receiver.
            s(&["Ftp::mdel", "Other::mdel"]),
            s(&["Ftp::mdel"]),
            // A `new $c` whose class the source spells out, and `??=`.
            s(&["Ftp::mdel"]),
            s(&["Ftp::mdel"]),
        ]
    );
    // Also written a call's value, a reference, by `list()`, as a by-reference argument, under a
    // computed name that may be `pat_x`, with a default that names a constant, and as an untyped
    // promoted parameter.
    assert_eq!(go[5..], vec![by_name.clone(); 7]);
    // A class whose properties are written under any name, or handled by `__set`.
    assert_eq!(calls(&info, "Dyn::go"), calls(&info, "Magic::go"));
    assert_eq!(calls(&info, "Magic::go"), [by_name]);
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
    let info = import_php(dir.path()).unwrap().program_info;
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

/// Node kinds lowered for their operands only, and dropped writes to a whole superglobal, are
/// each one counted notification per import, not one per site.
#[test]
fn unhandled_syntax_is_counted_in_notifications() {
    use ctadl_import::notifications::{SYNTAX_NOT_LOWERED, property, property_u64};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.php");
    std::fs::write(
        &path,
        "<?php declare(strict_types=1);
         function g() { yield $_GET['a']; yield 'k' => [1]; }
         a: goto a;
         $_POST = []; $_GET = [];",
    )
    .unwrap();
    let notes = import_php(&path).unwrap().notifications;
    let found: Vec<_> = notes.of(&SYNTAX_NOT_LOWERED).collect();
    assert_eq!(found.len(), 2, "{found:#?}");
    let by_message = |id: &str| {
        *found
            .iter()
            .find(|n| n.message.id.as_deref() == Some(id))
            .unwrap_or_else(|| panic!("no `{id}` notification in {found:#?}"))
    };
    let kinds = by_message("kinds");
    // Each unhandled node counts once: its operands (the directive, the label name, the
    // key-value pair) are not counted under it.
    assert_eq!(
        property(kinds, "kinds").unwrap(),
        &serde_json::json!({
            "declare_statement": 1,
            "goto_statement": 1,
            "named_label_statement": 1,
            "yield_expression": 2,
        }),
    );
    assert_eq!(property_u64(kinds, "count"), Some(5));
    assert_eq!(
        property_u64(by_message("wholeGlobalWrites"), "count"),
        Some(2)
    );

    // A comment is not counted, even one first inside a condition's parentheses.
    let clean = tempfile::tempdir().unwrap();
    let path = clean.path().join("t.php");
    std::fs::write(&path, "<?php if (/* c */ $_GET['a']) { echo $_GET['a']; }").unwrap();
    let notes = import_php(&path).unwrap().notifications;
    assert!(notes.is_empty(), "{notes:#?}");
}

/// `exit`/`die`, with or without an argument, ends its block with `unreachable`: the code after
/// it is unreachable from the function's entry. As the right operand of a short-circuit operator
/// or an arm of `?:` it stops only its own branch.
#[test]
fn exit_or_die_ends_its_block() {
    for (stop, echoes_reached) in [
        ("exit;", 1),
        ("exit();", 1),
        ("exit(1);", 1),
        ("EXIT;", 1),
        ("die;", 1),
        ("die('x');", 1),
        ("Die();", 1),
        ("$a or die();", 2),
        ("$a || die;", 2),
        ("$f = fopen('x', 'r') or die('no');", 2),
        ("$b = $a ?: die('no');", 2),
        ("$b = $a ? die('no') : 1;", 2),
        ("$b = $a ?? die('no');", 2),
        ("$b = $a ? die('no') : exit(1);", 1),
    ] {
        let info = import_str(&format!(
            "<?php function f($a) {{ echo 'before'; {stop} echo $a; }}"
        ));
        let f = function(&info, "f");
        let mut reached = BTreeSet::new();
        let mut todo = vec![BasicBlockIdx::START_BLOCK];
        while let Some(b) = todo.pop() {
            if reached.insert(b) {
                todo.extend(f.blocks[b].successors());
            }
        }
        let calls = |b: &BasicBlockIdx, callee: &str| {
            f.blocks[*b]
                .statements
                .iter()
                .filter(|s| matches!(&s.kind, StatementKind::CallAssign { style: CallStyle::DirectCall { call_edges: CallEdges::Explicit(e) }, .. } if e.iter().any(|n| n.eq_ignore_ascii_case(callee))))
                .count()
        };
        let n: usize = reached.iter().map(|b| calls(b, "echo")).sum();
        assert_eq!(
            n,
            echoes_reached,
            "{stop}: the echoes reachable:\n{}",
            ir(&info, "f")
        );
        let stops: Vec<_> = reached
            .iter()
            .filter(|b| calls(b, "exit") + calls(b, "die") > 0)
            .collect();
        assert!(!stops.is_empty() || stop.starts_with("die;") || stop.contains("|| die;"));
        for b in stops {
            assert_eq!(
                f.blocks[*b].terminator().kind,
                TerminatorKind::Unreachable,
                "{stop}:\n{}",
                ir(&info, "f")
            );
        }
    }
}

#[test]
#[ignore = "red: phase 7"]
fn a_superglobal_has_no_declaration_span() {
    let src = "<?php function f() { $a = $_GET['a']; global $x; static $s = 0; echo $a; }";
    let info = import_str(src);
    let span = |name: &str| {
        let g = info
            .program
            .global_named(name)
            .unwrap_or_else(|| panic!("no global {name}"));
        info.program.globals[g].span
    };
    // `global $x` names `$GLOBALS.x`, so it declares `GLOBALS`.
    assert_eq!(span("_GET"), None, "_GET");
    assert_eq!(span("GLOBALS"), None, "GLOBALS");
    let id = span("f::static").expect("f::static has a span");
    let (_, s) = info
        .source_info
        .resolve(id)
        .expect("f::static's span resolves");
    let at = source_info::offset_to_line_column(
        &source_info::LineMap::from_bytes(src.as_bytes()),
        s.start,
    );
    // The declaration `$s = 0` of `static $s = 0;`: line 1, 0-based column 56.
    assert_eq!((at.line, at.column), (1, 56));
    assert_eq!(&src[s.start as usize..][..6], "$s = 0");
}
