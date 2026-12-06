struct obj {
  int name;
  int other;
};

int source(void);
int digest(struct obj *o);
void sink_hit(int);

void use(struct obj *o) {
  o->name = source();
  int r = digest(o);
  sink_hit(r);
}
