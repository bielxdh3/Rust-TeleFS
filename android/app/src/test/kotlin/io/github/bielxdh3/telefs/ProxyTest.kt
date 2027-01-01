package io.github.bielxdh3.telefs

import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextReplacement
import io.github.bielxdh3.telefs.ui.ProxyHint
import io.github.bielxdh3.telefs.ui.ProxyScreen
import io.github.bielxdh3.telefs.ui.TeleFsTheme
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "en-rUS-w360dp-h640dp")
class ProxyTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private val saved = mutableListOf<Proxy>()
    private val checked = mutableListOf<Proxy>()
    private var open by mutableStateOf(true)

    private fun show(stored: Proxy) {
        val access = object : ProxyAccess {
            override fun load() = stored

            override suspend fun check(proxy: Proxy): ProxyCheck {
                checked += proxy
                return ProxyCheck.Login
            }
        }
        rule.setContent {
            TeleFsTheme(false) {
                if (open) ProxyScreen(access, { saved += it }, { open = false }, Dispatchers.Unconfined)
            }
        }
    }

    @Test
    fun telegramProxyLinksAreRecognised() {
        assertTrue(isTelegramProxyLink("tg://proxy?server=a.example&port=443&secret=ee"))
        assertTrue(isTelegramProxyLink(" https://t.me/proxy?server=a.example&port=443&secret=ee"))
        assertFalse(isTelegramProxyLink("proxy.example"))
        assertFalse(Proxy(user = "ana", password = "hunter2").toString().contains("hunter2"))
        assertFalse(Proxy(host = "ana:hunter2@proxy.example").toString().contains("hunter2"))
    }

    @Test
    fun theSwitchAppliesAtOnceAndTestSaysWhatIsWrong() {
        val stored = Proxy(host = "proxy.example", port = 1080, user = "ana", password = "p w")
        show(stored)

        rule.onNodeWithText("Use proxy").assertIsOff().performClick()
        rule.waitForIdle()
        assertEquals(listOf(stored.copy(enabled = true)), saved)

        rule.onNodeWithText("Test").performScrollTo().performClick()
        rule.onNodeWithText("Wrong user or password.").performScrollTo().assertIsDisplayed()
        assertEquals(listOf(stored.copy(enabled = true)), checked)
    }

    @Test
    fun whatWasTypedIsKeptOnLeaving() {
        show(Proxy())
        rule.onNodeWithText("Use proxy").assertIsNotEnabled()

        rule.onNodeWithText("Server").performTextReplacement("proxy.example")
        rule.onNodeWithText("Port").performTextReplacement("1080")
        rule.onNodeWithText("Done").performScrollTo().performClick()
        rule.waitForIdle()

        assertEquals(listOf(Proxy(host = "proxy.example", port = 1080)), saved)
    }

    @Test
    fun aTelegramProxyLinkIsRefused() {
        show(Proxy(port = 443))

        rule.onNodeWithText("Server").performTextReplacement("tg://proxy?server=a.example&port=443&secret=ee")

        rule.onNodeWithText("Telegram proxy links are not supported. Only SOCKS5 proxies work.")
            .performScrollTo().assertIsDisplayed()
        rule.onNodeWithText("Use proxy").assertIsNotEnabled()
    }

    @Test
    fun aLinkInTheServerFieldDoesNotKeepTheProxyOn() {
        val stored = Proxy(enabled = true, host = "proxy.example", port = 1080)
        show(stored)

        rule.onNodeWithText("Server").performTextReplacement("tg://proxy?server=a.example&port=443&secret=ee")
        rule.onNodeWithText("Use proxy").performScrollTo().performClick()
        rule.waitForIdle()

        assertEquals(listOf(stored.copy(enabled = false)), saved)
    }

    @Test
    fun theResultOfATestIsNotShownForSomethingElse() {
        val answer = CompletableDeferred<ProxyCheck>()
        val access = object : ProxyAccess {
            override fun load() = Proxy(host = "proxy.example", port = 1080)

            override suspend fun check(proxy: Proxy) = answer.await()
        }
        rule.setContent { TeleFsTheme(false) { ProxyScreen(access, {}, {}, Dispatchers.Unconfined) } }

        rule.onNodeWithText("Test").performScrollTo().performClick()
        rule.onNodeWithText("Server").performScrollTo().performTextReplacement("other.example")
        answer.complete(ProxyCheck.Works)
        rule.waitForIdle()

        rule.onNodeWithText("Telegram answers through this proxy.").assertDoesNotExist()
    }

    @Test
    fun theProxyIsRecommendedOnlyWhenTheInternetWorks() {
        var works by mutableStateOf(false)
        rule.setContent { TeleFsTheme(false) { ProxyHint(false, works) {} } }
        rule.onNodeWithText("Telegram is not answering. A proxy may help.").assertDoesNotExist()

        works = true

        rule.onNodeWithText("Telegram is not answering. A proxy may help.").assertIsDisplayed()
        rule.onNodeWithText("Proxy").assertIsDisplayed()
    }
}
