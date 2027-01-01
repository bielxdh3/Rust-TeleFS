package io.github.bielxdh3.telefs

import android.app.job.JobScheduler
import android.content.pm.PackageManager
import io.github.bielxdh3.telefs.upload.OpenDriveExecutor
import java.io.InputStream
import java.time.LocalDate
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.After
import org.junit.Assert.assertSame
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import uniffi.telefs_android_bridge.AccountInfo
import uniffi.telefs_android_bridge.Cancellation
import uniffi.telefs_android_bridge.Login
import uniffi.telefs_android_bridge.LoginState
import uniffi.telefs_android_bridge.NoHandle

private class SignedIn(private val state: LoginState) : Login(NoHandle) {
    override suspend fun check(cancel: Cancellation) = state

    override suspend fun account(cancel: Cancellation) = AccountInfo("Ana Souza", "5511987654321")
}

/** The real one cannot be made under Robolectric: its cleaner is refused from SDK 33. */
internal class QuietCancellation : Cancellation(NoHandle) {
    override fun cancel() = Unit
    override fun close() = Unit
}

/** Three drives: "open", "locked" (its password is not kept) and "other", which has no folder. */
private class Drives(private val fake: FakeRepository = FakeRepository()) : Repository by fake {
    val added = mutableListOf<String>()
    val opened = mutableListOf<String>()
    private var current: String? = null
    private var turn = 0
    val deleted = mutableListOf<String>()
    var unreachable = false

    /** An opening that takes long: it lands when called, unless a newer one was asked for. */
    fun opening(drive: Drive): () -> Unit {
        val mine = ++turn
        return { if (mine == turn) current = drive.name }
    }

    override fun claim(): String? {
        turn++
        return current
    }

    /** As the bridge does: what is held stays on its drive, whichever is opened afterwards. */
    override fun held(): Repository = on(current)

    private fun on(drive: String?): Repository = object : Repository by this {
        override val openDrive = drive
        override val entries get() = list(drive)
        override fun createFolder(parent: Int?, name: String) = make(drive, parent, name)
        override fun destination() = into(drive)
        override fun delete(id: Int) = remove(drive, id)
        override fun move(id: Int, parent: Int?, name: String) = Unit
    }

    private fun remove(drive: String?, id: Int) {
        deleted += "$drive/$id"
    }

    override fun delete(id: Int) = remove(current, id)

    override val demo get() = false
    override val drives = listOf(Drive(1, "open"), Drive(2, "locked", encrypted = true), Drive(3, "other"))
    private val lists = mutableMapOf<String?, MutableList<Entry>>()
    private fun list(drive: String?) = lists.getOrPut(drive) { mutableListOf() }
    override val entries get() = list(current)

    /** Run once, in the middle of the next file that is copied to a drive. */
    var onCopy: (() -> Unit)? = null

    override fun driveKey(drive: Drive): String = drive.name

    override val openDrive get() = current

    override fun opensAlone(drive: Drive) = false

    override fun open(drive: Drive, password: String?) {
        if (unreachable) throw java.io.IOException("No network")
        opening(drive)()
        opened += drive.name
    }

    override fun createFolder(parent: Int?, name: String) = make(current, parent, name)

    private fun make(drive: String?, parent: Int?, name: String) {
        list(drive) += Entry(list(drive).size + 1, name, parent, true, 0, LocalDate.EPOCH, false)
    }

    override fun destination() = into(current)

    private fun into(drive: String?) = Destination { parent, name, _: InputStream ->
        onCopy?.also { onCopy = null }?.invoke()
        added += "$drive/$name"
        list(drive) += Entry(list(drive).size + 1, name, parent, false, 3, LocalDate.EPOCH, false)
    }
}

private class Kept(var all: List<SavedSend>) : SendStore {
    override fun load() = all

    override fun save(all: List<SavedSend>) {
        this.all = all.toList()
    }

    override fun open(source: String) = 9
}

private class Camera : PhoneFolders {
    val deleted = mutableListOf<String>()

    override fun files(tree: String) = listOf(PhoneFile("$tree.jpg", 3, 1, "content://$tree"))

    override fun delete(source: String) {
        deleted += source
    }

    override fun open(source: String): InputStream = "abc".byteInputStream()
}

private class Chosen(override var folders: List<BackupFolder>) : BackupStore {
    private val marks = mutableMapOf<String, String>()

    override fun sent(folder: BackupFolder, path: String) = marks["${folder.drive}|$path"]

