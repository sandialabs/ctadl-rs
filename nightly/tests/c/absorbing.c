/* An absorbing query: taint that reaches a function with no body and no model.
 *
 * produce() is a source. Its value reaches two calls:
 *   record(x)   record() is declared and defined nowhere, and no model names
 *               it, so the taint on its argument is absorbed there: a result
 *               at that call.
 *   discard(y)  discard() has a body, which ignores its argument. A function
 *               with a body never absorbs, and the taint goes no further, so
 *               nothing is reported at that call.
 *
 * The models declare no sink: an absorbing query needs none.
 */

int produce(void);
void record(int x);

void discard(int x) { (void)x; }

void absorbed(void) {
  int x = produce();
  record(x);
}

void dropped(void) {
  int y = produce();
  discard(y);
}

int main(void) {
  absorbed();
  dropped();
  return 0;
}
