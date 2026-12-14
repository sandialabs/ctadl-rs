//! The test builder's own tests.

mod common;

use common::B;
use ctadl_index_simple::names::{proc_, sig, stmt, ty, var};

/// The simple design devirtualizes in its rules (its stratum A); the port's
/// rules take every virtual call as critical, so the builder does it instead:
/// a signature with one `lookup` target gives a direct call to it, two keep
/// the call critical, and none drops it from the call relations, leaving its
/// actuals.
#[test]
fn builder_applies_cha_like_stratum_a() {
    let mut b = B::default();
    b.prog.lookup = vec![
        (ty("Y"), sig("two"), proc_("Y.two")),
        (ty("Z"), sig("two"), proc_("Z.two")),
        (ty("Y"), sig("one"), proc_("Y.one")),
        (ty("Z"), sig("one"), proc_("Y.one")),
    ];
    b.proc_("m", &["x"]);
    for (st, s) in [("S1", "one"), ("S2", "two"), ("S3", "none")] {
        b.stmt(st, "m");
        b.prog.virtual_call.push((stmt(st), var("x"), sig(s)));
    }
    b.vcall("S4", "m", "x", &[]);
    let prog = b.finish();
    // One target over every receiver type is a direct call.
    assert_eq!(prog.direct_call, vec![(stmt("S1"), proc_("Y.one"))]);
    // Two stay critical.
    assert_eq!(prog.virtual_call, vec![(stmt("S2"), var("x"), sig("two"))]);
    // `S3`'s `none` and `S4`'s `poly(Obj)` have no target: no call relation
    // names them, and `S4`'s receiver is still an actual.
    assert!(prog.actual_arg.iter().any(|(s, ..)| *s == stmt("S4")));
    assert_eq!(prog.in_proc.len(), 4);

    // A statement critical for another reason keeps its virtual call rows.
    let mut b = B::default();
    b.proc_("m", &["x"]);
    b.fcall("S1", "m", "x", &[]);
    b.prog
        .virtual_call
        .push((stmt("S1"), var("x"), sig("none")));
    let prog = b.finish();
    assert_eq!(prog.virtual_call.len(), 1);
    assert!(prog.direct_call.is_empty());

    // The common programs: two targets keep `C1` critical.
    let prog = common::caller_decided_program(&["Y", "Z"]);
    assert_eq!(prog.virtual_call.len(), 1);
    prog.validate().unwrap();
}
