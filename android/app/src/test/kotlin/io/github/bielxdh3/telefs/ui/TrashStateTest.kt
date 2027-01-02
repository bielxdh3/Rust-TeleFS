package io.github.bielxdh3.telefs.ui

import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.FakeRepository
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.Repository
import io.github.bielxdh3.telefs.Trashed
import kotlin.coroutines.CoroutineContext
import kotlinx.coroutines.CoroutineDispatcher
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** The recycle bin says it is empty only once it has been read, and says when it could not be. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "en-rUS-w360dp-h640dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class TrashStateTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private var held = false
    private val work = object : CoroutineDispatcher() {
        override fun dispatch(context: CoroutineContext, block: Runnable) {
            if (!held) block.run()
        }
    }

    private var broken = false
    private val repository = object : Repository by FakeRepository() {
        override fun trash(): List<Trashed> = if (broken) throw IllegalStateException("unreadable") else emptyList()
    }

    private val model = AppModel(repository = repository, copies = work)

    private fun openBin() {
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        rule.setContent { TeleFsTheme(false) { TrashScreen(model, state) } }
    }

    private fun shows(id: Int) = rule.onNodeWithText(rule.activity.getString(id))

    @Test
    fun aBinStillBeingReadIsNotCalledEmpty() {
        openBin()
        held = true

        rule.runOnIdle { model.openTrash() }

        shows(R.string.trash_nothing).assertDoesNotExist()
    }

    @Test
    fun aBinThatCouldNotBeReadSaysSo() {
        openBin()
        broken = true

        rule.runOnIdle { model.openTrash() }

        shows(R.string.catalog_error).assertExists()
        shows(R.string.trash_nothing).assertDoesNotExist()
    }

    @Test
    fun aBinThatWasReadAndHoldsNothingIsCalledEmpty() {
        openBin()

        rule.runOnIdle { model.openTrash() }

        shows(R.string.trash_nothing).assertExists()
    }
}
