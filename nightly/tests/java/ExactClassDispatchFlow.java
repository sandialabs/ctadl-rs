// ExactClassDispatchFlow.java
public final class ExactClassDispatchFlow {
    static class Base {
        String get(String s) { return s; }
    }

    static class Leaky1 extends Base {
        String get(String s) { sink(s); return ""; }
    }

    static class Leaky2 extends Base {
        String get(String s) { sink(s); return ""; }
    }

    static class Leaky3 extends Base {
        String get(String s) { sink(s); return ""; }
    }

    static class Leaky4 extends Base {
        String get(String s) { sink(s); return ""; }
    }

    static class Leaky5 extends Base {
        String get(String s) { sink(s); return ""; }
    }

    static class Inherits extends Base { }

    static String source() { return "tainted"; }
    static void sink(String s) { System.out.println(s); }

    static String call(Base b, String s) {
        return b.get(s);
    }

    public static void main(String[] args) {
        sink(call(new Base(), source()));
        sink(call(new Inherits(), source()));
    }
}
