package io.github.bielxdh3.telefs;

import android.app.Activity;
import android.app.Instrumentation;
import android.os.Bundle;
import dalvik.system.BaseDexClassLoader;

/**
 * Loads the Rust library on a device and calls it. Java and no test library on purpose: the test
 * APK shares the app's classes, so anything R8 removed from the minified app would break a runner.
 * The calls themselves are in {@code src/smoke}; build with -Psmoke.
 */
public class Smoke extends Instrumentation {
    @Override
    public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        start();
    }

    @Override
    public void onStart() {
        Bundle results = new Bundle();
        int code = Activity.RESULT_CANCELED;
        try {
            String summary = SmokeRun.run(getTargetContext().getCacheDir());
            results.putString("stream", summary + "\n"
                    // Which ABI this run really covered.
                    + "is64Bit=" + android.os.Process.is64Bit() + " library="
                    + ((BaseDexClassLoader) getTargetContext().getClassLoader())
                            .findLibrary("telefs_android_bridge") + "\n");
            code = Activity.RESULT_OK;
        } catch (Throwable failure) {
            results.putString("stream", "FAILED " + android.util.Log.getStackTraceString(failure));
        }
        finish(code, results);
    }
}
