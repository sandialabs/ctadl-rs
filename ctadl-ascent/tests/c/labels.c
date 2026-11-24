/* Sources and sinks whose labels differ, for `sink_labels.rs`. Each function reaches the one
 * sink, `sink_exec`, from its own source, so the tests tell the results apart by
 * `sourceFunctions`.
 */
int src_net(void);
int src_net_file(void);
struct msg {
  int len;
  int body;
};
struct msg *src_msg(void);
void sink_exec(int x);

/* A source labelled `Net` reaches a sink labelled `Exec`. */
void cross_label(void) { sink_exec(src_net()); }

/* One return, two source labels: `Net` and `File`. */
void two_source_labels(void) { sink_exec(src_net_file()); }

/* The bytes behind the returned pointer carry a plain source, `Plain`, and a saturating one,
 * `Sat`. Only the saturating one taints a field read through the pointer. */
void by_vertex(void) {
  struct msg *m = src_msg();
  sink_exec(m->body);
}
