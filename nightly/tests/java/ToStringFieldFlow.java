/* A source stored in a field reaches a sink through the object's toString().
 *
 * This case supplies no propagation model of its own; the query model names only the source
 * and the sink. The shipped Java defaults read `toString` deeply: its result's value gets the
 * labels of the receiver and of every path under it, so `o.name` reaches `o.toString()`. An
 * ordinary copy of the receiver would carry only the receiver's own labels, and none of these
 * flows would exist.
 *
 *   Named     overrides toString; the dispatch model stands in for its body.
 *   Plain     does not override it, so the call names Plain and resolves to Object's.
 *   describe  calls toString on its parameter, so it is summarized as reading it deeply.
 */
public class ToStringFieldFlow {
  static String source() {
    return "tainted";
  }

  static void sink(String x) {
    System.out.println(x);
  }

  static class Named {
    String name;

    @Override
    public String toString() {
      return "Named(" + name + ")";
    }
  }

  static class Plain {
    String name;
  }

  static String describe(Object o) {
    return o.toString();
  }

  public static void main(String[] args) {
    Named named = new Named();
    named.name = source();
    sink(named.toString());

    Plain plain = new Plain();
    plain.name = source();
    sink(plain.toString());

    Plain other = new Plain();
    other.name = source();
    sink(describe(other));
  }
}
