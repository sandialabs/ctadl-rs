// JniEnv.java -- taint that crosses the JNI boundary only through JNIEnv accessors.
//
// The native half never touches a Java value directly. It reads the string with
// `(*env)->GetStringUTFChars`, builds the result with `(*env)->NewStringUTF`, and writes
// the caller's array with `(*env)->SetByteArrayRegion`: indirect calls through the
// function table the JVM hands over in `JNIEnv *`. Each flow below needs those calls
// resolved to CTADL's accessor models.
//
// `nativeFixed` is the negative: it reads the tainted string but returns a constant.
//
// The native half is JniEnv.c.
public final class JniEnv {

    static {
        System.loadLibrary("jnienv");
    }

    private static native String nativeEcho(String data);

    private static native void nativeFill(byte[] out, String data);

    private static native String nativeFixed(String data);

    // SOURCE: returns data that (pretend) comes from outside the program.
    static String source() {
        return System.getProperty("user.name");
    }

    // SINK: consumes the data in a way that could be sensitive.
    static void sink(String s) {
        System.out.println(s);
    }

    static void sinkBytes(byte[] b) {
        System.out.println(b.length);
    }

    public static void main(String[] args) {
        String tainted = source();
        String echoed = nativeEcho(tainted);
        sink(echoed);
        byte[] buf = new byte[16];
        nativeFill(buf, tainted);
        sinkBytes(buf);
        String fixed = nativeFixed(tainted);
        sink(fixed);
    }
}
