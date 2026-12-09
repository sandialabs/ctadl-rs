// WildcardSinkThroughCallee.java
public final class WildcardSinkThroughCallee {
    String data;

    static String source() {
        return "tainted";
    }

    static void sink(Object o) {
        System.out.println(o);
    }

    // Never touches `data`: the wildcard sink on `o` must still see `o.data`.
    static void forward(Object o) {
        sink(o);
    }

    public static void main(String[] args) {
        WildcardSinkThroughCallee obj = new WildcardSinkThroughCallee();
        obj.data = source();
        forward(obj);
    }
}
