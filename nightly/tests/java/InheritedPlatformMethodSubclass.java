// InheritedPlatformMethodSubclass.java
import java.util.ArrayList;

public final class InheritedPlatformMethodSubclass {
    // Neither class declares the method called on it, so each call's stub is named after the
    // class: Names inherits get from a superclass off the program, Task inherits compareTo from
    // an interface off it.
    static class Names extends ArrayList<String> { }

    abstract static class Task implements Runnable, Comparable<Task> {
        int rank(Task other) { return compareTo(other); }
    }

    static void sink(String s) { System.out.println(s); }
    static void sink(int n) { System.out.println(n); }

    public static void main(String[] args) {
        Names names = new Names();
        sink(names.get(0));
        Task t = new Task() {
            public void run() { }
            public int compareTo(Task o) { return 0; }
        };
        sink(t.rank(t));
    }
}
