package io.github.bielxdh3.telefs.ui

import io.github.bielxdh3.telefs.R
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config

/** The search field says what it searches: the whole drive, not only the open folder. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class SearchFieldTest {
    private fun label(language: String): String {
        RuntimeEnvironment.setQualifiers(language)
        return RuntimeEnvironment.getApplication().getString(R.string.search)
    }

    @Test
    fun theSearchFieldNamesTheDrive() {
        assertEquals("Search the drive", label("en-rUS"))
        assertEquals("Buscar no drive", label("pt-rBR"))
    }
}
