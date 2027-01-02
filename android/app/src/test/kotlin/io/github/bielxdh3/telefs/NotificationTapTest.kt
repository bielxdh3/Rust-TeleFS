package io.github.bielxdh3.telefs

import java.io.File
import javax.xml.parsers.DocumentBuilderFactory
import org.junit.Assert.assertEquals
import org.junit.Test
import org.w3c.dom.Element

// The notification's intent is not the launcher's, so with the default launch mode a tap on it
// stacked a second activity, on the sign-in screen.
class NotificationTapTest {
    @Test
    fun theMainActivityIsReusedWhenItIsOnTop() {
        val manifest = DocumentBuilderFactory.newInstance().newDocumentBuilder()
            .parse(File("src/main/AndroidManifest.xml")).documentElement
        val activity = manifest.getElementsByTagName("activity").item(0) as Element

        assertEquals(".MainActivity", activity.getAttribute("android:name"))
        assertEquals("singleTop", activity.getAttribute("android:launchMode"))
    }
}
