package io.github.bielxdh3.telefs

import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import io.github.bielxdh3.telefs.ui.App
import io.github.bielxdh3.telefs.ui.TeleFsTheme
import kotlin.coroutines.CoroutineContext
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

private const val UNSAVED = "The proxy change could not be saved. It will be undone when the app restarts."

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "en-rUS-w360dp-h640dp")
class ProxySaveTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    /** Keeps what it is given. [full] refuses it; [unusable] keeps it and then reports a failure. */
    private class Store(private val full: Boolean = false, private val unusable: Boolean = false) : ProxyAccess {
        var kept = Proxy()

        override fun load() = kept

        override fun save(proxy: Proxy) {
            check(!full) { "no room" }
            kept = proxy
            check(!unusable) { "no relay" }
        }
    }

    private val wanted = Proxy(enabled = true, host = "proxy.example", port = 1080)

    private fun model(store: Store, io: CoroutineDispatcher = Dispatchers.Unconfined): AppModel {
        val repository = object : Repository by FakeRepository() {
            override val proxies = store
        }
        return AppModel(repository, io = io)
    }

    private fun save(store: Store) {
        val model = model(store)
        var shown by mutableStateOf(model.state)
        model.onChange = { shown = it }
        rule.setContent { TeleFsTheme(false) { App(model, shown) } }
        rule.runOnUiThread { model.saveProxy(wanted) }
        rule.waitForIdle()
    }

    @Test
    fun aCallThatHoldsTheQueueDoesNotDelayTheProxy() {
        // A network call has the model's thread: nothing queued behind it runs.
        val held = object : CoroutineDispatcher() {
            override fun dispatch(context: CoroutineContext, block: Runnable) = Unit
        }
        val store = Store()

        model(store, held).saveProxy(wanted)

        assertEquals(wanted, store.kept)
    }

    @Test
    fun aSaveThatFailsIsSaid() {
        save(Store(full = true))

        rule.onNodeWithText(UNSAVED).assertIsDisplayed()
        rule.onNodeWithText("OK").performClick()
        rule.onNodeWithText(UNSAVED).assertDoesNotExist()
    }

    @Test
    fun aProxyThatWasKeptIsNotCalledUnsaved() {
        save(Store(unusable = true))

        rule.onNodeWithText(UNSAVED).assertDoesNotExist()
    }
}
