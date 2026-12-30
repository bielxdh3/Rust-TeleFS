package io.github.bielxdh3.telefs

import android.app.job.JobScheduler
import android.content.pm.PackageManager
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
private class QuietCancellation : Cancellation(NoHandle) {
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

    override fun held(): Repository = this

    override fun delete(id: Int) {
        deleted += "$current/$id"
    }

    override val demo get() = false
    override val drives = listOf(Drive(1, "open"), Drive(2, "locked", encrypted = true), Drive(3, "other"))
    override val entries = mutableListOf<Entry>()

    override fun driveKey(drive: Drive): String = drive.name

    override val openDrive get() = current

    override fun opensAlone(drive: Drive) = false

    override fun open(drive: Drive, password: String?) {
        if (unreachable) throw java.io.IOException("No network")
        opening(drive)()
        opened += drive.name
        entries.clear()
    }

    override fun createFolder(parent: Int?, name: String) {
        entries += Entry(entries.size + 1, name, parent, true, 0, LocalDate.EPOCH, false)
    }

    override fun destination() = Destination { parent, name, _: InputStream ->
        added += "$current/$name"
        entries += Entry(entries.size + 1, name, parent, false, 3, LocalDate.EPOCH, false)
    }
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

    private fun screens() =
        AppModel(drives, login = SignedIn(LoginState.LoggedIn), backups = chosen, phone = camera, newCancellation = ::QuietCancellation)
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
