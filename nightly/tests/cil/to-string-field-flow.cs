// The Object contract's digests (cil-index.ctadl): a source stored in a field reaches the result
// of ToString and Equals, which read the receiver, the operand and every path under them. Each
// scenario sinks into its own function.
namespace Cases
{
    public static class Taint
    {
        public static string Source() => "secret";
        public static void Sink1(object o) { }
        public static void Sink2(object o) { }
        public static void Sink3(object o) { }
        public static void Sink4(object o) { }
    }

    public class Named
    {
        public string Name;
        public override string ToString() => "Named(" + Name + ")";
    }

    public class Plain
    {
        public string Name;
    }

    public struct Box
    {
        public string Name;
    }

    public static class ToStringFieldFlow
    {
        // A constrained call on a type parameter passes the receiver by address: the struct's
        // field is under the pointer's pointee.
        static string Show<T>(T x) => x.ToString();

        // A class that overrides ToString: the dispatch model stands in for its body.
        public static void Overridden()
        {
            var n = new Named();
            n.Name = Taint.Source();
            Taint.Sink1(n.ToString());
        }

        // A class that does not override it.
        public static void Inherited()
        {
            var p = new Plain();
            p.Name = Taint.Source();
            Taint.Sink2(p.ToString());
        }

        public static void ValueType()
        {
            var b = new Box();
            b.Name = Taint.Source();
            Taint.Sink3(Show(b));
        }

        // A field of Equals's operand, not its receiver.
        public static void Operand(object a)
        {
            var p = new Plain();
            p.Name = Taint.Source();
            Taint.Sink4(a.Equals(p));
        }
    }
}
