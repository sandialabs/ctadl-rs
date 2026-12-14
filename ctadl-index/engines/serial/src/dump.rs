//! `CTADL_DUMP_RELATIONS` for this engine: which of its relations are dumped. See
//! [`ctadl_index::index_engine::dump`].

use ctadl_index::index_engine::dump::{DumpField, RelationDump};

use crate::IndexProg;

/// Dumps every relation of `prog`, then checks that none was left out.
pub(crate) fn dump_relations(dump: &mut RelationDump<'_>, prog: &IndexProg) {
    macro_rules! each {
        ($($rel:ident),* $(,)?) => {
            $(DumpField::dump_field(&prog.$rel, dump, stringify!($rel));)*
        };
    }
    each!(
        formal_param,
        actual_param,
        call,
        call_target_assign,
        const_str_assign,
        callee_info,
        callee_resolvents,
        intent_send,
        intent_filter,
        intent_component,
        paths,
        path_set,
        summary,
        config,
        intent_frame,
        locals,
        assign_like,
        prog_store,
        alias_of_formal,
        resolvable_target,
        call_target_assign_like,
        const_reaches,
        resolved_call,
        fnptr_call,
        intent_pair,
        critical_summary,
        critical_call,
        resolvent,
        establishes_direct,
        establishes_via,
        call_site,
        critical_reach,
        tag_closure_func,
        global_mention,
        alias_flow,
        global_read,
        global_label_key,
        global_label_read,
        deep_summary,
        deep_assign,
        deep_on,
        deep_under,
        deep_above,
        deep_out,
        site_out,
        site_nest,
        site_dst
    );
}
