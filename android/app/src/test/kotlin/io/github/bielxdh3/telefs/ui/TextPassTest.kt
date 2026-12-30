package io.github.bielxdh3.telefs.ui

import android.app.Activity
import android.content.Intent
import android.net.Uri
import androidx.activity.ComponentActivity
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import io.github.bielxdh3.telefs.AppLock
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.BackupFolder
import io.github.bielxdh3.telefs.BackupStore
import io.github.bielxdh3.telefs.FakeRepository
import io.github.bielxdh3.telefs.NoBackups
import io.github.bielxdh3.telefs.Repository
import io.github.bielxdh3.telefs.Tab
import io.github.bielxdh3.telefs.Trashed
import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** What the screens say in Portuguese, what TalkBack is told, and large text on a small phone. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "pt-rBR-w360dp-h640dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class TextPassTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private val repository = object : Repository by FakeRepository() {
        override val openDrive: String get() = "drive"

        override fun trash() = listOf(Trashed(1, "Fotos/ferias na praia.jpg", 1024))
    }

    // NoBackups forgets what is chosen.
    private val backups = object : BackupStore by NoBackups {
        override var folders = emptyList<BackupFolder>()
    }

    private val model = AppModel(repository = repository, backups = backups)

    private fun signIn() {
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
    }

    private fun show(content: @Composable (AppState) -> Unit) {
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        rule.setContent { TeleFsTheme(false) { content(state) } }
    }

    @Test
    fun deletingOneChosenItemIsAskedInTheSingular() {
        signIn()
        val files = model.state.entries.filter { !it.isFolder }
        model.toggleSelect(files[0].id)
        show { FilesScreen(model, it) }

        rule.onNodeWithContentDescription("Excluir").performClick()
        rule.onNodeWithText("Excluir 1 item?").assertExists()

        rule.runOnUiThread { model.toggleSelect(files[1].id) }
        rule.onNodeWithText("Excluir 2 itens?").assertExists()
    }

    @Test
    fun theSeekBarOfTheAppsPlayerHasAName() {
        signIn()
        val clip = File(rule.activity.cacheDir, "shared/one/clip.mp4").apply {
            parentFile!!.mkdirs()
            writeText("x")
        }
        show { App(model, it, AppLock(false, { false }, { 0 }) {}) { _, _ -> {} } }
        rule.runOnUiThread {
            model.select(Tab.Files)
            val file = model.state.entries.first { !it.isFolder }
            model.openFile(file.id)
            model.openWith()
            model.sharing(file) { clip }
        }

        rule.onNodeWithContentDescription("Posição da reprodução")
            .assert(SemanticsMatcher.keyIsDefined(SemanticsProperties.ProgressBarRangeInfo))
    }

    @Test
    @Config(qualifiers = "pt-rBR-w320dp-h640dp")
    fun atTwiceTheFontSizeRestoreGoesUnderTheFileItRestores() {
        signIn()
        show { state ->
            CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, 2f)) {
                TrashScreen(model, state)
            }
        }
        rule.runOnUiThread { model.openTrash() }

        val name = rule.onNodeWithText("ferias na praia.jpg", useUnmergedTree = true).getUnclippedBoundsInRoot()
        val restore = rule.onNodeWithText("Restaurar").getUnclippedBoundsInRoot()
        // Under the text it starts where the name does; beside it, far to the right.
        assertTrue("$restore beside $name", restore.left - name.left < 8.dp)
    }

    // The top of a memory card has no name of its own.
    @Test
    fun theTopOfAStorageIsBackedUpUnderAPortugueseName() {
        signIn()
        show { SettingsScreen(model, it.copy(demo = false), "", {}, AppLock(false, { false }, { 0 }) {}) { _, _ -> {} } }

        rule.onNodeWithText("Escolher pasta").performScrollTo().performClick()
        rule.runOnUiThread {
            val asked = shadowOf(rule.activity).nextStartedActivityForResult
            val tree = Uri.parse("content://com.android.externalstorage.documents/tree/1234-5678%3A")
            shadowOf(rule.activity).receiveResult(asked.intent, Activity.RESULT_OK, Intent().setData(tree))
        }
        rule.waitForIdle()

        assertEquals(listOf("Celular"), model.state.backupFolders.map { it.name })
    }
}
