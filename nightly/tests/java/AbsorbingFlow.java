/* An absorbing query: taint that reaches a method with no body and no model.
 *
 * source() is a source. Its value reaches two calls:
 *   record(a)   record() is native: it has no body in this artifact, and no
 *               model names it, so the taint on its argument is absorbed
 *               there: a result at that call.
 *   discard(b)  discard() has a body, which ignores its argument. A method
 *               with a body never absorbs, and the taint goes no further, so
 *               nothing is reported at that call.
 *
 * The models declare no sink: an absorbing query needs none.
 */
public class AbsorbingFlow {
  static String source() {
    return "tainted";
  }

  static native void record(String s);

  static void discard(String s) {}

  public static void main(String[] args) {
    String a = source();
    record(a);
    String b = source();
    discard(b);
  }
}
