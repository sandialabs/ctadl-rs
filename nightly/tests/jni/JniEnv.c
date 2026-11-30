/* Native half of the JniEnv case: every Java value is reached through JNIEnv.
 *
 * The function table is declared with the slots of <jni.h>'s JNINativeInterface
 * that the case calls, padded so each lands at its real index: NewStringUTF is
 * slot 167, GetStringUTFChars 169, SetByteArrayRegion 208. See JniFlow.c for why
 * the JNI types are declared here instead of coming from <jni.h>.
 *
 * `chars` is a helper the JNI functions hand `env` to, so its call through the
 * table is resolved from the caller's environment, a frame up. `keep` gives the
 * case a native line: its argument is tainted only if `chars` returned the
 * string's chars, that is, only if GetStringUTFChars resolved.
 *
 * `chars` tests the result before returning it. In the stripped build Ghidra has
 * no prototype for a call through the table, and recovers its return value only
 * where the code reads the return register after the call: returning the call's
 * result directly gives the call no result at all.
 */

typedef unsigned char jboolean;
typedef signed char jbyte;
typedef int jsize;
typedef void *jclass;
typedef void *jstring;
typedef void *jbyteArray;

struct JNINativeInterface;
typedef const struct JNINativeInterface *JNIEnv;

struct JNINativeInterface {
  void *slots_0_166[167];
  jstring (*NewStringUTF)(JNIEnv *, const char *);
  void *slot_168;
  const char *(*GetStringUTFChars)(JNIEnv *, jstring, jboolean *);
  void (*ReleaseStringUTFChars)(JNIEnv *, jstring, const char *);
  void *slots_171_207[37];
  void (*SetByteArrayRegion)(JNIEnv *, jbyteArray, jsize, jsize, const jbyte *);
};

static const char *keep(const char *s) { return s; }

static const char *chars(JNIEnv *env, jstring s) {
  const char *c = (*env)->GetStringUTFChars(env, s, 0);
  return c ? c : "";
}

jstring Java_JniEnv_nativeEcho(JNIEnv *env, jclass cls, jstring data) {
  const char *c = chars(env, data);
  c = keep(c);
  jstring out = (*env)->NewStringUTF(env, c);
  (*env)->ReleaseStringUTFChars(env, data, c);
  return out;
}

void Java_JniEnv_nativeFill(JNIEnv *env, jclass cls, jbyteArray out,
                            jstring data) {
  const char *c = chars(env, data);
  (*env)->SetByteArrayRegion(env, out, 0, 4, (const jbyte *)c);
  (*env)->ReleaseStringUTFChars(env, data, c);
}

jstring Java_JniEnv_nativeFixed(JNIEnv *env, jclass cls, jstring data) {
  const char *c = chars(env, data);
  (*env)->ReleaseStringUTFChars(env, data, c);
  return (*env)->NewStringUTF(env, "fixed");
}
