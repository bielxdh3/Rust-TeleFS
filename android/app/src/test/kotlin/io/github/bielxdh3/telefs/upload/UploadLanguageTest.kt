package io.github.bielxdh3.telefs.upload

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Test

/** The service cannot run in a unit test, so this reads its source. */
class UploadLanguageTest {
    @Test
    fun everyNotificationTextUsesTheLanguagePickedInTheApp() {
        val source = File("src/main/kotlin/io/github/bielxdh3/telefs/upload/UploadService.kt").readText()
        // A bare getString() answers in the phone's language.
        assertEquals(emptyList<String>(), source.lines().filter { Regex("""(?<![.\w])getString\(""").containsMatchIn(it) }.map(String::trim))
    }
}
