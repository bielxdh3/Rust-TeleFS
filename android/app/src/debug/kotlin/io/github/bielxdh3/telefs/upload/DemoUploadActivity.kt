package io.github.bielxdh3.telefs.upload

import android.app.Activity
import android.os.Bundle

/** Sends two invented files through the service, to try it on a device before the app does. */
class DemoUploadActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        (UploadHost.executor as? FakeUploadExecutor)?.run {
            add("VID_1.mp4", 310L * 1024 * 1024)
            add("VID_2.mp4", 310L * 1024 * 1024)
        }
        if (!askForUploadNotifications(0)) send()
    }

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) = send()

    // The service starts while this activity is still visible; a refused permission does not stop it.
    private fun send() {
        UploadService.start(this)
        finish()
    }
}
