/* Flow paths through a call that a sanitizer cuts, and around it. Each caller passes its own
 * source to a sink. `sanitize.ctadl` declares the sources and sinks; the tests write the
 * sanitizers in a file of their own, `sanitizer(F::return) :- fun(F, name = "esc");` among
 * them, and pass it to `ctadl query` only. The tests name each sink by the function that calls
 * it, found by its line, so keep each caller on one line.
 */
int esc(int x) { return x; }
int wrap(int x) { return esc(x); }
int ext_escape(int x);
int esc_unused(int x) { return x; }

void sink_sql(int x);
void sink_html(int x);

int src_sql_escaped(void);
int src_sql_raw(void);
int src_html_escaped(void);
int src_wrapped(void);
int src_ext_escaped(void);

/* Through `esc`, whose return is sanitized: cut. */
void sql_escaped(void) { sink_sql(esc(src_sql_escaped())); }

/* Around it: reported. */
void sql_raw(void) { sink_sql(src_sql_raw()); }

/* A sanitizer cuts the flow path to a sink of any kind. */
void html_escaped(void) { sink_html(esc(src_html_escaped())); }

/* `wrap` calls `esc` in its body, and its summary carries its argument to its return: the call
 * of `wrap` is not sanitized, so this is reported. */
void wrapped(void) { sink_sql(wrap(src_wrapped())); }

/* `ext_escape` has no body, so the index has no step across its call and there is no flow
 * path, with or without a sanitizer on it. */
void ext_escaped(void) { sink_sql(ext_escape(src_ext_escaped())); }
