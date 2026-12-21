package so.stencil.platform;

import android.text.InputType;

import java.lang.reflect.Field;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;

/** Host regression for numbered IME edits reaching the activity's JNI boundary. */
public final class StencilActivityDispatchTest {
    private static final Class<StencilActivity> ACTIVITY = StencilActivity.class;

    private StencilActivityDispatchTest() {}

    private static void checkInputTypes() {
        int text = StencilActivity.editorInputType();
        int variation = InputType.TYPE_MASK_VARIATION;
        int suggestions = InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS;
        if ((text & InputType.TYPE_MASK_CLASS) != InputType.TYPE_CLASS_TEXT
                || (text & variation) != InputType.TYPE_TEXT_VARIATION_NORMAL
                || (text & suggestions) == 0) {
            throw new AssertionError("Terminal input is not plain text without suggestions: " + text);
        }
    }

    /** Runs against the real Android SDK jar; no Android runtime or native library is loaded. */
    public static void main(String[] args) throws Exception {
        // SDK constructors throw "Stub!" outside Android. Allocate only the activity's
        // Java state: setTextInput and send need no framework services while editor
        // is null. The production source is compiled unchanged beside this test.
        Class<?> unsafeClass = Class.forName("sun.misc.Unsafe");
        Field singleton = unsafeClass.getDeclaredField("theUnsafe");
        singleton.setAccessible(true);
        Object unsafe = singleton.get(null);
        Method allocate = unsafeClass.getMethod("allocateInstance", Class.class);
        StencilActivity activity = (StencilActivity) allocate.invoke(unsafe, ACTIVITY);
        Method send = ACTIVITY.getDeclaredMethod("send", long.class, int.class,
                String.class, int.class, int.class);
        send.setAccessible(true);

        activity.setTextInput(41, true, false, true, false);
        Field event = ACTIVITY.getDeclaredField("SELECT");
        event.setAccessible(true);
        try {
            send.invoke(activity, 41L, event.getInt(null), "", 0, 0);
            throw new AssertionError("Selection returned without reaching the unlinked JNI boundary");
        } catch (InvocationTargetException invocation) {
            Throwable cause = invocation.getCause();
            // The real native declaration is intentionally unlinked on this JVM.
            // Recursion instead throws StackOverflowError; another failure must not
            // masquerade as successful dispatch to nativeEdit.
            if (!(cause instanceof UnsatisfiedLinkError)) {
                throw new AssertionError("Selection did not reach nativeEdit", cause);
            }
            StackTraceElement[] trace = cause.getStackTrace();
            if (trace.length == 0 || !trace[0].getClassName().equals(ACTIVITY.getName())
                    || !trace[0].getMethodName().equals("nativeEdit")
                    || !trace[0].isNativeMethod()) {
                throw new AssertionError("Selection reached the wrong JNI boundary", cause);
            }
        }
        checkInputTypes();
        System.out.println("Android IME dispatch regression passed");
    }
}
