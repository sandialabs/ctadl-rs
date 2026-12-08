/* A source on a file-scope global: the code flow opens with a `source` step
 * where get() reads `secret`, at get's call in main.
 */
char *secret;
void sink(char *);
char *get(void) {
  char *y = secret;
  return y;
}
int main(void) {
  char *x = get();
  sink(x);
  return 0;
}
