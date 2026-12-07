// InheritedMethodFlow.java
public final class InheritedMethodFlow {
    interface Echo {
        default String echo(String s) { return s; }
    }

    static class Base implements Echo {
        String id(String s) { return s; }
        static String staticId(String s) { return s; }
    }

    static class Sub extends Base { }

    static String source() { return "tainted"; }
    static void sink(String s) { System.out.println(s); }

    public static void main(String[] args) {
        Base b = new Base();
        sink(b.id(source()));
        Sub s = new Sub();
        sink(s.id(source()));
        sink(Sub.staticId(source()));
        sink(s.echo(source()));
    }
}
