// NoReturnFlow.java: `System.exit` and `Runtime.halt` never return, by the shipped Java
// defaults, so a flow past one is false; `stop` never returns because it calls `System.exit`.
public final class NoReturnFlow {
    static String source() {
        return "tainted";
    }

    static void sink(String s) {
        System.out.println(s);
    }

    static void stop(String s) {
        sink(s);
        System.exit(1);
        sink(s);
    }

    static void halt(String s) {
        Runtime.getRuntime().halt(1);
        sink(s);
    }

    public static void main(String[] args) {
        String data = source();
        if (args.length > 1) {
            halt(data);
        }
        stop(data);
        sink(data);
    }
}
