/*! Unit tests for the DSL: syntax, checking, and the migrator.

Engine behaviour that needs a program lives in `tests/portcullis.rs`, which builds one.
*/

use super::*;
use crate::models::portcullis::ast::*;

fn parse(text: &str) -> Program {
    match parse::parse_program(text) {
        Ok(p) => p,
        Err(e) => panic!("{}", e.render(std::path::Path::new("test.ctadl"), text)),
    }
}

fn check_err(text: &str) -> String {
    match PortcullisFile::from_text("test.ctadl", text) {
        Ok(_) => panic!("expected an error from:\n{text}"),
        Err(e) => e.to_string(),
    }
}

fn check_ok(text: &str) -> PortcullisFile {
    match PortcullisFile::from_text("test.ctadl", text) {
        Ok(f) => f,
        Err(e) => panic!("{e}"),
    }
}

/// An endpoint's kinds, named.
fn kinds(names: &[&str]) -> Vec<crate::facts::Label> {
    names
        .iter()
        .map(|n| crate::facts::Label((*n).into()))
        .collect()
}

// ---------------------------------------------------------------------------
// Syntax
// ---------------------------------------------------------------------------

#[test]
fn parses_example_rules() {
    let program = parse(
        r#"
        // Flows java.net.URL.openConnection's "this" argument to return and sets return source
        source(F::return), propagation(F::return <- F::arg(0)) :-
          fun(F, name = "openConnection", parent = "Ljava/net/URL;");

        propagation(F::return <- F::arg(0)) :-
          fun(F,
            name in {"getAbsolutePath","getAbsoluteFile","getCanonicalFile"},
            parent = "Ljava/io/File;");

        sink(F::arg(I)) :- fun(F), param(F, I);

        // One path from some source to some sink.
        query(source -> sink);
        // One path for each source that reaches a sink.
        query(each source -> sink);

        access_paths(".next.next.next");

        // One path for each sink that is reached.
        query(source -> each sink);
        // One path for each connected pair.
        query(each source -> each sink);
        // Restricted by kind, and named.
        query(each source(kind = "UserInput") -> sink(kind in {"CommandInjection", "SqlInjection"}),
              name = "injection");

        // A sanitizer takes a `return` or argument port, with an access path, anchored at a
        // function or at a call site.
        sanitizer(F::return) :- fun(F, name = "esc");
        sanitizer(F::arg(0).f) :- fun(F, name = "esc");
        sanitizer(F::arg(_)) :- fun(F, name = "esc");
        sanitizer(F::arg(I)) :- fun(F, name = "esc"), param(F, I);
        sanitizer(S::return) :- fun(C, name = "main"), callsite(C, S, callee_string = "esc");
        "#,
    );
    assert_eq!(program.rules.len(), 9);
    assert_eq!(program.rules[0].heads.len(), 2);
    assert!(
        matches!(
            program.rules[0].heads[0].kind,
            HeadKind::Source { label: None, .. }
        ),
        "a head without 'kind' has none"
    );
    assert!(program.rules[3].body.is_empty(), "a bare head is a fact");
    assert_eq!(program.rules[3].index, 3, "a query takes no rule position");

    let forms: Vec<(bool, bool)> = program
        .queries
        .iter()
        .map(|q| (q.source.each, q.sink.each))
        .collect();
    assert_eq!(
        forms,
        vec![
            (false, false),
            (true, false),
            (false, true),
            (true, true),
            (true, false)
        ]
    );
    for q in &program.queries[..4] {
        assert!(q.name.is_none());
        assert!(q.source.kinds.is_empty() && q.sink.kinds.is_empty());
    }
    let named = &program.queries[4];
    assert_eq!(named.name.as_deref(), Some("injection"));
    assert_eq!(
        named.source.kinds,
        vec![KindConstraint::Eq("UserInput".to_string())]
    );
    assert_eq!(
        named.sink.kinds,
        vec![KindConstraint::In(vec![
            "CommandInjection".to_string(),
            "SqlInjection".to_string()
        ])]
    );
    assert!(
        named.source.selects(&kinds(&["UserInput"])) && !named.source.selects(&kinds(&["Other"]))
    );
    assert!(
        !named.source.selects(&[]),
        "a constraint never selects an endpoint without a kind"
    );
    assert!(
        program.queries[0].source.selects(&[]),
        "a bare side selects every endpoint"
    );
    assert!(
        named.sink.selects(&kinds(&["SqlInjection"]))
            && !named.sink.selects(&kinds(&["UserInput"]))
    );

    let ports: Vec<(&PortExpr, &Head)> = program.rules[4..]
        .iter()
        .map(|rule| {
            assert_eq!(rule.heads.len(), 1);
            let head = &rule.heads[0];
            match &head.kind {
                HeadKind::Sanitizer { port } => (port, head),
                other => panic!("expected a sanitizer, got {other:?}"),
            }
        })
        .collect();
    assert_eq!(ports[0].1.kind.relation_name(), "sanitizer");
    assert!(matches!(ports[0].0.port.base, PortBase::Return));
    assert!(ports[0].0.port.path.is_empty());
    assert!(matches!(ports[1].0.port.base, PortBase::Arg(0)));
    assert_eq!(
        ports[1].0.port.path,
        vec![ctadl_ir::cir::PathSegment::field("f")]
    );
    assert!(matches!(ports[2].0.port.base, PortBase::AnyArg));
    assert!(matches!(&ports[3].0.port.base, PortBase::ArgVar(v) if v == "I"));
    assert!(matches!(ports[4].0.port.base, PortBase::Return));
    assert!(
        matches!(&ports[4].0.anchor, Some(Term::Var(v)) if v == "S"),
        "anchored at the call site: {:?}",
        ports[4].0.anchor
    );
    for rule in &program.rules[4..] {
        assert_eq!(
            rule.phases(),
            (false, true),
            "a sanitizer is read at query time"
        );
    }
}

/// A query has one spelling: `any` left out, constraints in written order, set members sorted,
/// no `name`. The spelling parses back to a query that selects the same.
#[test]
fn a_query_has_one_canonical_text() {
    let text = r#"query(any source(kind in {"b", "a", "b"}, kind != "c") ->
                        each sink(kind = "x\"y"), name = "n");"#;
    let query = parse(text).queries.remove(0);
    let canonical = query.canonical_text();
    assert_eq!(
        canonical,
        r#"query(source(kind in {"a", "b"}, kind != "c") -> each sink(kind = "x\"y"));"#
    );
    let again = parse(&canonical).queries.remove(0);
    assert_eq!(again.canonical_text(), canonical);
    assert_eq!(again.name, None);
    assert_eq!(
        (again.source.each, again.sink.each),
        (query.source.each, query.sink.each)
    );
    for kind in ["a", "b", "c", "x\"y", "z"] {
        let kind = kinds(&[kind]);
        assert_eq!(
            again.source.selects(&kind),
            query.source.selects(&kind),
            "{kind:?}"
        );
        assert_eq!(
            again.sink.selects(&kind),
            query.sink.selects(&kind),
            "{kind:?}"
        );
    }

    assert_eq!(
        parse("query(source -> sink);").queries[0].canonical_text(),
        "query(source -> sink);"
    );
    assert_eq!(QuerySpec::default_query().text, "query(source -> sink);");
    assert_eq!(QuerySpec::default_query().target, Target::Sink);

    // A query on `absorbing` has one spelling too, and its spec names the absorbing target.
    let query = parse("query(any source -> each absorbing);")
        .queries
        .remove(0);
    let canonical = query.canonical_text();
    assert_eq!(canonical, "query(source -> each absorbing);");
    assert_eq!(parse(&canonical).queries[0].canonical_text(), canonical);
    let spec = QuerySpec::from_query(&query);
    assert_eq!(spec.target, Target::Absorbing);
    assert!(spec.sink.each);
}

