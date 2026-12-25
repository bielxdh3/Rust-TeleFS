package io.github.bielxdh3.telefs;

import android.app.Activity;
import android.app.Instrumentation;
import android.os.Bundle;
import dalvik.system.BaseDexClassLoader;
import uniffi.telefs_android_bridge.BridgeException;
import uniffi.telefs_android_bridge.Telefs_android_bridgeKt;

/**
 * Loads the Rust library on a device and calls it. Java and no test library on purpose: the test
 * APK shares the app's classes, so anything R8 removed from the minified app would break a runner.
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
            String version = Telefs_android_bridgeKt.bridgeVersion();
            check(version.matches("\\d+\\.\\d+\\.\\d+.*"), "bad version: " + version);
            String error = errorCode();
            check("not_found".equals(error), "bad error code: " + error);
            results.putString("stream", "OK bridgeVersion=" + version + " error=" + error + "\n"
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

    private static String errorCode() {
        try {
            Telefs_android_bridgeKt.probeError();
        } catch (BridgeException failure) {
            return ((BridgeException.Failed) failure).getCode();
        }
        return "no error";
    }

    private static void check(boolean ok, String message) {
        if (!ok) {
            throw new AssertionError(message);
        }
    }
}
