/* Taint that reaches calls with no body and no model, for the absorbing query. `src_a` and
 * `src_b` are the sources, of kinds `A` and `B`, each called once. `log_one`, `log_two`,
 * `log_field` and `sink_out` have neither a body nor a model, so an argument taint reaches is
 * absorbed, but for `sink_out`'s argument 0, which `absorbing.ctadl` makes a sink. `pass_model`
 * has a propagation model and `pass_body` a body, so neither absorbs: both pass `A` on. The
 * tests name the absorbing calls by line, so keep each call on the line it is on.
 */
int src_a(void);
int src_b(void);
int pass_model(int v);
void log_one(int x);
void log_two(int x, int y);
void sink_out(int x, int y);
struct rec {
  int tag;
  int val;
};
void log_field(struct rec *r);

int pass_body(int v) { return v; }

void flows(void) {
  int a = src_a();
  int b = src_b();
  struct rec r;
  log_one(a);
  log_one(pass_body(a));
  log_two(pass_model(a), b);
  sink_out(a, b);
  r.tag = 0;
  r.val = b;
  log_field(&r);
}
