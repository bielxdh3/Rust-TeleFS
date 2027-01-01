package io.github.bielxdh3.telefs

import android.content.ContextWrapper
import android.content.SharedPreferences
import kotlin.concurrent.thread
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class PrefHalfCopiesTest {
    private var reading: () -> Unit = {}

    private val app = object : ContextWrapper(RuntimeEnvironment.getApplication()) {
        override fun getSharedPreferences(name: String, mode: Int): SharedPreferences {
            val real = super.getSharedPreferences(name, mode)
            return object : SharedPreferences by real {
                override fun getAll(): MutableMap<String, *> = real.all.also { reading() }
            }
        }
    }

    /** A drive is opened on one thread while a copy ends on another. */
    @Test
    fun aCopyThatEndsWhileTheNotesAreReadIsNotTakenForALeftover() {
        val notes = PrefHalfCopies(app)
        notes.begin("ending", "5")
        var ending: Thread? = null
        // Half a second for the other thread to get in between, if anything lets it.
        reading = { ending = thread { notes.end("ending", "5") }.also { it.join(500) } }

        assertEquals(emptyList<String>(), notes.left("ending"))
        ending!!.join()
    }
}
