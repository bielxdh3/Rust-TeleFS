package io.github.bielxdh3.telefs

import java.io.File
import javax.xml.parsers.DocumentBuilderFactory
import org.junit.Assert.assertEquals
import org.junit.Test
import org.w3c.dom.Element

// From Android 12, allowBackup="false" does not stop device-to-device transfers; only the data
// extraction rules do, and the session must never leave the device.
class BackupRulesTest {
    private fun parse(path: String): Element =
        DocumentBuilderFactory.newInstance().newDocumentBuilder().parse(File(path)).documentElement

    private fun Element.children(tag: String): List<Element> =
        getElementsByTagName(tag).let { nodes -> List(nodes.length) { nodes.item(it) as Element } }

    @Test
    fun nothingIsBackedUpOrTransferred() {
        val application = parse("src/main/AndroidManifest.xml").children("application").single()
        assertEquals("@xml/data_extraction_rules", application.getAttribute("android:dataExtractionRules"))

        val rules = parse("src/main/res/xml/data_extraction_rules.xml")
        val domains = listOf("root", "file", "database", "sharedpref", "external")
        val all = (domains + listOf("root", "file", "database", "sharedpref").map { "device_$it" }).toSet()
        for (section in listOf("cloud-backup", "device-transfer")) {
            val element = rules.children(section).single()
            assertEquals(section, emptyList<Element>(), element.children("include"))
            val excluded = element.children("exclude").filter { it.getAttribute("path") == "." }
            assertEquals(section, all, excluded.map { it.getAttribute("domain") }.toSet())
        }
    }
}
