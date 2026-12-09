// SanitizerFlow.java
public final class SanitizerFlow {
    static String source() {
        return "tainted";
    }

    static String escape(String s) {
        return s;
    }

    static void sqlSink(String s) {
        System.out.println(s);
    }

    public static void main(String[] args) {
        String data = source();
        sqlSink(escape(data));
        sqlSink(data);
    }
}
