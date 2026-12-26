package io.github.bielxdh3.telefs

import java.io.File
import javax.xml.parsers.DocumentBuilderFactory
import org.junit.Assert.assertEquals
import org.junit.Test
import org.w3c.dom.Element

// The launcher icon is the desktop logo: same colors, with a layer for themed icons.
class LauncherIconTest {
    private fun parse(path: String): Element =
        DocumentBuilderFactory.newInstance().newDocumentBuilder().parse(File(path)).documentElement

    private fun colors(path: String): Set<String> =
        Regex("#[0-9A-Fa-f]{6}").findAll(File(path).readText()).map { it.value.uppercase() }.toSet()

    @Test
    fun theLauncherIconIsTheDesktopLogo() {
        val application = parse("src/main/AndroidManifest.xml").getElementsByTagName("application").item(0) as Element
        assertEquals("@mipmap/ic_launcher", application.getAttribute("android:icon"))

        val icon = parse("src/main/res/mipmap-anydpi/ic_launcher.xml")
        for (layer in listOf("background", "foreground", "monochrome")) {
            assertEquals(layer, 1, icon.getElementsByTagName(layer).length)
        }

        assertEquals(
            colors("../../distribution/icons/telefs.svg"),
            colors("src/main/res/drawable/ic_launcher_foreground.xml") + colors("src/main/res/values/colors.xml"),
        )
    }
}
