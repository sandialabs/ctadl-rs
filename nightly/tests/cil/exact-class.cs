// A virtual call whose receiver is allocated as one class runs that class's method, or
// the one it inherits, never a subclass's override.
namespace Cases
{
    public static class Taint
    {
        public static string Source() => "secret";
        public static void Sink1(object o) { }
        public static void Sink2(object o) { }
        public static void Sink3(object o) { }
    }

    public class Base
    {
        public virtual string Get(string s) => s;
    }

    public class Leaky1 : Base { public override string Get(string s) { Taint.Sink3(s); return ""; } }
    public class Leaky2 : Base { public override string Get(string s) { Taint.Sink3(s); return ""; } }
    public class Leaky3 : Base { public override string Get(string s) { Taint.Sink3(s); return ""; } }
    public class Leaky4 : Base { public override string Get(string s) { Taint.Sink3(s); return ""; } }
    public class Leaky5 : Base { public override string Get(string s) { Taint.Sink3(s); return ""; } }

    public class Inherits : Base { }

    public static class Dispatch
    {
        // Six targets, so hybrid inlining resolves the call by the receiver's allocated class.
        public static string Call(Base b, string s) => b.Get(s);

        public static void Exact() => Taint.Sink1(Call(new Base(), Taint.Source()));

        public static void Inherited() => Taint.Sink2(Call(new Inherits(), Taint.Source()));
    }
}