/// Each way a query can be malformed is an error at the part that is wrong, with a message that
/// names it, rather than a syntax error. One row per error: the text, where the error starts,
/// and a piece of its message.
#[test]
fn a_malformed_query_is_named() {
    let rows: &[(&str, &str, &str)] = &[
        // The relation a side names.
        (
            "query(sorce -> sink);",
            "sorce",
            "the source side of a query names 'source', not 'sorce'",
        ),
        (
            "query(source -> source);",
            "source);",
            "the sink side of a query names 'sink' or 'absorbing', not 'source'",
        ),
        (
            "query(each -> sink);",
            "each",
            "not 'each'; 'each' is a quantifier",
        ),
        (
            "query(any source -> each);",
            "each",
            "the sink side of a query names 'sink' or 'absorbing', not 'each'",
        ),
        ("query(sink <- source);", "<-", "joins its sides with '->'"),
        // What a side selects by.
        (
            r#"query(source -> absorbing(kind = "A"));"#,
            "absorbing",
            "'absorbing' takes no 'kind' constraint",
        ),
        (
            r#"query(source(label = "A") -> sink);"#,
            "label",
            "selects by 'kind' only, not by 'label'",
        ),
        (
            r#"query(source(kind < "A") -> sink);"#,
            "kind",
            "with '=', '!=' or 'in', not '<'",
        ),
        (
            r#"query(source(kind <- "A") -> sink);"#,
            "<-",
            "'<-' is a flow arrow",
        ),
        (
            "query(source(kind = K) -> sink);",
            "kind",
            "compared with a string; found the variable 'K'",
        ),
        (
            "query(source -> sink(kind != _));",
            "kind",
            "compared with a string; found '_'",
        ),
        (
            "query(source(kind = 1) -> sink);",
            "kind",
            "compared with a string; found 1",
        ),
        (
            r#"query(source(kind = {"A"}) -> sink);"#,
            "kind",
            "compared with a string; found a set",
        ),
        (
            r#"query(source(kind in "A") -> sink);"#,
            "kind",
            "'in' takes a set of strings",
        ),
        (
            r#"query(source(kind in {"A", 2}) -> sink);"#,
            "kind",
            "found 2 in the set",
        ),
        (
            r#"query(source("A") -> sink);"#,
            "\"A\"",
            "not a positional term",
        ),
        // The statement's shape.
        (
            "query(source -> sink) :- fun(F);",
            "query",
            "a 'query' has no body",
        ),
        (
            "F::query(source -> sink);",
            "F::",
            "a 'query' takes no anchor",
        ),
        (
            "source(F::return), query(source -> sink);",
            "query",
            "a 'query' is a statement of its own",
        ),
        (
            "query(source -> sink), source(F::return) :- fun(F);",
            "query",
            "a 'query' is a statement of its own",
        ),
        (
            r#"query(source -> sink, label = "x");"#,
            "label",
            "'label' is not an attribute of 'query'",
        ),
        (
            "query(source -> sink, name = 3);",
            "name",
            "'name' must be a string; found 3",
        ),
        (
            "query(source -> sink, name = N);",
            "name",
            "'name' must be a string; found the variable 'N'",
        ),
        (
            r#"query(source -> sink, name != "x");"#,
            "name",
            "'name' is given with '=', not '!='",
        ),
        (
            r#"query(source -> sink, name = "a", name = "b");"#,
            r#"name = "b""#,
            "a query takes one 'name'",
        ),
        (r#"query(source -> sink, "x");"#, "\"x\"", "nothing else"),
    ];
    for (text, at, message) in rows {
        let err = check_err(text);
        let col = text.find(at).expect("the row's position is in its text") + 1;
        let prefix = format!("test.ctadl:1:{col}: ");
        assert!(
            err.lines()
                .any(|line| line.contains(&prefix) && line.contains(message)),
            "{text}: expected {message:?} at {prefix:?}, got:\n{err}"
        );
        assert!(!err.contains("expected"), "{text}: a syntax error:\n{err}");
    }
}

/// Each way a `sanitizer` head can be malformed is an error at the part that is wrong, with a
/// message that names it, rather than a syntax error. A sanitizer takes no attribute, `kind`
/// included. One row per error: the text, where the error starts, and a piece of its message.
#[test]
fn a_malformed_sanitizer_is_named() {
    let rows: &[(&str, &str, &str)] = &[
        (
            r#"sanitizer(F::return, kind = "Sql") :- fun(F);"#,
            "kind",
            "'kind' is not an attribute of 'sanitizer'",
        ),
        (
            "sanitizer(F::return, wildcard = true) :- fun(F);",
            "wildcard",
            "'wildcard' is not an attribute of 'sanitizer'",
        ),
        (
            "sanitizer(F::return, saturating = true) :- fun(F);",
            "saturating",
            "'saturating' is not an attribute of 'sanitizer'",
        ),
        (
            "sanitizer(F::return, strength = 1) :- fun(F);",
            "strength",
            "'strength' is not an attribute of 'sanitizer'",
        ),
        (
            "sanitizer(F::return <- F::arg(0)) :- fun(F);",
            "sanitizer",
            "'sanitizer' takes a port, not a flow",
        ),
        (
            r#"sanitizer(".f") :- fun(F);"#,
            "sanitizer",
            "'sanitizer' takes a port such as 'F::return' or 'F::arg(0)'",
        ),
        (
            "sanitizer() :- fun(F);",
            "sanitizer",
            "'sanitizer' takes exactly one port",
        ),
    ];
    for (text, at, message) in rows {
        let err = check_err(text);
        let col = text.find(at).expect("the row's position is in its text") + 1;
        let prefix = format!("test.ctadl:1:{col}: ");
        assert!(
            err.lines()
                .any(|line| line.contains(&prefix) && line.contains(message)),
            "{text}: expected {message:?} at {prefix:?}, got:\n{err}"
        );
        assert!(
            !err.contains("output relation"),
            "{text}: a syntax error:\n{err}"
        );
    }
}

/// `each`, `any`, `query` and `name` mean what they meant before there was a `query` statement
/// wherever one is not written: as strings, as fields, and as an attribute.
#[test]
fn words_of_a_query_stay_names() {
    let file = check_ok(
        r#"
        source(F::return) :- fun(F, name = "query");
        sink(F::arg(0).each.any) :- fun(F, name in {"each", "any", "name"});
        sink(F::local(L)) :- fun(F), local(F, L, name = "query");
        propagation(F::return.query <- F::arg(0).name) :- fun(F, name = "each");
        access_paths(".query.each.any.name");
        "#,
    );
    assert_eq!(file.program.rules.len(), 5);
    assert!(file.program.queries.is_empty());
    let HeadKind::Sink { port, .. } = &file.program.rules[1].heads[0].kind else {
        panic!("expected a sink");
    };
    assert_eq!(
        port.port.path,
        vec![
            ctadl_ir::cir::PathSegment::field("each"),
            ctadl_ir::cir::PathSegment::field("any")
        ]
    );
    // A body atom named `query` is still an unknown relation, not a query.
    let err = check_err("source(F::return) :- fun(F), query(F);");
    assert!(err.contains("query"), "{err}");
    assert!(!err.contains("statement of its own"), "{err}");
}

#[test]
fn parses_ports_and_paths() {
    let program = parse(
        r#"sink(F::arg(0).foo[2]), sink(F::arg(4)."weird.field[0]"), sink(F::arg(_)) :- fun(F);"#,
    );
    let heads = &program.rules[0].heads;
    let path_of = |i: usize| match &heads[i].kind {
        HeadKind::Sink { port, .. } => port.port.path.clone(),
        other => panic!("expected a sink, got {other:?}"),
    };
    use ctadl_ir::cir::{Offset, PathSegment, Symbol};
    assert_eq!(
        path_of(0),
        vec![
            PathSegment::Field(Symbol::from("foo")),
            PathSegment::Offset(Offset(2))
        ]
    );
    assert_eq!(
        path_of(1),
        vec![PathSegment::Field(Symbol::from("weird.field[0]"))]
    );
    match &heads[2].kind {
        HeadKind::Sink { port, .. } => assert!(matches!(port.port.base, PortBase::AnyArg)),
        other => panic!("expected a sink, got {other:?}"),
    }
}

#[test]
fn flow_arrows_keep_their_operands() {
    let program = parse(
        r#"propagation(F::arg(1) -> F::arg(0)), propagation(F::arg(2).foo <-> F::arg(0).bar)
             :- fun(F);"#,
    );
    let flow = |i: usize| match &program.rules[0].heads[i].kind {
        HeadKind::Propagation { flow } => flow.clone(),
        other => panic!("expected a propagation, got {other:?}"),
    };
    let f0 = flow(0);
    assert_eq!(f0.op, FlowOp::ToRight);
    // `arg(1) -> arg(0)`: data leaves the left operand and arrives at the right.
    assert!(matches!(f0.src().port.base, PortBase::Arg(1)));
    assert!(matches!(f0.dst().port.base, PortBase::Arg(0)));
    assert_eq!(flow(1).op, FlowOp::Both);
}

/// The star marks the source, whichever way the arrow points.
#[test]
fn deep_arrows_keep_their_operands() {
    let program = parse(
        r#"propagation(F::return.#value <-* F::arg(0)), propagation(F::arg(0) *-> F::return.#value)
             :- fun(F);"#,
    );
    for (i, op) in [(0, FlowOp::DeepToLeft), (1, FlowOp::DeepToRight)] {
        let flow = match &program.rules[0].heads[i].kind {
            HeadKind::Propagation { flow } => flow.clone(),
            other => panic!("expected a propagation, got {other:?}"),
        };
        assert_eq!(flow.op, op);
        assert!(flow.is_deep());
        assert!(matches!(flow.dst().port.base, PortBase::Return));
        assert_eq!(
            flow.dst().port.path,
            vec![ctadl_ir::cir::PathSegment::Value]
        );
        assert!(matches!(flow.src().port.base, PortBase::Arg(0)));
        assert!(flow.src().port.path.is_empty());
    }
    // The ordinary arrows are not deep.
    let program = parse(r#"propagation(F::return <- F::arg(0)) :- fun(F);"#);
    match &program.rules[0].heads[0].kind {
        HeadKind::Propagation { flow } => assert!(!flow.is_deep()),
        other => panic!("expected a propagation, got {other:?}"),
    }
}

/// A deep read's star marks its source. On a destination, or on both sides, it is a check
/// error that names the arrow and the head, not a syntax error.
#[test]
fn deep_star_on_destination_is_a_check_error() {
    for op in ["*<-", "->*", "*<->", "<->*", "<-*->"] {
        let text = format!("propagation(F::return {op} F::arg(0)) :- fun(F);");
        let err = check_err(&text);
        assert!(
            err.contains(&format!("'{op}' puts a deep read's star on a destination")),
            "{op}: {err}"
        );
        assert!(err.contains("'propagation'"), "{op}: {err}");
        assert!(err.contains("test.ctadl"), "{op}: {err}");
    }
    let err = check_err(r#"K::dispatch(return ->* arg(0)) :- callsig(K, name = "next");"#);
    assert!(err.contains("'dispatch'"), "{err}");
}

#[test]
fn deep_bridge_is_a_check_error() {
    for flow in ["F::arg(1) *-> G::arg(0)", "F::return <-* G::return"] {
        let err = check_err(&format!(
            r#"bridge({flow}) :- fun(F, name = "a"), fun(G, name = "b");"#
        ));
        assert!(err.contains("a 'bridge' cannot carry a deep read"), "{err}");
    }
}

/// A deep read between two globals is no function's summary, as an ordinary one is not.
#[test]
fn deep_read_between_two_globals_is_a_check_error() {
    let err = check_err(r#"propagation(G::self.a <-* H::self) :- global(G), global(H);"#);
    assert!(err.contains("a flow between two globals"), "{err}");
}

#[test]
fn deep_dispatch_parses() {
    let file = check_ok(r#"K::dispatch(return.#value <-* arg(0)) :- callsig(K, name = "next");"#);
    let head = &file.program.rules[0].heads[0];
    let HeadKind::Dispatch { disposition } = &head.kind else {
        panic!("expected a dispatch head, got {:?}", head.kind);
    };
    let DispatchHead::Flow(flow) = disposition else {
        panic!("expected a flow, got {disposition:?}");
    };
    assert_eq!(flow.op, FlowOp::DeepToLeft);
    assert!(matches!(flow.dst().port.base, PortBase::Return));
    assert!(matches!(flow.src().port.base, PortBase::Arg(0)));
}

/// A segment may contain `<`, `-` and `*`, so a deep arrow written flush against one is read as
/// part of the segment's name, which then leaves a dangling port. Write a space before it.
#[test]
fn deep_arrow_needs_a_space_after_a_segment() {
    let text = r#"propagation(F::return.#value<-*F::arg(0)) :- fun(F);"#;
    assert!(
        parse::parse_program(text).is_err(),
        "expected a syntax error"
    );
    check_ok(r#"propagation(F::return.#value <-*F::arg(0)) :- fun(F);"#);
}

/// A body nested in parentheses deeper than the parser allows is a syntax error, not a stack
/// overflow. An overflow aborts the whole process, so the test re-runs itself as a child
/// process, which parses on a thread with a fixed 2 MiB stack; the parent sees the abort as a
/// failed child rather than dying with it.
#[test]
fn deep_paren_nesting_is_a_syntax_error() {
    const CHILD_ENV: &str = "CTADL_TEST_DEEP_PAREN_NESTING_IS_A_SYNTAX_ERROR";
    if std::env::var_os(CHILD_ENV).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "models::portcullis::tests::deep_paren_nesting_is_a_syntax_error",
                "--test-threads",
                "1",
            ])
            .env(CHILD_ENV, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success(),
            "the child failed ({}):\n{stdout}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        // `--exact` with a misspelled name runs nothing and succeeds.
        assert!(stdout.contains("1 passed"), "{stdout}");
        return;
    }
    let depth = 100_000;
    let text = format!(
        "sink(F::arg(0)) :- {}fun(F){};",
        "(".repeat(depth),
        ")".repeat(depth)
    );
    let result = std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(move || parse::parse_program(&text).map(|_| ()))
        .unwrap()
        .join()
        .unwrap();
    let errors = match result {
        Ok(()) => panic!("expected a syntax error"),
        Err(e) => e,
    };
    let messages: Vec<&str> = errors.iter().map(|e| e.message()).collect();
    assert!(
        matches!(errors.iter().next(), Some(PortcullisError::Syntax { .. })),
        "{messages:?}"
    );
    assert!(messages[0].contains("nested"), "{messages:?}");
}

/// Parentheses nested to the limit parse and check on a 2 MiB stack, each level a disjunction so
/// the checker recurses as deep as the parser; one level more is a syntax error at the paren
/// that goes past it.
#[test]
fn paren_nesting_limit_is_exact() {
    let nested = |depth: usize| {
        let mut body = "A = 0".to_string();
        for i in 1..=depth {
            body = format!("(A = {i} || {body})");
        }
        format!("sink(F::arg(0)) :- fun(F, arity = A), {body};")
    };
    let limit = parse::MAX_PAREN_DEPTH;
    std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(move || {
            check_ok(&nested(limit));
            let text = nested(limit + 1);
            let errors = match parse::parse_program(&text) {
                Ok(_) => panic!("expected a syntax error"),
                Err(e) => e,
            };
            let messages: Vec<&str> = errors.iter().map(|e| e.message()).collect();
            assert_eq!(
                messages,
                [format!("parentheses nested more than {limit} deep")]
            );
            let past = text.match_indices('(').nth(limit + 3).unwrap().0 + 1;
            assert_eq!(errors.iter().next().unwrap().span().start, past);
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn comments_are_skipped() {
    let program = parse(
        r#"
        // a line comment
        /* and a
           block one */
        access_paths(".foo"); // trailing
        "#,
    );
    assert_eq!(program.rules.len(), 1);
}

/// `arity < -1` and `arity <- 1` differ by one space, maximal munch takes the arrow, and the
/// parser must say so rather than pointing one token further on.
#[test]
fn arrow_in_attribute_position_is_named() {
    let err = check_err(r#"sink(F::arg(0)) :- fun(F, arity <- 1);"#);
    assert!(
        err.contains("'<-' is a flow arrow and is not allowed here"),
        "{err}"
    );
    // The spaced form is a perfectly ordinary comparison.
    check_ok(r#"sink(F::arg(0)) :- fun(F, arity < -1);"#);
}

/// An integer literal that does not fit 64 bits is an error at the literal, in file order with
/// the other rules' errors, rather than silently a different number.
#[test]
fn an_out_of_range_integer_literal_is_an_error() {
    let text = "sink(F::arg(0)) :- fun(F, arity = 99999999999999999999);\n\
                sink(F::arg(0)) :- fun(F, arity in {1, -99999999999999999999});\n\
                sink(F::arg(0)) :- fun(F, arity = 9223372036854775807);\n\
                source(F::return <- F::arg(0)) :- fun(F);\n\
                query(source(kind = 88888888888888888888) -> sink);\n";
    let errors = match parse::parse_program(text) {
        Ok(_) => panic!("expected errors"),
        Err(e) => e,
    };
    let errors: Vec<(usize, &str)> = errors
        .iter()
        .map(|e| (e.span().start, e.message()))
        .collect();
    assert_eq!(errors.len(), 5, "{errors:?}");
    assert_eq!(errors[0].0, text.find("99999").unwrap(), "{errors:?}");
    assert_eq!(errors[1].0, text.find("-99999").unwrap(), "{errors:?}");
    for (_, message) in &errors[..2] {
        assert!(message.starts_with("integer out of range:"), "{errors:?}");
    }
    assert!(errors[2].0 >= text.find("source").unwrap(), "{errors:?}");
    // A trailing query's literal is reported in file order with the rules': its overflow, then
    // the constraint it leaves without a string.
    let in_query = text.find("88888").unwrap();
    assert_eq!(errors[3].0, in_query, "{errors:?}");
    assert!(
        errors[3].1.starts_with("integer out of range:"),
        "{errors:?}"
    );
    assert!(errors[4].0 > text.find("query").unwrap(), "{errors:?}");
}

/// `#value` is the reserved, terminal value field: a port may end in it, and a segment after it
/// is an error, since no admissible path has one.
#[test]
fn a_segment_after_the_value_field_is_an_error() {
    check_ok(r#"propagation(F::return.#value <- F::arg(0)) :- fun(F);"#);
    let errors = match parse::parse_program(
        r#"propagation(F::return.#value.deref <- F::arg(0)) :- fun(F);"#,
    ) {
        Ok(_) => panic!("expected an error"),
        Err(e) => e,
    };
    let messages: Vec<&str> = errors.iter().map(|e| e.message()).collect();
    // The rejected port then leaves its head atom without one, which is reported after it.
    assert!(messages[0].contains("#value"), "{messages:?}");
}

/// `.*` is not a segment (S17 of `docs/ir.md`): a port names exact paths. A quoted `"*"` is a field
/// so named.
#[test]
fn a_star_segment_is_an_error() {
    let errors = match parse::parse_program(r#"sink(F::arg(0).*) :- fun(F);"#) {
        Ok(_) => panic!("expected an error"),
        Err(e) => e,
    };
    let messages: Vec<&str> = errors.iter().map(|e| e.message()).collect();
    assert!(messages[0].contains("`.*`"), "{messages:?}");
    check_ok(r#"sink(F::arg(0)."*") :- fun(F);"#);
}

/// A port path is put in normal form: `x.[0].f` is `x.f`, offsets sum, and `#value` absorbs an
/// offset before it.
#[test]
fn port_paths_are_normalized() {
    use ctadl_ir::cir::PathSegment;
    let program = parse(
        r#"sink(F::arg(0).[0].f), sink(F::arg(0)[4][4].deref), sink(F::arg(0)[8].#value) :- fun(F);"#,
    );
    let heads = &program.rules[0].heads;
    let path_of = |i: usize| match &heads[i].kind {
        HeadKind::Sink { port, .. } => port.port.path.clone(),
        other => panic!("expected a sink, got {other:?}"),
    };
    assert_eq!(path_of(0), vec![PathSegment::field("f")]);
    assert_eq!(path_of(1), vec![PathSegment::offset(8), PathSegment::Deref]);
    assert_eq!(path_of(2), vec![PathSegment::Value]);
}

// ---------------------------------------------------------------------------
// Checking
// ---------------------------------------------------------------------------

/// An operator before the atom that binds its variable is a load-time error, and the same two
/// atoms the other way round are fine.
#[test]
fn modes_are_checked_left_to_right() {
    let err = check_err(r#"sink(F::arg(0)) :- regex_match(F, ".foo.*"), fun(F);"#);
    assert!(err.contains("'F' is not bound at this point"), "{err}");
    check_ok(r#"sink(F::arg(0)) :- fun(F), regex_match(F, ".foo.*");"#);
}

#[test]
fn head_variables_must_be_bound() {
    let err = check_err(r#"sink(G::arg(0)) :- fun(F);"#);
    assert!(err.contains("'G' appears in the head"), "{err}");
}

#[test]
fn a_port_needs_an_anchor() {
    let err = check_err(r#"sink(arg(0)) :- fun(F);"#);
    assert!(err.contains("no anchor"), "{err}");
}

#[test]
fn an_atom_level_anchor_reaches_its_ports() {
    // `S::bridge(arg(1) -> G::arg(0))`: the left port has no anchor of its own and takes the
    // atom's.
    check_ok(
        r#"bridge(F::arg(1).baz -> G::arg(0).stack[2]) :-
             fun(F, name = "luaCallNativeAdd"), fun(G, name = "luaNativeAdd");"#,
    );
}

#[test]
fn a_propagation_may_not_span_two_functions() {
    let err = check_err(r#"propagation(F::return <- G::arg(0)) :- fun(F), fun(G);"#);
    assert!(
        err.contains("both ports must be anchored at the same function"),
        "{err}"
    );
}

#[test]
fn a_propagation_may_not_depend_on_a_callsite() {
    let err = check_err(r#"propagation(S::return <- S::arg(0)) :- callsite(C, S);"#);
    assert!(err.contains("call site"), "{err}");
}

#[test]
fn a_bridge_over_one_function_is_a_propagation() {
    let err = check_err(r#"bridge(F::return <- F::arg(0)) :- fun(F);"#);
    assert!(err.contains("Write 'propagation' instead"), "{err}");
}

#[test]
fn unknown_relations_are_typos_not_user_relations() {
    let err = check_err(r#"sink(F::arg(0)) :- funn(F);"#);
    assert!(err.contains("is not a built-in relation"), "{err}");
    assert!(err.contains("Did you mean 'fun'?"), "{err}");
}

#[test]
fn output_relations_are_rejected_in_a_body() {
    let err = check_err(r#"sink(F::arg(0)) :- fun(F), source(F);"#);
    assert!(err.contains("can only appear in a rule head"), "{err}");
}

#[test]
fn unknown_attributes_are_rejected() {
    let err = check_err(r#"sink(F::arg(0)) :- fun(F, nmae = "x");"#);
    assert!(err.contains("is not an attribute of 'fun'"), "{err}");
}

/// A function's full name is its `fun` column, and its other names are `name_of` rows: `fun` has
/// no `qualified-id`. A call-signature key keeps its own.
#[test]
fn qualified_id_is_an_attribute_of_callsig_only() {
    let err = check_err(r#"sink(F::arg(0)) :- fun(F, qualified-id = "x");"#);
    assert!(err.contains("is not an attribute of 'fun'"), "{err}");
    check_ok(r#"K::dispatch(resolve = "skip") :- callsig(K, qualified-id = "x");"#);
}

#[test]
fn name_of_relates_a_function_to_its_names() {
    check_ok(r#"sink(F::arg(0)) :- fun(F), name_of(F, N), regex_match(N, "^get");"#);
    check_ok(r#"sink(F::arg(0)) :- name_of(F, "system");"#);
    let err = check_err(r#"sink(F::arg(0)) :- name_of(F, N, M);"#);
    assert!(err.contains("name_of"), "{err}");
}

#[test]
fn attribute_types_are_checked() {
    let err = check_err(r#"sink(F::arg(0)) :- fun(F, arity = "three");"#);
    assert!(err.contains("expected integer"), "{err}");
}

#[test]
fn source_and_sink_attributes_do_not_cross() {
    let err = check_err(r#"source(F::return, wildcard = false) :- fun(F);"#);
    assert!(err.contains("'wildcard' is a sink attribute"), "{err}");
    let err = check_err(r#"sink(F::arg(0), saturating = true) :- fun(F);"#);
    assert!(err.contains("'saturating' is a source attribute"), "{err}");
}

#[test]
fn a_negated_atom_needs_its_variables_bound() {
    let err = check_err(r#"sink(F::arg(0)) :- fun(F), !fun(G, name = "x");"#);
    assert!(err.contains("'G' is not bound at this point"), "{err}");
    // `_` is the way to say "any value at all", so this one is fine.
    check_ok(r#"sink(F::arg(0)) :- fun(F), !fun(F, parent = _);"#);
}

/// A negated *group* existentially quantifies the variables local to it. Without that, "no name
/// of F matches this pattern" cannot be written at all.
#[test]
fn a_negated_group_may_bind_its_own_locals() {
    check_ok(r#"sink(F::arg(0)) :- fun(F), !(fun(F, name = N) && regex_match(N, "^get"));"#);
}

#[test]
fn an_argument_index_variable_must_be_bound() {
    check_ok(r#"sink(F::arg(I)) :- fun(F), param(F, I);"#);
    let err = check_err(r#"sink(F::arg(I)) :- fun(F);"#);
    assert!(err.contains("'I' indexes an argument"), "{err}");
}

#[test]
fn a_local_port_is_a_source_or_sink_port_bound_by_local() {
    let file = check_ok(
        r#"source(F::local(L).headers) :- fun(F, name = "h"), local(F, L, name = "buf");
           sink(F::local(L)) :- fun(F), local(F, L, name = N), regex_match(N, "^req");"#,
    );
    assert!(matches!(
        file.program.rules[0].heads[0].kind,
        HeadKind::Source { ref port, .. } if matches!(port.port.base, PortBase::Local(ref v) if v == "L")
    ));
    // One probe per positive `local` atom, naming what it asks for.
    assert_eq!(file.plans[0].local_probes, vec!["buf".to_string()]);
    assert_eq!(file.plans[1].local_probes, vec!["name = N".to_string()]);

    let err = check_err(r#"source(F::local(L)) :- fun(F);"#);
    assert!(err.contains("bind it with 'local(F, L)'"), "{err}");
    let err = check_err(r#"source(F::local(I)) :- fun(F), param(F, I);"#);
    assert!(
        err.contains("'I' names a local but was bound as a integer"),
        "{err}"
    );
    let err = check_err(r#"source(F::arg(L)) :- local(F, L);"#);
    assert!(
        err.contains("'L' indexes an argument but was bound as a local"),
        "{err}"
    );
    let err = check_err(r#"propagation(F::return <- F::local(L)) :- local(F, L);"#);
    assert!(err.contains("valid only on a source or sink"), "{err}");
    let err = check_err(r#"source(S::local(L)) :- callsite(F, S), local(F, L);"#);
    assert!(err.contains("'S' is a call site"), "{err}");
}

#[test]
fn a_body_splits_into_components_on_shared_variables() {
    let file = check_ok(
        r#"bridge(F::arg(0) -> G::arg(0).stack[1]) :-
             fun(F, name = "a", language = "lua"),
             fun(G, name = "b", language = "pcode");"#,
    );
    // Two programs, two components: this is what lets each side match in its own import.
    assert_eq!(file.plans[0].components.len(), 2);
    let file = check_ok(r#"sink(F::arg(I)) :- fun(F), param(F, I);"#);
    assert_eq!(file.plans[0].components.len(), 1);
}

#[test]
fn the_planner_runs_filters_as_soon_as_they_are_bound() {
    let file = check_ok(
        r#"sink(F::arg(0)) :- fun(F, name = N), regex_match(N, "^get"), fun(F, has_code = true);"#,
    );
    let steps = &file.plans[0].components[0].steps;
    // The regex filter is scheduled right after the atom that binds `N`, ahead of the second
    // (unindexed, whole-program) `fun` scan.
    assert_eq!(steps, &vec![0, 1, 2], "unexpected plan {steps:?}");
}

/// A known value only makes an atom cheap when that column or attribute has an index.
#[test]
fn the_cost_model_counts_only_indexed_positions() {
    for (rule, want) in [
        // `param` and `uses_field` index their first column only, so a literal in the second
        // is still a scan, and the keyed `fun` goes first.
        (
            r#"sink(F::arg(0)) :- param(F, 0), fun(F, name = "x");"#,
            vec![1, 0],
        ),
        (
            r#"sink(F::arg(0)) :- uses_field(F, "token"), fun(F, name = "x");"#,
            vec![1, 0],
        ),
        // `callee_string` is indexed.
        (
            r#"sink(S::arg(0)) :- fun(C), callsite(C, S, callee_string = "x");"#,
            vec![1, 0],
        ),
        // A known super is a `subs` lookup.
        (
            r#"source(F::return) :- fun(F, parent = P), subclass+(P, "Lc/Base;");"#,
            vec![1, 0],
        ),
    ] {
        let file = check_ok(rule);
        assert_eq!(file.plans[0].components[0].steps, want, "{rule}");
    }
}

/// Two negated groups reusing a local's name are unrelated: neither binds anything the other
/// sees, so they neither need it bound nor fuse the components they sit in.
#[test]
fn negated_group_locals_neither_bind_nor_connect() {
    let file = check_ok(
        r#"bridge(F::arg(0) -> G::arg(0)) :-
             fun(F, language = "lua"), !(fun(F, name = N) && regex_match(N, "^x")),
             fun(G, language = "pcode"), !(fun(G, name = N) && regex_match(N, "^y"));"#,
    );
    let components = &file.plans[0].components;
    assert_eq!(components.len(), 2);
    assert_eq!(components[0].vars, vec!["F".to_string()]);
    assert_eq!(components[1].vars, vec!["G".to_string()]);
}

/// A component's tuple holds the head variables and nothing else; one no head reads is an
/// existence check with an empty tuple.
#[test]
fn components_keep_only_head_variables() {
    let file = check_ok(
        r#"source(F::return) :- fun(F, name = N), param(F, I), !(fun(F, parent = P) && P = "x"),
                                fun(G, name = "other");"#,
    );
    let vars: Vec<&Vec<String>> = file.plans[0].components.iter().map(|c| &c.vars).collect();
    assert_eq!(vars, vec![&vec!["F".to_string()], &Vec::<String>::new()]);
}

#[test]
fn phases_are_read_off_the_heads() {
    let file = check_ok(
        r#"source(F::return) :- fun(F);
           propagation(F::return <- F::arg(0)) :- fun(F);
           source(F::return), propagation(F::return <- F::arg(0)) :- fun(F);"#,
    );
    assert_eq!(file.program.rules[0].phases(), (false, true));
    assert_eq!(file.program.rules[1].phases(), (true, false));
    assert_eq!(file.program.rules[2].phases(), (true, true));
}

// ---------------------------------------------------------------------------
// Migration
// ---------------------------------------------------------------------------

fn migrate_one(json: &str) -> (String, migrate::MigrationReport) {
    let value: serde_json::Value = serde_json::from_str(json).expect("valid JSON fixture");
    migrate::migrate_generators(std::iter::once(&value), None, None)
        .unwrap_or_else(|e| panic!("migrating {json}: {e:?}"))
}

/// The errors a migration fails with, rendered. Panics if it succeeds.
fn migration_errors(json: &str) -> Vec<String> {
    let value: serde_json::Value = serde_json::from_str(json).expect("valid JSON fixture");
    match migrate::migrate_generators(std::iter::once(&value), None, None) {
        Ok((text, _)) => panic!("expected {json} not to migrate, got:\n{text}"),
        Err(crate::error::Error::JsonModel(errors)) => {
            errors.iter().map(ToString::to_string).collect()
        }
        Err(e) => panic!("expected JSON model errors, got {e}"),
    }
}

/// Everything the migrator writes has to load. This is the property that makes the migrator
/// usable for backward compatibility at all, so every migration test ends here.
fn migrate_and_load(json: &str) -> String {
    let (text, report) = migrate_one(json);
    check_ok(&text);
    assert!(report.rules > 0, "no rule written for:\n{json}\n{text}");
    text
}

/// A `Variable(name)` source or sink becomes a `local` port in a rule of its own, so a function
/// without the local loses only that port, as in the JSON.
#[test]
fn migrates_a_variable_port_to_a_local_port() {
    let text = migrate_and_load(
        r#"{"find":"methods","where":[{"constraint":"signature_match","name":"get"}],
            "model":{"sources":[{"kind":"K","port":"Return"},
                                {"kind":"K","port":"Variable(buf).headers"}],
                     "sinks":[{"kind":"S","port":"Variable(out)","wildcard":false}]}}"#,
    );
    assert!(
        text.contains(
            "source(F::local(L0).headers, kind = \"K\") :-\n  fun(F, name = \"get\"),\n  \
             local(F, L0, name = \"buf\");"
        ),
        "{text}"
    );
    assert!(
        text.contains("sink(F::local(L1), kind = \"S\", wildcard = false) :-"),
        "{text}"
    );
    assert!(text.contains("local(F, L1, name = \"out\");"), "{text}");
    assert!(
        text.contains("source(F::return, kind = \"K\") :-\n  fun(F, name = \"get\");"),
        "{text}"
    );
}

/// A source or sink with no `kind` migrates to a head with no `kind`: no default is written.
#[test]
fn migrates_a_source_or_sink_without_a_kind() {
    let text = migrate_and_load(
        r#"{"find":"methods","where":[{"constraint":"signature_match","name":"get"}],
            "model":{"sources":[{"port":"Return"}]}}"#,
    );
    assert!(
        text.contains("source(F::return) :-\n  fun(F, name = \"get\");"),
        "{text}"
    );
    assert!(!text.contains("kind"), "{text}");

    let text = migrate_and_load(
        r#"{"find":"methods","where":[{"constraint":"signature_match","name":"get"}],
            "model":{"sources":[{"port":"Return","saturating":true}],
                     "sinks":[{"port":"Argument(0)"},{"port":"Argument(1)","wildcard":false}]}}"#,
    );
    assert!(
        text.contains("source(F::return, saturating = true)"),
        "{text}"
    );
    assert!(text.contains("sink(F::arg(0))"), "{text}");
    assert!(text.contains("sink(F::arg(1), wildcard = false)"), "{text}");
    assert!(!text.contains("kind"), "{text}");
}

#[test]
fn migrates_a_signature_match_with_a_parent() {
    let text = migrate_and_load(
        r#"{"find":"methods",
            "where":[{"constraint":"signature_match","name":"openConnection",
                      "parent":"Ljava/net/URL;"}],
            "model":{"sources":[{"kind":"UserInput","port":"Return"}],
                     "propagation":[{"input":"Argument(0)","output":"Return"}]}}"#,
    );
    assert!(
        text.contains(r#"fun(F, name = "openConnection", parent = "Ljava/net/URL;")"#),
        "{text}"
    );
    assert!(
        text.contains(r#"source(F::return, kind = "UserInput")"#),
        "{text}"
    );
    assert!(
        text.contains("propagation(F::return <- F::arg(0))"),
        "{text}"
    );
}

#[test]
fn migrates_a_names_list_to_a_set() {
    let text = migrate_and_load(
        r#"{"find":"methods",
            "where":[{"constraint":"signature_match","names":["strcpy","strncpy"]}],
            "model":{"sinks":[{"kind":"buffer_overflow","port":"Argument(1).deref"}]}}"#,
    );
    assert!(text.contains(r#"name in {"strcpy", "strncpy"}"#), "{text}");
    assert!(text.contains("sink(F::arg(1).deref"), "{text}");
}

#[test]
fn migrates_a_name_regex_through_a_bound_variable() {
    let text = migrate_and_load(
        r#"{"find":"methods","where":[{"constraint":"name","pattern":"^get.*"}],
            "model":{"sources":[{"kind":"k","port":"Return"}]}}"#,
    );
    assert!(text.contains("fun(F, name = N0)"), "{text}");
    assert!(text.contains(r#"regex_match(N0, "^get.*")"#), "{text}");
}

/// `any_of` is a union over the matched set, and a union is what several rules with one head
/// mean in Datalog. The translation is exact, not an approximation.
#[test]
fn any_of_becomes_several_rules() {
    // Scoped to dex, so that a name is the simple name alone and each alternative one rule.
    let (text, report) = migrate_one(
        r#"{"find":"methods","in":{"language":"dex"},
            "where":[{"constraint":"any_of","inners":[
                {"constraint":"signature_match","name":"a"},
                {"constraint":"signature_match","name":"b"}]}],
            "model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
    );
    check_ok(&text);
    assert_eq!(report.rules, 2, "{text}");
    assert!(
        text.contains(r#"name = "a""#) && text.contains(r#"name = "b""#),
        "{text}"
    );
}

#[test]
fn not_of_a_leaf_becomes_a_negated_atom() {
    let text = migrate_and_load(
        r#"{"find":"methods",
            "where":[{"constraint":"signature_match","name":"x"},
                     {"constraint":"not","inner":{"constraint":"has_code","value":true}}],
            "model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
    );
    assert!(text.contains("!fun(F, has_code = true)"), "{text}");
}

/// De Morgan, and the reason a negated group is parenthesized: negating the two atoms of a
/// `name` regex separately would lose the variable they share.
#[test]
fn not_of_a_multi_atom_leaf_is_parenthesized() {
    let text = migrate_and_load(
        r#"{"find":"methods",
            "where":[{"constraint":"signature_match","name":"x"},
                     {"constraint":"not","inner":{"constraint":"name","pattern":"^get"}}],
            "model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
    );
    assert!(
        text.contains("!(fun(F, name = N0) && regex_match(N0, \"^get\"))"),
        "{text}"
    );
}

#[test]
fn migrates_number_parameters_to_an_arity_attribute() {
    let text = migrate_and_load(
        r#"{"find":"methods",
            "where":[{"constraint":"number_parameters","inner":{"constraint":">","value":2}}],
            "model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
    );
    assert!(text.contains("fun(F, arity > 2)"), "{text}");
}

/// A negative bound is where the `<-` collision bites: the migrator must write the space.
#[test]
fn a_negative_arity_bound_keeps_its_space() {
    let text = migrate_and_load(
        r#"{"find":"methods",
            "where":[{"constraint":"number_parameters","inner":{"constraint":"<","value":-1}}],
            "model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
    );
    assert!(text.contains("arity < -1"), "{text}");
    assert!(!text.contains("arity <-1"), "{text}");
}

#[test]
fn migrates_uses_field() {
    let text = migrate_and_load(
        r#"{"find":"methods","where":[{"constraint":"uses_field","names":["a","b"]}],
            "model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
    );
    assert!(text.contains("uses_field(F, Fld0)"), "{text}");
    assert!(text.contains(r#"Fld0 in {"a", "b"}"#), "{text}");
}

#[test]
fn migrates_extends_through_subclass() {
    let text = migrate_and_load(
        r#"{"find":"methods",
            "where":[{"constraint":"extends",
                      "inner":{"constraint":"signature_match","name":"Lb/Base;"}}],
            "model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
    );
    assert!(text.contains("subclass("), "{text}");
    assert!(text.contains(r#"= "Lb/Base;""#), "{text}");
}

/// One supertype has to satisfy the whole predicate, so the predicate is one formula over one
/// bound class rather than a rule-level conjunction with a class per leaf.
#[test]
fn an_extends_all_of_binds_one_supertype() {
    let (text, report) = migrate_one(
        r#"{"find":"methods",
            "where":[{"constraint":"extends","inner":{"constraint":"all_of","inners":[
                {"constraint":"signature_match","name":"La;"},
                {"constraint":"not","inner":{"constraint":"name","pattern":"b"}}]}}],
            "model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
    );
    check_ok(&text);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(report.rules, 1, "{text}");
    assert_eq!(text.matches("subclass(").count(), 1, "{text}");
    assert!(
        text.contains(
            r#"subclass(P0, Sup1),
  Sup1 = "La;",
  !regex_match(Sup1, "b")"#
        ),
        "{text}"
    );
}

/// `not`, `any_of` and `all_of` nest inside a class predicate as an expression, and the whole of
/// it goes under an outer `not` as one negated group.
#[test]
fn a_class_predicate_nests_and_negates_as_one_formula() {
    let text = migrate_and_load(
        r#"{"find":"methods",
            "where":[{"constraint":"not","inner":{"constraint":"parent","inner":
                {"constraint":"any_of","inners":[
                    {"constraint":"not","inner":{"constraint":"signature_match","name":"La;"}},
                    {"constraint":"all_of","inners":[
                        {"constraint":"name","pattern":"^Lp/"},
                        {"constraint":"signature_match","names":["Lb;","Lc;"]}]}]}}}],
            "model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
    );
    assert!(
        text.contains(
            r#"!(fun(F, parent = P0) && (P0 != "La;" || (regex_match(P0, "^Lp/") && P0 in {"Lb;", "Lc;"})))"#
        ),
        "{text}"
    );
}

/// An empty `all_of` holds of every class and an empty `any_of` of none, as in the JSON; the
/// first still needs there to *be* a class.
#[test]
fn empty_class_combinators_fold() {
    let text = migrate_and_load(
        r#"{"find":"methods",
            "where":[{"constraint":"parent","inner":{"constraint":"all_of","inners":[]}}],
            "model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
    );
    assert!(text.contains(r#"fun(F, parent = _);"#), "{text}");
    let text = migrate_and_load(
        r#"{"find":"methods",
            "where":[{"constraint":"not","inner":{"constraint":"extends",
                      "inner":{"constraint":"all_of","inners":[]}}}],
            "model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
    );
    assert!(
        text.contains(r#"!(fun(F, parent = P0) && subclass(P0, _))"#),
        "{text}"
    );
    let (text, report) = migrate_one(
        r#"{"find":"methods",
            "where":[{"constraint":"parent","inner":{"constraint":"any_of","inners":[]}}],
            "model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
    );
    assert_eq!(report.rules, 0, "{text}");
    assert!(text.contains("can never match"), "{text}");
}

/// What [`json_schema::generator_errors`](crate::models::json_schema::generator_errors) rejects
/// inside a class predicate fails the migration with that check's own error.
#[test]
fn a_malformed_class_predicate_is_reported() {
    let cases: [(&str, &[&str]); 5] = [
        (
            r#"{"constraint":">","value":1}"#,
            &["unexpected constraint type '>' in model generator at index 0"],
        ),
        (
            r#"{"constraint":"signature_match"}"#,
            &["missing required field 'name' / 'names' in model generator at index 0"],
        ),
        (
            r#"{"constraint":"signature_match","name":"La;","parent":"Lb;"}"#,
            &[
                "unexpected field 'parent' in model generator at index 0: not a recognized field of the 'signature_match' constraint; expected one of 'name', 'names'",
            ],
        ),
        (
            r#"{"constraint":"name"}"#,
            &["field 'pattern' must be a string in model generator at index 0"],
        ),
        (
            r#"{"constraint":"not"}"#,
            &["missing required field 'inner' in model generator at index 0"],
        ),
    ];
    for (inner, loader) in cases {
        let json = format!(
            r#"{{"find":"methods","where":[{{"constraint":"parent","inner":{inner}}}],
                "model":{{"sinks":[{{"kind":"k","port":"Argument(0)"}}]}}}}"#
        );
        assert_eq!(migration_errors(&json), loader, "{inner}");
    }
}

#[test]
fn migrates_callsites_through_the_callsite_relation() {
    let text = migrate_and_load(
        r#"{"find":"callsites",
            "where":[{"constraint":"signature_match","name":"emit"},
                     {"constraint":"in_function",
                      "inner":{"constraint":"name","pattern":"handleRequest"}}],
            "model":{"sinks":[{"kind":"TaintedData","port":"Argument(0)"}]}}"#,
    );
    assert!(text.contains("callsite(C, S, callee_string = F)"), "{text}");
    assert!(text.contains("fun(C, name = N0)"), "{text}");
    // The port hangs off the *site*, which is what makes the endpoint call-site scoped.
    assert!(text.contains("sink(S::arg(0)"), "{text}");
}

#[test]
fn migrates_the_in_scope_to_attributes() {
    let text = migrate_and_load(
        r#"{"find":"methods","in":{"languages":["dex","apk"]},
            "where":[{"constraint":"signature_match","name":"x"}],
            "model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
    );
    assert!(text.contains(r#"language in {"dex", "apk"}"#), "{text}");
}

#[test]
fn migrates_a_bridge_with_its_port_map() {
    let text = migrate_and_load(
        r#"{"find":"methods","in":{"language":"lua"},
            "where":[{"constraint":"signature_match","name":"mylib.add"}],
            "model":{"bridge":{
              "to":{"in":{"language":"pcode"},
                    "where":[{"constraint":"signature_match","name":"l_add"}]},
              "arguments":[
                {"from":"Argument(0)","to":"Argument(0).stack.[1]","direction":"in"},
                {"from":"Return","to":"Argument(0).stack.[-1]","direction":"out"}]}}}"#,
    );
    assert!(
        text.contains("bridge(F::arg(0) -> G::arg(0).stack.[1])"),
        "{text}"
    );
    assert!(
        text.contains("bridge(F::return <- G::arg(0).stack.[-1])"),
        "{text}"
    );
    // Side B's scope is pcode, whose JSON `name` also matched the full name: two alternatives,
    // kept in the one rule.
    assert!(
        text.contains(
            "fun(G, language = \"pcode\"),\n  !(!fun(G, name = \"l_add\") && !(fun(G) && G = \"l_add\"))"
        ),
        "{text}"
    );
}

/// Keys the JSON format accepts and does nothing with are warnings, and the rest of the generator
/// is translated as if they were not there: nothing is dropped from the body.
#[test]
fn inert_keys_warn_and_change_nothing() {
    let (text, report) = migrate_one(
        r#"{"find":"methods","in":{"language":"dex"},
            "where":[{"constraint":"signature_match","name":"x"}],
            "on-unmatched":"ignore",
            "model":{"sinks":[{"kind":"k","port":"Argument(0)"}],
                     "taint":[{"anything":"goes"}],
                     "modes":[],
                     "forward_self":{"where":[]}}}"#,
    );
    assert_eq!(report.warnings.len(), 4, "{:?}", report.warnings);
    for key in ["'taint'", "'modes'", "'forward_self'", "'on-unmatched'"] {
        assert!(
            report.warnings.iter().any(|w| w.contains(key)),
            "{key}: {:?}",
            report.warnings
        );
    }
    assert_eq!(report.rules, 1, "{text}");
    assert!(
        text.contains(
            "sink(F::arg(0), kind = \"k\") :-\n  fun(F, language = \"dex\", name = \"x\");"
        ),
        "{text}"
    );
    check_ok(&text);
}

/// A generator [`json_schema::generator_errors`](crate::models::json_schema::generator_errors)
/// rejects fails to migrate with that check's own errors, rather than a warning and a rule
/// missing the part that was wrong.
#[test]
fn what_the_json_format_rejects_does_not_migrate() {
    let cases: [(&str, &[&str]); 29] = [
        // An unknown constraint, even under `not`.
        (
            r#"{"find":"methods","where":[{"constraint":"not","inner":{"constraint":"bogus"}}],
            "model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
            &["unexpected constraint type 'bogus' in model generator at index 0"],
        ),
        (
            r#"{"find":"methods","where":[{"constraint":"not"}],
            "model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
            &["missing required field 'inner' in model generator at index 0"],
        ),
        (
            r#"{"find":"methods","where":[{"constraint":"name"}],
            "model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
            &["missing required field 'pattern' in model generator at index 0"],
        ),
        (
            r#"{"find":"methods","where":[{"constraint":"name","pattern":"["}],
            "model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
            &[
                "invalid regex pattern '[' in model generator at index 0: regex parse error:\n    [\n    ^\nerror: unclosed character class",
            ],
        ),
        (
            r#"{"find":"methods","where":[{"constraint":"signature","name":".*x.*"}],
            "model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
            &[
                "unexpected field 'name' in model generator at index 0: not a recognized field of the 'signature' constraint; expected one of 'pattern'",
                "missing required field 'pattern' in model generator at index 0",
            ],
        ),
        (
            r#"{"find":"methods","where":[{"constraint":"signature_match"}],
            "model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
            &[
                "missing required field 'name' / 'names' / 'parent' / 'parents' / 'qualified-id' / 'qualified-ids' in model generator at index 0",
            ],
        ),
        (
            r#"{"find":"methods","where":[{"constraint":"signature_match","name":"x","extends":"Y"}],
            "model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
            &[
                "unexpected field 'extends' in model generator at index 0: not a recognized field of the 'signature_match' constraint; expected one of 'name', 'names', 'parent', 'parents', 'qualified-id', 'qualified-ids'",
            ],
        ),
        (
            r#"{"find":"methods","where":[{"constraint":"has_code"}],
            "model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
            &["missing required field 'value' in model generator at index 0"],
        ),
        (
            r#"{"find":"methods","where":[{"constraint":"uses_field"}],
            "model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
            &["missing required field 'name' / 'names' in model generator at index 0"],
        ),
        (
            r#"{"find":"methods","where":[{"constraint":"any_of"}],
            "model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
            &["field 'inners' must be an array in model generator at index 0"],
        ),
        (
            r#"{"find":"methods","where":[{"constraint":"number_parameters",
                                       "inner":{"constraint":">","value":"2"}}],
            "model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
            &[
                "invalid integer in argument index in model generator at index 0: cannot parse integer from empty string",
            ],
        ),
        (
            r#"{"find":"methods","where":[{"constraint":"parent","inner":{"constraint":"name"}}],
            "model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
            &["field 'pattern' must be a string in model generator at index 0"],
        ),
        (
            r#"{"find":"methods","where":[{"constraint":"in_function",
                                       "inner":{"constraint":"name","pattern":"x"}}],
            "model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
            &[
                "unexpected field 'in_function' in model generator at index 0: 'in_function' is only supported with find: callsites",
            ],
        ),
        (
            r#"{"find":"lambdas","model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
            &["unexpected constraint type 'lambdas' in model generator at index 0"],
        ),
        (
            r#"{"where":[],"model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
            &["missing required field 'find' in model generator at index 0"],
        ),
        (
            r#"{"find":"methods","wehre":[{"constraint":"name","pattern":"x"}],
            "model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
            &[
                "unexpected field 'wehre' in model generator at index 0: not a recognized field of the model generator; expected one of 'find', 'where', 'model', 'in', 'on-unmatched'",
            ],
        ),
        (
            r#"{"find":"methods","where":{"constraint":"name","pattern":"x"},
            "model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
            &["field 'where' must be an array in model generator at index 0"],
        ),
        (
            r#"{"find":"methods","model":{"sinks":[{"kind":"k","port":"Argument(x)"}]}}"#,
            &["invalid argument format 'Argument(x)' in model generator at index 0"],
        ),
        (
            r#"{"find":"methods","model":{"sinks":[{"kind":"k"}]}}"#,
            &["missing required field 'port' in model generator at index 0"],
        ),
        // `kind` may be left out, but a given one is a string.
        (
            r#"{"find":"methods","model":{"sinks":[{"kind":3,"port":"Argument(0)"}]}}"#,
            &["field 'kind' must be a string in model generator at index 0"],
        ),
        (
            r#"{"find":"methods","model":{"sources":[{"kind":"k","port":"Return","wildcard":false}]}}"#,
            &[
                "unexpected field 'wildcard' in model generator at index 0: 'wildcard' is only valid on sink ports",
            ],
        ),
        (
            r#"{"find":"methods","model":{"propagation":[{"input":"Argument(0)"}]}}"#,
            &["missing required field 'output' in model generator at index 0"],
        ),
        (
            r#"{"find":"methods","model":{"propagations":[]}}"#,
            &[
                "unexpected field 'propagations' in model generator at index 0: not a recognized field of the model; expected one of 'sources', 'sinks', 'taint', 'propagation', 'modes', 'forward_self', 'bridge', 'access_paths'",
            ],
        ),
        (
            r#"{"find":"methods","model":{"access_paths":[7]}}"#,
            &["field 'access_paths' must be a string in model generator at index 0"],
        ),
        (
            r#"{"find":"methods","model":{"modes":["skip_analysis"]}}"#,
            &[
                "unexpected field 'modes' in model generator at index 0: unknown mode 'skip_analysis'; the defined values are 'skip-analysis', 'mem2reg-full' and 'mem2reg-window'",
            ],
        ),
        (
            r#"{"find":"callsites","model":{"propagation":[{"input":"Argument(0)","output":"Return"}]}}"#,
            &[
                "unexpected field 'propagation' in model generator at index 0: 'propagation' is not supported with find: callsites",
            ],
        ),
        (
            r#"{"find":"callsites","model":{"sinks":[{"kind":"k","port":"Variable(x)"}]}}"#,
            &[
                "unexpected field 'port' in model generator at index 0: 'Variable(...)' is not supported with find: callsites",
            ],
        ),
        (
            r#"{"find":"dispatch","model":{}}"#,
            &[
                "missing required field 'propagation' / 'resolve' / 'closure_shaped' in model generator at index 0",
            ],
        ),
        (
            r#"{"find":"dispatch","model":{"resolve":"cha"}}"#,
            &[
                "unexpected field 'resolve' in model generator at index 0: unknown value 'cha'; the defined value is 'inline'",
            ],
        ),
    ];
    for (json, loader) in cases {
        assert_eq!(migration_errors(json), loader, "{json}");
    }
}

/// A bridge is scanned before any import is loaded, and the migration runs that scan too.
#[test]
fn a_bridge_the_json_scan_rejects_does_not_migrate() {
    let cases = [
        (
            r#""find":"callsites""#,
            r#""from":"Argument(0)","to":"Argument(0)""#,
        ),
        (
            r#""find":"methods""#,
            r#""from":"Argument(*)","to":"Argument(0)""#,
        ),
        (
            r#""find":"methods""#,
            r#""from":"Argument(0)","to":"Argument(0)","direction":"up""#,
        ),
        (
            r#""find":"methods""#,
            r#""from":"Variable(x)","to":"Argument(0)""#,
        ),
    ];
    for (find, pair) in cases {
        let json = format!(
            r#"{{{find},"where":[{{"constraint":"signature_match","name":"a"}}],
                "model":{{"bridge":{{"to":{{"where":[{{"constraint":"signature_match","name":"b"}}]}},
                                     "arguments":[{{{pair}}}]}}}}}}"#
        );
        let errors = migration_errors(&json);
        assert!(
            errors.iter().all(|e| !e.starts_with("cannot migrate")),
            "{json}: {errors:?}"
        );
    }
    // Side B's `where` is checked as the generator's own is.
    let errors = migration_errors(
        r#"{"find":"methods","where":[{"constraint":"signature_match","name":"a"}],
            "model":{"bridge":{"to":{"where":[{"constraint":"bogus"}]},
                               "arguments":[{"from":"Argument(0)","to":"Argument(0)"}]}}}"#,
    );
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains("'bogus'"), "{errors:?}");
}

/// What the JSON format accepts and the DSL cannot say fails to migrate, naming the generator and
/// the construct, rather than migrating to something that means less or more.
#[test]
fn what_the_portcullis_cannot_say_does_not_migrate() {
    let bridge = |extra: &str| {
        format!(
            r#"{{"find":"methods","where":[{{"constraint":"signature_match","name":"a"}}],
                "model":{{"bridge":{{"to":{{"where":[{{"constraint":"signature_match","name":"b"}}]}}{extra}}}}}}}"#
        )
    };
    let cases: Vec<(String, &str)> = vec![
        (bridge(""), "'bridge'"),
        (bridge(r#","arguments":[]"#), "'bridge'"),
        (
            bridge(
                r#","arguments":[{"from":"Argument(0)","to":"Argument(0)"}],"on-ambiguous":"error""#,
            ),
            "'on-ambiguous': \"error\"",
        ),
    ];
    for (json, what) in cases {
        let errors = migration_errors(&json);
        assert_eq!(errors.len(), 1, "{json}: {errors:?}");
        let want = format!("cannot migrate {what} in model generator at index 0: ");
        assert!(errors[0].starts_with(&want), "{json}: {errors:?}");
    }
}

/// Errors accumulate across generators, each naming its own index, and one bad generator does
/// not hide another.
#[test]
fn migration_errors_name_every_bad_generator() {
    let values: Vec<serde_json::Value> = [
        r#"{"find":"methods","where":[{"constraint":"name","pattern":"ok"}],"model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
        r#"{"find":"methods","where":[{"constraint":"bogus"}],"model":{}}"#,
        r#"{"find":"methods","where":[{"constraint":"signature_match","name":"a"}],"model":{"bridge":{"to":{"where":[{"constraint":"signature_match","name":"b"}]}}}}"#,
    ]
    .iter()
    .map(|l| serde_json::from_str(l).expect("valid json"))
    .collect();
    let Err(crate::error::Error::JsonModel(errors)) =
        migrate::migrate_generators(values.iter(), None, None)
    else {
        panic!("expected the migration to fail");
    };
    let errors: Vec<String> = errors.iter().map(ToString::to_string).collect();
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(
        errors[0].contains("'bogus'") && errors[0].contains("index 1"),
        "{errors:?}"
    );
    assert!(
        errors[1].contains("'bridge'") && errors[1].contains("index 2"),
        "{errors:?}"
    );
}

/// A field that is present and names nothing narrows to nothing in the JSON format, so the
/// migration writes no rule. Skipping the field instead would keep the rest of the rule and so
/// match what it alone allowed.
#[test]
fn a_where_that_can_never_match_writes_no_rule() {
    for where_ in [
        r#"[{"constraint":"signature_match","name":"a","parents":[]}]"#,
        r#"[{"constraint":"uses_field","names":[]}]"#,
        r#"[{"constraint":"any_of","inners":[]}]"#,
        r#"[{"constraint":"not","inner":{"constraint":"all_of","inners":[]}}]"#,
        r#"[{"constraint":"number_parameters","inner":{"constraint":"any_of","inners":[]}}]"#,
        r#"[{"constraint":"not","inner":{"constraint":"number_parameters",
             "inner":{"constraint":"all_of","inners":[]}}}]"#,
    ] {
        let (text, report) = migrate_one(&format!(
            r#"{{"find":"methods","where":{where_},
                "model":{{"sinks":[{{"kind":"k","port":"Argument(0)"}}]}}}}"#
        ));
        assert_eq!(report.rules, 0, "{where_}:\n{text}");
        assert!(text.contains("can never match"), "{where_}:\n{text}");
    }
    // The other constant, for contrast: it matches everything and keeps the rule.
    let text = migrate_and_load(
        r#"{"find":"methods","where":[{"constraint":"not","inner":{"constraint":"any_of","inners":[]}}],
            "model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
    );
    assert!(text.contains(":-\n  fun(F);"), "{text}");
}

/// A disjunction in a bridge's `to` block is kept inside the one rule, so a function matching
/// two alternatives is still bridged once, and every port of the map lands in that rule so the
/// engine makes one bridge of them.
#[test]
fn a_bridge_is_one_rule_whatever_its_disjunctions() {
    let (text, report) = migrate_one(
        r#"{"find":"methods","in":{"language":"dex"},
            "where":[{"constraint":"any_of","inners":[
              {"constraint":"signature_match","name":"a1"},
              {"constraint":"name","pattern":"^a2"}]}],
            "model":{"bridge":{
              "to":{"in":{"language":"jvm"},"where":[{"constraint":"any_of","inners":[
                {"constraint":"signature_match","name":"b1"},
                {"constraint":"name","pattern":"^b2"}]}]},
              "arguments":[{"from":"Argument(0)","to":"Argument(1)"},
                           {"from":"Return","to":"Return","direction":"out"}]}}}"#,
    );
    check_ok(&text);
    assert_eq!(report.rules, 1, "{text}");
    assert!(
        text.contains(
            "fun(F, language = \"dex\"),\n  !(!fun(F, name = \"a1\") && !(fun(F, name = N0) && regex_match(N0, \"^a2\")))"
        ),
        "{text}"
    );
    assert!(
        text.contains(
            "fun(G, language = \"jvm\"),\n  !(!fun(G, name = \"b1\") && !(fun(G, name = N1) && regex_match(N1, \"^b2\")))"
        ),
        "{text}"
    );
    // An absent direction is both ways, as it is in the JSON format.
    assert!(text.contains("bridge(F::arg(0) <-> G::arg(1))"), "{text}");
    assert!(text.contains("bridge(F::return <- G::return)"), "{text}");
}

/// A native program of one-parameter functions with bodies, one per name.
fn native_program(names: &[&str]) -> ctadl_ir::cir::ProgramInfo {
    use ctadl_ir::cir::{
        BasicBlockData, FunctionData, Functions, ParameterType, Program, ProgramInfo, Statement,
        StatementKind,
    };

    let functions = names.iter().map(|name| {
        let mut f = FunctionData::default();
        f.set_name(name.to_string());
        f.params.parameters.push(ParameterType::SharedFields);
        let blocks = f.blocks.blocks_mut();
        let body = blocks.push(BasicBlockData::new(None));
        blocks[body].extend(vec![Statement::new_kind(StatementKind::Nop)]);
        f
    });
    let signatures: Vec<String> = names.iter().map(|n| format!("{n}()")).collect();
    ProgramInfo {
        vmt: crate::models::test_vmt::native(
            names
                .iter()
                .zip(&signatures)
                .map(|(n, sig)| (*n, sig.as_str(), *n, *n)),
        ),
        program: Program::new(Functions::new(functions)),
        ..Default::default()
    }
}

/// Migrates `json` and runs the result over one import, as an index would.
fn run_migrated(
    json: &serde_json::Value,
    index: &crate::models::ProgramMatchIndex<'_>,
) -> (String, crate::models::ProgramModelMatches) {
    let (text, _) = migrate::migrate_generators(std::iter::once(json), None, None)
        .unwrap_or_else(|e| panic!("{json}: {e:?}"));
    let set = PortcullisModelSet {
        files: vec![check_ok(&text)],
    };
    let mut out = crate::models::ProgramModelMatches::default();
    let mut matcher = PortcullisMatcher::new(&set, Phase::All);
    matcher.observe_import(index, &mut out);
    matcher
        .finish(&mut out)
        .unwrap_or_else(|e| panic!("{text}: {e}"));
    (text, out)
}

/// The engine-level half of [`a_where_that_can_never_match_writes_no_rule`]: on a real program
/// the migrated rules select the functions the JSON format means, for shapes a looser migration
/// would widen.
#[test]
fn constructs_that_could_widen_match_what_the_json_meant() {
    use crate::models::{ImportScope, ProgramMatchIndex};

    let program = native_program(&["a", "b", "c"]);
    let index = ProgramMatchIndex::new(&program, ImportScope::unknown());
    // What the JSON format means for each, as recorded from the retired JSON matcher.
    let cases: [(&str, &[&str]); 6] = [
        (
            r#"[{"constraint":"signature_match","name":"a","parents":[]}]"#,
            &[],
        ),
        (
            r#"[{"constraint":"signature_match","name":"a","qualified-ids":[1]}]"#,
            &[],
        ),
        (r#"[{"constraint":"uses_field","names":[]}]"#, &[]),
        (
            r#"[{"constraint":"not","inner":{"constraint":"number_parameters",
             "inner":{"constraint":"all_of","inners":[]}}}]"#,
            &[],
        ),
        (
            r#"[{"constraint":"not","inner":{"constraint":"any_of","inners":[]}}]"#,
            &["a", "b", "c"],
        ),
        (
            r#"[{"constraint":"number_parameters","inner":{"constraint":"any_of","inners":[
             {"constraint":"all_of","inners":[]},{"constraint":"<","value":0}]}}]"#,
            &["a", "b", "c"],
        ),
    ];
    for (where_, summarized) in cases {
        let json: serde_json::Value = serde_json::from_str(&format!(
            r#"{{"find":"methods","where":{where_},
                "model":{{"propagation":[{{"input":"Argument(0)","output":"Return"}}]}}}}"#
        ))
        .expect("valid json");
        let summarized: std::collections::BTreeSet<String> =
            summarized.iter().map(|f| f.to_string()).collect();
        let (text, from_portcullis) = run_migrated(&json, &index);
        assert_eq!(
            summarized_functions(&from_portcullis),
            summarized,
            "{where_}:\n{text}"
        );
    }
}

/// The functions a load gave a propagation summary.
fn summarized_functions(
    m: &crate::models::ProgramModelMatches,
) -> std::collections::BTreeSet<String> {
    m.propagations
        .iter()
        .map(|p| p.function.to_string())
        .collect()
}

/// [`a_bridge_is_one_rule_whatever_its_disjunctions`] on a program: the JSON format bridges the
/// cross product of the two sides' match *sets*, once per pair, with the whole port map. A
/// function satisfying both alternatives of a side is in the set once.
#[test]
fn a_migrated_bridge_pairs_what_the_json_paired() {
    use crate::models::{ImportScope, ProgramMatchIndex};
    use std::collections::BTreeMap;

    let program = native_program(&["a1", "a2", "b1", "b2", "c"]);
    let index = ProgramMatchIndex::new(&program, ImportScope::unknown());
    let json: serde_json::Value = serde_json::from_str(
        r#"{"find":"methods",
            "where":[{"constraint":"any_of","inners":[
              {"constraint":"signature_match","name":"a1"},
              {"constraint":"name","pattern":"^a"}]}],
            "model":{"bridge":{
              "to":{"where":[{"constraint":"any_of","inners":[
                {"constraint":"signature_match","name":"b1"},
                {"constraint":"name","pattern":"^b"}]}]},
              "arguments":[{"from":"Argument(0)","to":"Argument(0)"},
                           {"from":"Return","to":"Return","direction":"out"}]}}}"#,
    )
    .expect("valid json");
    let (text, out) = run_migrated(&json, &index);
    let mut pairs: BTreeMap<(String, String), usize> = BTreeMap::new();
    for bridge in &out.resolved_bridges {
        assert_eq!(bridge.ports.len(), 2, "{text}\n{bridge:?}");
        *pairs
            .entry((bridge.from.to_string(), bridge.to.to_string()))
            .or_default() += 1;
    }
    let want: BTreeMap<(String, String), usize> =
        [("a1", "b1"), ("a1", "b2"), ("a2", "b1"), ("a2", "b2")]
            .into_iter()
            .map(|(a, b)| ((a.to_string(), b.to_string()), 1))
            .collect();
    assert_eq!(pairs, want, "{text}");
}

#[test]
fn a_java_array_element_segment_survives_the_round_trip() {
    // JSON writes the array-element field as `\[]`; the DSL quotes it instead.
    let text = migrate_and_load(
        r#"{"find":"methods","where":[{"constraint":"signature_match","name":"x"}],
            "model":{"propagation":[{"input":"Argument(0).\\[]","output":"Return"}]}}"#,
    );
    assert!(text.contains(r#"arg(0)."[]""#), "{text}");
    let program = parse(&text);
    let segments = match &program.rules[0].heads[0].kind {
        HeadKind::Propagation { flow } => flow.src().port.path.clone(),
        other => panic!("expected a propagation, got {other:?}"),
    };
    use ctadl_ir::cir::{PathSegment, Symbol};
    assert_eq!(segments, vec![PathSegment::Field(Symbol::from("[]"))]);
}

// ---------------------------------------------------------------------------
// Dispatch
// ---------------------------------------------------------------------------

#[test]
fn a_dispatch_head_takes_a_flow_or_one_attribute() {
    check_ok(r#"K::dispatch(return <- arg(0)) :- callsig(K, name = "toString");"#);
    check_ok(r#"K::dispatch(resolve = "inline") :- callsig(K, name = "close");"#);
    check_ok(r#"K::dispatch(resolve = "skip") :- callsig(K, name = "size");"#);
    check_ok(
        r#"K::dispatch(closure_shaped = true) :- callsig(K, parent = "Ljava/lang/Runnable;");"#,
    );
}

/// A `dispatch` head's forms do not combine, but for the one [`DispatchHead::InlineFlow`] names.
#[test]
fn a_dispatch_head_says_exactly_one_thing() {
    let err =
        check_err(r#"K::dispatch(return <- arg(0), resolve = "skip") :- callsig(K, name = "x");"#);
    assert!(err.contains("never both"), "{err}");

    let err = check_err(
        r#"K::dispatch(resolve = "inline", closure_shaped = true) :- callsig(K, name = "x");"#,
    );
    assert!(err.contains("exactly one thing"), "{err}");

    let err = check_err(r#"K::dispatch() :- callsig(K, name = "x");"#);
    assert!(err.contains("needs a flow"), "{err}");
}

#[test]
fn unknown_dispatch_values_are_named() {
    let err = check_err(r#"K::dispatch(resolve = "cha") :- callsig(K, name = "x");"#);
    assert!(err.contains("expected \"inline\" or \"skip\""), "{err}");
}

/// A dispatch model attaches to a call *signature*, which is a different universe from `fun`:
/// half an app's interface call sites name a type that has no method-table row at all.
#[test]
fn a_dispatch_head_anchors_at_a_callsig_not_a_function() {
    let err = check_err(r#"F::dispatch(resolve = "skip") :- fun(F, name = "x");"#);
    assert!(err.contains("cannot anchor a 'dispatch' head"), "{err}");
}

#[test]
fn a_dispatch_model_is_one_signatures_summary() {
    let err = check_err(r#"dispatch(K::return <- J::arg(0)) :- callsig(K), callsig(J);"#);
    assert!(
        err.contains("both ports must be anchored at the same 'callsig' key"),
        "{err}"
    );
}

/// `callsig` is an input relation and `dispatch` an output one, so neither can stand in for the
/// other. Getting this wrong is the likeliest typo in a hand-written dispatch rule.
#[test]
fn callsig_and_dispatch_do_not_swap() {
    let err = check_err(r#"K::dispatch(resolve = "skip") :- dispatch(K);"#);
    assert!(err.contains("can only appear in a rule head"), "{err}");

    let err = check_err(r#"K::callsig(resolve = "skip") :- callsig(K);"#);
    assert!(err.contains("expected output relation"), "{err}");
}

#[test]
fn allocator_takes_kind_and_by() {
    check_ok(r#"skip_analysis(F) :- allocator(F, kind in {"malloc", "free"}, by = "shape");"#);
    let err = check_err(r#"skip_analysis(F) :- allocator(F, name = "malloc");"#);
    assert!(err.contains("not an attribute of 'allocator'"), "{err}");
}

#[test]
fn callsig_has_no_body_dependent_attributes() {
    let err = check_err(r#"K::dispatch(resolve = "skip") :- callsig(K, has_code = true);"#);
    assert!(err.contains("not an attribute of 'callsig'"), "{err}");
}

/// The migrator's three dispatch shapes, including the empty `propagation` list that the JSON
/// format spells a discard with and this language spells `resolve = "skip"`.
#[test]
fn dispatch_generators_migrate() {
    let values: Vec<serde_json::Value> = [
        r#"{"find":"dispatch","where":[{"constraint":"signature_match","name":"toString"}],"model":{"propagation":[{"input":"Argument(*)","output":"Return"}]}}"#,
        r#"{"find":"dispatch","where":[{"constraint":"signature_match","name":"size"}],"model":{"propagation":[]}}"#,
        r#"{"find":"dispatch","where":[{"constraint":"signature_match","name":"close"}],"model":{"resolve":"inline"}}"#,
        r#"{"find":"dispatch","where":[{"constraint":"signature_match","parents":["Ljava/lang/Runnable;"]}],"model":{"closure_shaped":true}}"#,
        r#"{"find":"dispatch","where":[{"constraint":"signature_match","name":"iterator"}],"model":{"resolve":"inline","propagation":[{"input":"Argument(0)","output":"Return"}]}}"#,
    ]
    .iter()
    .map(|l| serde_json::from_str(l).expect("valid json"))
    .collect();
    let (portcullis, report) = migrate::migrate_generators(values.iter(), None, None)
        .expect("dispatch generators migrate");
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert!(
        portcullis.contains(r#"K::dispatch(return <- arg(_))"#),
        "{portcullis}"
    );
    assert!(
        portcullis.contains(r#"K::dispatch(resolve = "skip")"#),
        "{portcullis}"
    );
    assert!(
        portcullis.contains(r#"K::dispatch(resolve = "inline")"#),
        "{portcullis}"
    );
    assert!(
        portcullis.contains(r#"K::dispatch(closure_shaped = true)"#),
        "{portcullis}"
    );
    // Inlined and summarized: the flow rides in the `resolve` head.
    assert!(
        portcullis.contains(r#"K::dispatch(resolve = "inline", return <- arg(0))"#),
        "{portcullis}"
    );
    assert!(portcullis.contains("callsig(K, "), "{portcullis}");
    check_ok(&portcullis);
}

/// The atom that binds the subject goes first, so a leading `not` tests a bound `F`.
#[test]
fn a_leading_not_follows_the_atom_that_binds_the_subject() {
    let text = migrate_and_load(
        r#"{"find":"methods","in":{"language":"pcode"},
            "where":[{"constraint":"not","inner":{"constraint":"has_code","value":false}},
                     {"constraint":"signature_match","name":"x"}],
            "model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
    );
    assert!(
        text.contains(
            ":-\n  fun(F, language = \"pcode\", name = \"x\"),\n  !fun(F, has_code = false);"
        ),
        "{text}"
    );
}

/// `in_function` constrains the caller wherever it appears, under `any_of` and `not` too: one of
/// the migration's differences from the JSON that `docs/portcullis.md` lists.
#[test]
fn in_function_under_a_combinator_still_constrains_the_caller() {
    let text = migrate_and_load(
        r#"{"find":"callsites",
            "where":[{"constraint":"not","inner":{"constraint":"in_function",
                      "inner":{"constraint":"signature_match","name":"main"}}}],
            "model":{"sinks":[{"kind":"k","port":"Argument(0)"}]}}"#,
    );
    assert!(text.contains(r#"!fun(C, name = "main")"#), "{text}");
}

/// `in` narrows by the import the key's call site was read from, which `callsig` carries as
/// `fun` does.
#[test]
fn a_scoped_dispatch_generator_keeps_its_scope() {
    let text = migrate_and_load(
        r#"{"find":"dispatch","in":{"language":"dex"},"where":[{"constraint":"signature_match","name":"toString"}],"model":{"resolve":"inline"}}"#,
    );
    assert!(
        text.contains(r#"callsig(K, language = "dex", name = "toString")"#),
        "{text}"
    );
}

// ---------------------------------------------------------------------------
// skip_analysis
// ---------------------------------------------------------------------------

/// `skip_analysis(F)`, a literal function name, and the anchor form all name one function, and
/// the head is index-time.
#[test]
fn a_skip_analysis_head_names_one_function() {
    for text in [
        r#"skip_analysis(F) :- fun(F, name = "abort");"#,
        r#"F::skip_analysis() :- fun(F, name = "abort");"#,
        r#"skip_analysis("abort");"#,
    ] {
        let program = parse(text);
        let head = &program.rules[0].heads[0];
        assert!(
            matches!(
                head.kind,
                HeadKind::Mode(ModeHead {
                    mode: FunctionMode::SkipAnalysis,
                    priority: 0
                })
            ),
            "{text}"
        );
        assert!(head.anchor.is_some(), "{text}");
        assert_eq!(program.rules[0].phases(), (true, false), "{text}");
        check_ok(text);
    }
    // Beside the summary that replaces the body, which is what the mode is for.
    check_ok(r#"skip_analysis(F), propagation(F::return <- F::arg(0)) :- fun(F, name = "f");"#);
}

#[test]
fn a_skip_analysis_head_takes_nothing_but_its_function() {
    let err = check_err(r#"skip_analysis(F::return) :- fun(F);"#);
    assert!(err.contains("not a port"), "{err}");
    let err = check_err(r#"skip_analysis(F::return <- F::arg(0)) :- fun(F);"#);
    assert!(err.contains("not a flow"), "{err}");
    let err = check_err(r#"skip_analysis(F, kind = "x") :- fun(F);"#);
    assert!(err.contains("not an attribute of 'skip_analysis'"), "{err}");
    let err = check_err(r#"skip_analysis(F, G) :- fun(F), fun(G);"#);
    assert!(err.contains("exactly one function; 2 were given"), "{err}");
    let err = check_err(r#"F::skip_analysis(F) :- fun(F);"#);
    assert!(err.contains("exactly one function; 2 were given"), "{err}");
    let err = check_err(r#"skip_analysis() :- fun(F);"#);
    assert!(err.contains("exactly one function; 0 were given"), "{err}");
    let err = check_err(r#"skip_analysis(3);"#);
    assert!(err.contains("takes a function, not"), "{err}");
}

#[test]
fn a_skip_analysis_head_marks_a_bound_function() {
    let err = check_err(r#"skip_analysis(G) :- fun(F);"#);
    assert!(err.contains("not bound in the body"), "{err}");
    let err = check_err(r#"skip_analysis(S) :- callsite(_, S, callee_string = "f");"#);
    assert!(err.contains("is a call site and cannot be marked"), "{err}");
    let err = check_err(r#"skip_analysis(K) :- callsig(K, name = "f");"#);
    assert!(err.contains("cannot be marked 'skip_analysis'"), "{err}");
}

/// The mark must be known while its import is being lowered, so a rule whose body is joined
/// across imports after the loop cannot carry one.
#[test]
fn a_skip_analysis_head_needs_a_body_one_import_satisfies() {
    let err = check_err(
        r#"skip_analysis(F) :- fun(F, name = "f", language = "lua"),
                                fun(G, name = "g", language = "pcode");"#,
    );
    assert!(err.contains("satisfied within one import"), "{err}");
    // The same body is fine for a bridge, which is what it is for.
    check_ok(
        r#"bridge(F::arg(0) -> G::arg(0)) :- fun(F, name = "f", language = "lua"),
                                              fun(G, name = "g", language = "pcode");"#,
    );
}

/// A bare variable is the subject of `skip_analysis` only; elsewhere it is a missing port.
#[test]
fn a_bare_variable_in_another_head_is_a_missing_port() {
    let err = check_err(r#"source(F) :- fun(F);"#);
    assert!(err.contains("'F' is a bare variable"), "{err}");
    assert!(err.contains("'F::return'"), "{err}");
}

#[test]
fn migrates_skip_analysis_to_its_head() {
    let text = migrate_and_load(
        r#"{"find":"methods","where":[{"constraint":"signature_match","name":"transfer"}],
            "model":{"modes":["skip-analysis"],
                     "propagation":[{"input":"Argument(0)","output":"Return"}]}}"#,
    );
    assert!(
        text.contains(
            "skip_analysis(F),\n  propagation(F::return <- F::arg(0)) :-\n  \
             fun(F, name = \"transfer\");"
        ),
        "{text}"
    );
    // On its own: the function moves nothing.
    let text = migrate_and_load(
        r#"{"find":"methods","where":[{"constraint":"signature_match","name":"abort"}],
            "model":{"modes":["skip-analysis"]}}"#,
    );
    assert!(text.contains("skip_analysis(F) :-"), "{text}");
}

// ---------------------------------------------------------------------------
// JSON model files, loaded through the migrator
// ---------------------------------------------------------------------------

/// A JSONL model file holding `generators`, one per line, with a comment line that must not
/// consume a generator index.
fn jsonl_file(generators: &[&str]) -> tempfile::NamedTempFile {
    use std::io::Write as _;
    let mut file = tempfile::Builder::new()
        .suffix(".jsonl")
        .tempfile()
        .unwrap();
    writeln!(file, "// a comment").unwrap();
    for g in generators {
        writeln!(file, "{g}").unwrap();
    }
    file.flush().unwrap();
    file
}

#[test]
fn the_deprecation_warning_is_given_once_per_file() {
    let a = std::path::Path::new("/nonexistent/once-a.jsonl");
    let b = std::path::Path::new("/nonexistent/once-b.json");
    assert!(warn_json_deprecated(a), "the first load warns");
    assert!(
        !warn_json_deprecated(a),
        "a second load of the same file does not"
    );
    assert!(
        warn_json_deprecated(b),
        "another file warns on its own account"
    );
    assert_eq!(
        json_deprecation_warning(a),
        "/nonexistent/once-a.jsonl: JSON model files are deprecated and will be removed in a \
         future release; convert with 'ctadl migrate-models /nonexistent/once-a.jsonl'"
    );
}

/// A migrated file's rules are labelled with the generator they came from — two rules for the
/// `any_of`, one for the next generator — and provenance, reports and errors use the label.
#[test]
fn a_migrated_file_names_generators_not_rules() {
    let file = jsonl_file(&[
        r#"{"find":"methods","in":{"language":"dex"},"where":[{"constraint":"any_of","inners":[
              {"constraint":"signature_match","name":"a"},
              {"constraint":"signature_match","name":"b"}]}],
            "model":{"propagation":[{"input":"Argument(0)","output":"Return"}]}}"#
            .replace('\n', " ")
            .as_str(),
        r#"{"find":"methods","in":{"language":"dex"},"where":[{"constraint":"signature_match","name":"c"}],"model":{"sources":[{"port":"Return","kind":"k"}]}}"#,
    ]);
    let path = file.path();
    let portcullis = PortcullisFile::read(path).expect("loads");
    assert_eq!(portcullis.program.rules.len(), 3);
    assert!(
        portcullis.program.queries.is_empty(),
        "the JSON format cannot write a query"
    );
    assert_eq!(
        portcullis.origin.as_ref().unwrap().rule_generators,
        vec![0, 0, 1]
    );
    assert_eq!(portcullis.provenance(1), format!("{}:0", path.display()));
    assert_eq!(portcullis.provenance(2), format!("{}:1", path.display()));
    let name = path.file_name().unwrap().to_string_lossy();
    assert_eq!(portcullis.rule_name(2), format!("{name}:1"));

    // An error inside the third rule names generator 1, and says where to read the rule.
    let mut errors = PortcullisErrors::default();
    errors.push(PortcullisError::Rule {
        message: "something is wrong".to_string(),
        span: portcullis.program.rules[2].span,
    });
    let text = portcullis.error(errors).to_string();
    assert!(
        text.contains(&format!(
            "> {}: generator 1: something is wrong",
            path.display()
        )),
        "{text}"
    );
    assert!(text.contains("ctadl migrate-models"), "{text}");

    // Both rules of generator 0 are dead in an empty program: reported once, as generator 0.
    // Generator 1 is the other phase's, and counts once among the skipped.
    let set = PortcullisModelSet {
        files: vec![portcullis],
    };
    let matcher = PortcullisMatcher::new(&set, Phase::Index);
    let report = matcher
        .finish(&mut ProgramModelMatches::default())
        .expect("finishes");
    assert_eq!(report.dead_rules(), vec![format!("{}:0", path.display())]);
    assert_eq!(report.skipped_rules(), 1);
}

/// A generator that does not migrate fails a load, naming it; a linter's load leaves it out
/// and keeps the rest at their own indices.
#[test]
fn an_unmigratable_generator_fails_a_load_and_not_a_lint() {
    let file = jsonl_file(&[
        r#"{"find":"methods","where":[{"constraint":"signature_match","name":"a"}],"model":{"bridge":{"to":{"where":[{"constraint":"signature_match","name":"b"}]}}}}"#,
        r#"{"find":"methods","in":{"language":"dex"},"where":[{"constraint":"signature_match","name":"c"}],"model":{"sources":[{"port":"Return","kind":"k"}]}}"#,
    ]);
    let err = match PortcullisFile::read(file.path()) {
        Ok(_) => panic!("a bridge with no arguments does not migrate"),
        Err(e) => format!("{:#}", anyhow::Error::from(e)),
    };
    assert!(err.contains("model generator at index 0"), "{err}");

    let (portcullis, rejected) = PortcullisFile::read_json_lenient(file.path()).expect("lints");
    let rejected = format!("{:#}", anyhow::Error::from(rejected.expect("reports it")));
    assert!(
        rejected.contains("model generator at index 0"),
        "{rejected}"
    );
    assert_eq!(portcullis.origin.unwrap().rule_generators, vec![1]);
}

/// A mode head's `priority` is an integer constant, 0 when not written, and only mode heads
/// take one.
#[test]
fn a_mode_head_takes_an_integer_priority() {
    for (text, priority) in [
        (r#"skip_analysis(F) :- fun(F);"#, 0),
        (r#"skip_analysis(F, priority = 10) :- fun(F);"#, 10),
        (r#"analyze(F, priority = -100) :- fun(F);"#, -100),
        (r#"F::mem2reg_full(priority = 3) :- fun(F);"#, 3),
    ] {
        let program = parse(text);
        let HeadKind::Mode(head) = program.rules[0].heads[0].kind else {
            panic!("{text}: not a mode head");
        };
        assert_eq!(head.priority, priority, "{text}");
        check_ok(text);
    }
    let err = check_err(r#"skip_analysis(F, priority = "high") :- fun(F);"#);
    assert!(err.contains("'priority' is an integer constant"), "{err}");
    let err = check_err(r#"skip_analysis(F, priority = 1, priority = 2) :- fun(F);"#);
    assert!(err.contains("takes one 'priority'"), "{err}");
    let err = check_err(r#"skip_analysis(F, priority = P) :- fun(F), P = 1;"#);
    assert!(!err.is_empty(), "a variable is not a constant");
    let err = check_err(r#"propagation(F::return <- F::arg(0), priority = 1) :- fun(F);"#);
    assert!(err.contains("'priority'"), "{err}");
}

/// The modes are heads of the same shape as `skip_analysis`.
#[test]
fn every_mode_is_a_head_of_its_own() {
    for mode in FunctionMode::ALL {
        let name = mode.relation_name();
        let text = format!(r#"{name}(F) :- fun(F, name = "f");"#);
        let program = parse(&text);
        assert!(
            matches!(program.rules[0].heads[0].kind, HeadKind::Mode(m) if m.mode == mode),
            "{text}"
        );
        assert_eq!(program.rules[0].phases(), (true, false), "{text}");
        check_ok(&text);
        let err = check_err(&format!(
            r#"{name}(F) :- fun(F, name = "f", language = "lua"),
                           fun(G, name = "g", language = "pcode");"#
        ));
        assert!(err.contains("satisfied within one import"), "{err}");
        let err = check_err(&format!(r#"{name}(F::return) :- fun(F);"#));
        assert!(err.contains(&format!("'{name}' takes a function")), "{err}");
    }
}

/// Each JSON mode becomes its head; within one generator the last of each pair wins, as in the
/// JSON format.
#[test]
fn migrates_each_mode_to_its_head() {
    let generator = |modes: &str| {
        format!(
            r#"{{"find":"methods","where":[{{"constraint":"signature_match","name":"f"}}],
                "model":{{"modes":{modes}}}}}"#
        )
    };
    for mode in FunctionMode::ALL {
        let Some(json_name) = mode.json_name() else {
            continue;
        };
        let text = migrate_and_load(&generator(&format!(r#"["{json_name}"]"#)));
        assert!(
            text.contains(&format!("{}(F) :-", mode.relation_name())),
            "{text}"
        );
    }
    let text = migrate_and_load(&generator(
        r#"["mem2reg-full","skip-analysis","mem2reg-window"]"#,
    ));
    assert!(
        text.contains("mem2reg_window(F),\n  skip_analysis(F) :-"),
        "{text}"
    );
    assert!(!text.contains("mem2reg_full"), "{text}");
}
