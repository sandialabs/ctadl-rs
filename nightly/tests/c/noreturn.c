/* Calls that never return: a flow before one is real, and a flow past one is
 * false. `exit` never returns by the shipped native defaults, and `fatal` by
 * its declaration; `stops` never returns because it calls `exit`.
 */

#include <stdlib.h>

int source(void);
void sink(int x);
_Noreturn void fatal(const char *why);

void stops(int x) {
  sink(x);
  exit(1);
  sink(x);
}

void declared(int x) {
  fatal("no");
  sink(x);
}

int main(int argc, char **argv) {
  (void)argv;
  int data = source();
  if (argc > 1) {
    declared(data);
  }
  stops(data);
  sink(data);
  return 0;
}