    override fun mark(folder: BackupFolder, path: String, stamp: String) {
        marks["${folder.drive}|$path"] = stamp
    }
}

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class BackgroundBackupTest {
    private val app get() = RuntimeEnvironment.getApplication()
    private val jobs get() = app.getSystemService(JobScheduler::class.java).allPendingJobs

    private val drives = Drives()
    private val camera = Camera()
    private val chosen = Chosen(
        listOf(
            BackupFolder("open", "camera", "Camera", move = true),
            BackupFolder("locked", "secret", "Secret"),
        ),
    )
    private var queuesSent = 0

    private fun run(state: LoginState = LoginState.LoggedIn, allowed: Boolean = true) = runBlocking {
        BackgroundBackup.run(
            { allowed },
            { AppModel(drives, login = SignedIn(state), backups = chosen, phone = camera, newCancellation = ::QuietCancellation) },
        ) { queuesSent++ }
    }

    private fun screens(sends: SendStore = NoSends) =
        AppModel(drives, executor = OpenDriveExecutor(), login = SignedIn(LoginState.LoggedIn), sends = sends, backups = chosen, phone = camera, newCancellation = ::QuietCancellation)
            .also {
                it.start()
                BackgroundBackup.screens = it
            }

    @After
    fun noScreensAreLeft() {
        BackgroundBackup.hidden()
        BackgroundBackup.screens = null
    }

    @Test
    fun theModelOfAHiddenAppDoesNotKeepTheDrivesFromBeingBackedUp() {
        screens()
        BackgroundBackup.hidden()
        val own = AppModel(drives, login = SignedIn(LoginState.LoggedIn), backups = chosen, phone = camera, newCancellation = ::QuietCancellation)

        runBlocking { BackgroundBackup.run({ true }, { BackgroundBackup.model({ own }) }) { queuesSent++ } }

        assertEquals(listOf("open"), drives.opened)
    }

    @Test
    fun theModelOfAnAppOnTheScreenIsTheOneUsed() {
        val screens = screens()
        BackgroundBackup.shown()

        assertSame(screens, BackgroundBackup.model({ error("no second model while the app is in use") }))
    }

    @Test
    fun theDriveOnTheScreenIsTakenBackWhenTheAppReturns() {
        screens().openDrive(1)
        BackgroundBackup.hidden()
        // What a run does in the meantime.
        drives.open(drives.drives[2], null)

        BackgroundBackup.shown()

        assertEquals("open", drives.openDrive)
    }

    @Test
    fun aFileIsNotDeletedWhileAnotherDriveIsOpen() {
        val screens = screens()
        screens.openDrive(1)
        drives.entries += Entry(7, "a.txt", null, false, 3, LocalDate.EPOCH, false)
        screens.refreshDrive()
        drives.open(drives.drives[2], null)

        screens.deleteFile(7)

        assertEquals(emptyList<String>(), drives.deleted)
    }

    @Test
    fun aFileIsNotSavedSharedOrOpenedWhileAnotherDriveIsOpen() {
        val screens = screens()
        screens.openDrive(1)
        drives.entries += Entry(7, "a.txt", null, false, 3, LocalDate.EPOCH, false)
        screens.refreshDrive()
        screens.openFile(7)
        val asked = mutableListOf<String>()
        screens.onSave = { asked += "save" }
        screens.onShare = { asked += "share" }

        for (ask in listOf(screens::download, screens::share, screens::openWith)) {
            drives.open(drives.drives[2], null)
            ask()
            // Its own drive is taken back, to be asked again.
            assertEquals("open", drives.openDrive)
        }

        assertEquals(emptyList<String>(), asked)
    }

    @Test
    fun whatIsSavedOrSharedIsNamedByTheDriveOnTheScreen() {
        val screens = screens()
        screens.openDrive(1)
        // Opened between the tap and the look at which drive to read from.
        drives.open(drives.drives[2], null)

        assertEquals("open", screens.screenKey)
    }

    @Test
    fun anOpeningStillOnItsWayDoesNotTakeTheDriveAfterTheAppReturns() {
        screens().openDrive(1)
        BackgroundBackup.hidden()
        val late = drives.opening(drives.drives[2])

        BackgroundBackup.shown()
        late()

        assertEquals("open", drives.openDrive)
    }

    @Test
    fun aDriveThatCannotBeReachedOnReturnDoesNotAskForAPassword() {
        val screens = screens()
        screens.openDrive(1)
        BackgroundBackup.hidden()
        drives.open(drives.drives[2], null)
        drives.unreachable = true

        BackgroundBackup.shown()

        assertEquals(Screen.Main, screens.state.screen)
    }

    @Test
    fun aBackupKeepsToItsDriveWhenAnotherIsOpenedInTheMiddle() {
        drives.onCopy = { drives.open(drives.drives[2], null) }

        screens().openDrive(1)

        assertEquals(listOf("open/camera.jpg"), drives.added)
        // Recorded as sent, or the next run sends it a second time.
        assertTrue(chosen.sent(chosen.folders[0], "camera.jpg") != null)
    }

    @Test
    fun whatAnotherModelAddedToTheSavedSendsIsNotWrittenOver() {
        val first = SavedSend("locked", null, "a.mp4", 9, "content://a", paused = true)
        val store = Kept(listOf(first))
        val screens = screens(store)
        store.all = store.all + SavedSend("other", null, "b.mp4", 9, "content://b")

        screens.togglePause(-1)

        assertEquals(listOf("a.mp4", "b.mp4"), store.all.map { it.name })
    }

    @Test
    fun aReplacementRemovesTheOldFileFromTheDriveItWasSentTo() {
        val screens = screens()
        screens.openDrive(3)
        drives.entries += Entry(7, "a.txt", null, false, 3, LocalDate.EPOCH, false)
        screens.refreshDrive()
        screens.addFiles { listOf(PickedFile("a.txt", 3).apply { content = { "abc".byteInputStream() } }) }
        drives.onCopy = { drives.open(drives.drives[0], null) }

        screens.answerDuplicates(Duplicate.Replace)

        assertEquals(listOf("other/7"), drives.deleted)
    }

    @Test
    fun offUntilTurnedOnAndThenNothingIsScheduled() {
        assertFalse(BackgroundBackup.isOn(app))
        BackgroundBackup.ensure(app)

        assertEquals(0, jobs.size)
    }

    @Test
    fun turningItOnSchedulesAJobThatOutlivesARestartAndOffCancelsIt() {
        BackgroundBackup.set(app, true)

        assertTrue(BackgroundBackup.isOn(app))
        val job = jobs.single()
        assertTrue(job.isPeriodic)
        assertTrue(job.isPersisted)
        assertEquals(BackupJob::class.java.name, job.service.className)

        BackgroundBackup.set(app, false)

        assertFalse(BackgroundBackup.isOn(app))
        assertEquals(0, jobs.size)
    }

    @Test
    fun aFolderKeptOfflineHasTheJobWithFolderBackupOff() {
        PrefMarks(app).folders = listOf("open/1")

        BackgroundBackup.ensure(app)
        assertEquals(1, jobs.size)

        BackgroundBackup.set(app, false)
        assertEquals(1, jobs.size)
    }

    @Test
    fun aRunFetchesWhatIsNewInAFolderKeptOffline() {
        drives.open(drives.drives[0], null)
        drives.createFolder(null, "Trip")
        drives.entries += Entry(2, "new.jpg", 1, false, 3, LocalDate.EPOCH, false)
        val marks = MemoryMarks().apply { folders = listOf("open/1") }
        val copied = mutableSetOf<Int>()
        val kept = object : KeptFiles {
            override fun has(drive: String, file: Entry) = file.id in copied

            override suspend fun keep(drive: String, file: Entry) {
                copied += file.id
            }

            override fun drop(drive: String, file: Entry) = Unit

            override fun clear() = Unit
        }

        runBlocking {
            BackgroundBackup.run(
                { true },
                {
                    AppModel(drives, login = SignedIn(LoginState.LoggedIn), backups = NoBackups, phone = camera, marks = marks, kept = kept, newCancellation = ::QuietCancellation)
                },
            ) { queuesSent++ }
        }

        assertEquals(setOf(2), copied)
    }

    @Test
    fun aJobTheSystemDroppedIsPutBack() {
        BackgroundBackup.set(app, true)
        app.getSystemService(JobScheduler::class.java).cancelAll()

        BackgroundBackup.ensure(app)

        assertEquals(1, jobs.size)
    }

    @Test
    fun theSystemIsAllowedToStartItAfterARestart() {
        val info = app.packageManager.getPackageInfo(
            app.packageName,
            PackageManager.GET_SERVICES or PackageManager.GET_PERMISSIONS,
        )
        val service = info.services.orEmpty().singleOrNull { it.name == BackupJob::class.java.name }

        assertEquals("android.permission.BIND_JOB_SERVICE", service?.permission)
        assertTrue("android.permission.RECEIVE_BOOT_COMPLETED" in info.requestedPermissions.orEmpty())
    }

    @Test
    fun aRunSendsTheFoldersOfTheDrivesThatOpenWithoutAsking() {
        run()

        assertEquals(listOf("open"), drives.opened)
        assertEquals(listOf("open/camera.jpg"), drives.added)
        assertTrue(queuesSent > 0)
        // A move folder: the drive has not proved it holds the file, so it stays on the phone.
        assertEquals(emptyList<String>(), camera.deleted)
    }

    @Test
    fun aRunWithNobodySignedInSendsNothing() {
        run(LoginState.LoggedOut)

        assertEquals(emptyList<String>(), drives.added)
        assertEquals(0, queuesSent)
    }

    @Test
    fun whileTheRulesHoldNothingIsEvenOpened() {
        run(allowed = false)
        assertEquals(emptyList<String>(), drives.opened)

        run()

        assertEquals(listOf("open"), drives.opened)
    }
}
