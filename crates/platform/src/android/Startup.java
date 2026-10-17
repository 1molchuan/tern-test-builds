package so.stencil.platform;

import android.app.Activity;
import android.view.View;
import android.view.ViewTreeObserver;

/** UI-thread-only startup handoff for the process's single NativeActivity. */
public final class Startup {
    private static boolean ready;

    private Startup() {}

    public static void install(Activity activity) {
        ready = false;
        View decor = activity.getWindow().getDecorView();
        decor.getViewTreeObserver().addOnPreDrawListener(new ViewTreeObserver.OnPreDrawListener() {
            @Override
            public boolean onPreDraw() {
                // Layout and native-surface creation still run. Only the framework's
                // draw-complete report (and therefore splash dismissal) must wait.
                if (!ready) {
                    return false;
                }
                decor.getViewTreeObserver().removeOnPreDrawListener(this);
                return true;
            }
        });
    }

    public static void presented(Activity activity) {
        ready = true;
        activity.getWindow().getDecorView().invalidate();
    }
}
