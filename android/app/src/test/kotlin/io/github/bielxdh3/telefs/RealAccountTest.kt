package io.github.bielxdh3.telefs

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineDispatcher
import kotlin.coroutines.CoroutineContext
import io.github.bielxdh3.telefs.upload.BridgeUploadExecutor
import io.github.bielxdh3.telefs.upload.OpenDriveExecutor
import java.io.ByteArrayInputStream
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import java.util.concurrent.CountDownLatch
import kotlin.concurrent.thread
import org.junit.Test
import uniffi.telefs_android_bridge.CodeDelivery
import uniffi.telefs_android_bridge.AndroidSecretStore
import uniffi.telefs_android_bridge.BridgeException
import uniffi.telefs_android_bridge.Cancellation
import uniffi.telefs_android_bridge.Drive as RemoteDrive
import uniffi.telefs_android_bridge.DriveKeyStore
import uniffi.telefs_android_bridge.DriveLeftovers
import uniffi.telefs_android_bridge.DriveRecord
import uniffi.telefs_android_bridge.DriveRegistry
import uniffi.telefs_android_bridge.FoundDrive
import uniffi.telefs_android_bridge.LocalFile
import uniffi.telefs_android_bridge.Login
import uniffi.telefs_android_bridge.LoginState
import uniffi.telefs_android_bridge.NoHandle
import uniffi.telefs_android_bridge.Node
import uniffi.telefs_android_bridge.NodeKind
import uniffi.telefs_android_bridge.OpenFile
import uniffi.telefs_android_bridge.AccountInfo
import uniffi.telefs_android_bridge.SyncState
import uniffi.telefs_android_bridge.TransferProgress
import uniffi.telefs_android_bridge.TrashItem
import uniffi.telefs_android_bridge.UploadState
import uniffi.telefs_android_bridge.Upload as Queued

/** Telegram's side of a sign-in: no network, no account. */
private class FakeLogin(var stored: LoginState = LoginState.LoggedOut) : Login(NoHandle) {
    val calls = mutableListOf<String>()

    var reachable = true

    override suspend fun check(cancel: Cancellation): LoginState {
        slow?.await()
        return if (reachable) stored else throw BridgeException.Failed("network_transient", null)
    }

    var delivery = CodeDelivery.PHONE

    /** Holds the check, or the answer to a code, until completed. */
    var slow: CompletableDeferred<Unit>? = null
    var codeFailure = "code_invalid"

    override suspend fun account(cancel: Cancellation) = AccountInfo("Ana Souza", "5511987654321")

    override suspend fun requestCode(phone: String, cancel: Cancellation): CodeDelivery {
        calls += "code to $phone"
        return delivery
    }

    override suspend fun resendCode(cancel: Cancellation): CodeDelivery {
        calls += "resend"
        return delivery
    }

    override suspend fun submitCode(code: String, cancel: Cancellation): LoginState {
        slow?.await()
        if (code != "24680") throw BridgeException.Failed(codeFailure, null)
        return LoginState.PasswordRequired("a hint")
    }

    override suspend fun submitPassword(password: String, cancel: Cancellation) {
        calls += "password"
    }

    override suspend fun logOut(cancel: Cancellation) {
        calls += "log out"
    }
}

internal class FakeFile(private val node: Node, private val closed: (ULong) -> Unit = {}) : OpenFile(NoHandle) {
    var written = ByteArray(0)
    var complete = false

    override fun stat() = node

    override suspend fun writeAt(offset: ULong, data: ByteArray, cancel: Cancellation) {
        assertEquals(written.size.toULong(), offset)
        written += data
    }

    override fun closeFile() {
        complete = true
        closed(written.size.toULong())
    }

    override fun close() = Unit
}

internal class FakeDrive : RemoteDrive(NoHandle) {
    val nodes = mutableMapOf<ULong, Node>()
    val files = mutableListOf<FakeFile>()
    private var next = 2uL

    private fun node(parent: ULong, name: String, kind: NodeKind) =
        Node(next++, parent, name, kind, 0uL, 0L).also { nodes[it.id] = it }

    override fun listChildren(id: ULong, offset: UInt, limit: UInt) =
        nodes.values.filter { it.parent == id }.drop(offset.toInt()).take(limit.toInt())

    override fun stat(id: ULong) = nodes.getValue(id)

    override fun mkdir(parent: ULong, name: String) = node(parent, name, NodeKind.FOLDER)

    override fun rename(id: ULong, newParent: ULong, newName: String) =
        nodes.getValue(id).copy(parent = newParent, name = newName).also { nodes[id] = it }

    val deleted = mutableListOf<ULong>()

    var deleting: () -> Unit = {}

    override fun delete(id: ULong) {
        deleted += id
        nodes.remove(id)
        deleting()
    }

    override fun deleteTree(id: ULong, cancel: Cancellation) {
        nodes.values.filter { it.parent == id }.map { it.id }.forEach { deleteTree(it, cancel) }
        nodes.remove(id)
    }

    val binned = mutableListOf<TrashItem>()

    override fun trash() = binned.toList()

    override fun restore(id: ULong): Node {
        val item = binned.first { it.id == id }
        binned -= item
        return Node(id, 1uL, item.path.removePrefix("/"), NodeKind.FILE, item.size, 0L).also { nodes[id] = it }
    }

    override fun emptyTrash(): ULong {
        val count = binned.size.toULong()
        binned.clear()
        return count
    }

    override fun purge(id: ULong) {
        nodes.remove(id)
    }

    override fun createFile(parent: ULong, name: String): OpenFile {
        val made = node(parent, name, NodeKind.FILE)
        // As the real drive does, the file then has the size of what was written.
        return FakeFile(made) { size -> nodes[made.id]?.let { nodes[made.id] = it.copy(size = size) } }.also { files += it }
    }

    override fun open(id: ULong): OpenFile = FakeFile(nodes.getValue(id))

    override fun uid(id: ULong) = "$id"

    val sent = mutableListOf<Pair<LocalFile, String>>()

    override suspend fun importFile(
        source: LocalFile,
        parent: ULong,
        name: String,
        progress: TransferProgress,
        cancel: Cancellation,
    ): Node {
        sent += source to name
        importing(progress)
        return node(parent, name, NodeKind.FILE).copy(size = importedSize).also { nodes[it.id] = it }
    }

    var importing: suspend (TransferProgress) -> Unit = {}
    val discarded = mutableListOf<String>()
    var importedSize = 0uL

    override suspend fun discardImport(parent: ULong, name: String) {
        discarded += name
    }

    var queued = emptyList<Queued>()

    /** How often the queue was asked to resume one file, and all of them at once. */
    var resumedOne = 0
    var resumedAll = 0

    override fun resumeUpload(id: ULong, publicationId: ByteArray): Boolean {
        resumedOne++
        return true
    }

    override fun resumeAllUploads(): ULong {
        resumedAll++
        return queued.size.toULong()
    }
    val resolved = mutableListOf<Pair<ULong, Boolean>>()

    override fun uploads(dayStartMs: Long) = queued

    override fun resolveUnverified(id: ULong, keep: Boolean) {
        resolved += id to keep
    }
}

internal class FakeRegistry(val drive: FakeDrive) : DriveRegistry(NoHandle) {
    val records = mutableListOf<DriveRecord>()

    override fun drives() = records.toList()

    override fun forget() = records.clear()

    override fun rename(id: String, name: String, cancel: Cancellation) {
        records.replaceAll { if (it.id == id) it.copy(name = name) else it }
    }

    override fun discover(cancel: Cancellation) = emptyList<FoundDrive>()

    /** The code the next removal or deletion is refused with. */
    var refusal: String? = null
    val takenOff = mutableListOf<String>()

    override fun shared(id: String, cancel: Cancellation) = false

    override fun removeFromPhone(id: String, leftovers: DriveLeftovers, cancel: Cancellation) =
        takeOff("remove", id, leftovers)

    override fun deleteEverywhere(id: String, leftovers: DriveLeftovers, cancel: Cancellation) =
        takeOff("delete", id, leftovers)

    /** Removals the app died in, which the registry still has to finish. */
    var unfinished = listOf<String>()

    override fun finishRemovals(leftovers: DriveLeftovers) = unfinished.forEach { takeOff("finish", it, leftovers) }

    private fun takeOff(how: String, id: String, leftovers: DriveLeftovers) {
        refusal?.let { throw BridgeException.Failed(it, null) }
        leftovers.remove(id)
        records.removeAll { it.id == id }
        takenOff += "$how $id"
    }

    var synced = SyncState.UP_TO_DATE
    var syncs = 0

    /** The code the next syncs fail with. */
    var syncFails: String? = null

    override fun sync(id: String, cancel: Cancellation): SyncState {
        syncs++
        syncFails?.let { throw BridgeException.Failed(it, null) }
        return synced
    }

    override fun create(name: String, cancel: Cancellation) =
        DriveRecord("new", name, 1L, 2L, false).also { records += it }

    /** The drive the next open gives. */
    var current: RemoteDrive = drive

    /** Runs while a drive is being opened, to hold one open back. */
    var opening: (String) -> Unit = {}

    override fun open(id: String, cancel: Cancellation): RemoteDrive {
        opening(id)
        return current
    }

    val passwords = mutableListOf<String>()
    val secured = mutableListOf<String>()

    override fun enableEncryption(id: String, password: String, keys: DriveKeyStore, cancel: Cancellation) {
        secured += "on $password"
        records.replaceAll { if (it.id == id) it.copy(encrypted = true) else it }
    }

    override fun changePassword(id: String, old: String, password: String, keys: DriveKeyStore, cancel: Cancellation) {
        if (old != "segredo") throw BridgeException.Failed("bad_password", null)
        secured += "changed to $password"
    }

    override fun passwordHint(id: String, cancel: Cancellation): String? = null

    override fun setPasswordHint(id: String, password: String, hint: String, keys: DriveKeyStore, cancel: Cancellation) {
        secured += "hint $hint"
    }

    override fun openEncrypted(id: String, password: String, keys: DriveKeyStore, cancel: Cancellation): RemoteDrive {
        if (password != "segredo") throw BridgeException.Failed("bad_password", null)
        passwords += password
        return current
    }
}

private class FakeSecrets : AndroidSecretStore {
    val entries = mutableMapOf<String, ByteArray>()

    override fun get(key: String) = entries[key]

    override fun put(key: String, value: ByteArray) {
        entries[key] = value
    }

    override fun remove(key: String) {
        entries.remove(key)
    }
}

private class FakeBackups : BackupStore {
    override var folders = emptyList<BackupFolder>()
    private val kept = mutableMapOf<String, String>()

    override fun sent(folder: BackupFolder, path: String) = kept["${folder.tree}/$path"]

    override fun mark(folder: BackupFolder, path: String, stamp: String) {
        kept["${folder.tree}/$path"] = stamp
    }
}

private class FakePhone : PhoneFolders {
    var looked = 0
    var names = listOf("a.jpg")
    var opened: (String) -> Unit = {}
    var modified = 1L
    var content = ByteArray(1)
    var gone = false
    val deleted = mutableListOf<String>()

    override fun delete(source: String) {
        deleted += source
    }

    override fun files(tree: String): List<PhoneFile> {
        looked++
        if (gone) throw java.io.IOException("The card is out")
        // As on a phone, a deleted file is not listed again.
        return names.map { PhoneFile(it, 1, modified, "$tree/$it") }.filterNot { it.source in deleted }
    }

    override fun open(source: String): ByteArrayInputStream {
        opened(source)
        return ByteArrayInputStream(content)
    }
}

private class FakeSends : SendStore {
    var kept = emptyList<SavedSend>()
    val opened = mutableListOf<String>()

    override var resumeOnAdd = false

    override fun load() = kept

    override fun save(all: List<SavedSend>) {
        kept = all.toList()
    }

    override fun open(source: String): Int {
        opened += source
        return 9
    }
}

internal object NoKeys : DriveKeyStore {
    override fun load(driveId: String): ByteArray? = null

    override fun save(driveId: String, blob: ByteArray) = Unit
}

class RealAccountTest {
    private val login = FakeLogin()
    private val drive = FakeDrive()
    private val registry = FakeRegistry(drive)
    private val secrets = FakeSecrets()
    private var ask = true
    private val passwords = RememberedPasswords(secrets, { ask }, { ask = it })
    private var trashFolder = true
    private val repository = BridgeRepository(registry, NoKeys, passwords, { trashFolder })

    private val model by lazy {
        AppModel(repository = repository, executor = OpenDriveExecutor(), login = login)
    }

    private val state get() = model.state

    private fun names() = state.visible().map { it.name }

    @Test
    fun anOpenLeftBehindDoesNotTakeTheDriveFromTheNextOne() {
        registry.records += DriveRecord("a", "a", 1L, 2L, false)
        registry.records += DriveRecord("b", "b", 1L, 2L, false)
        val entered = CountDownLatch(1)
        val go = CountDownLatch(1)
        registry.opening = {
            if (it == "a") {
                entered.countDown()
                go.await()
            }
        }
        // A background run's open, still under way when the person opens another drive.
        val late = thread { repository.open(Drive(1, "a"), null) }
        entered.await()
        repository.open(Drive(2, "b"), null)
        go.countDown()
        late.join()

        assertEquals("b", repository.openDrive)
    }

    private fun onTheDrive() {
        login.stored = LoginState.LoggedIn
        model.start()
        model.createDrive()
    }

    private fun withADeletedFile() {
        onTheDrive()
        drive.binned += TrashItem(50uL, "/old.txt", 7uL, 0L)
        model.openTrash()
    }

    @Test
    fun aTapThatSendsNoCodeRemovesNothingFromThePhone() {
        var removed = 0
        model.onSignOut = { removed++ }
        // A slow network: the stored session is still being checked behind the phone screen.
        val check = CompletableDeferred<Unit>()
        login.slow = check
        model.start()

        model.sendCode("11987654321", "+55")
        assertEquals(0, removed)

        login.stored = LoginState.LoggedIn
        check.complete(Unit)
        // The keyboard's "Done" works with the button disabled.
        model.setOffline(true)
        model.sendCode("11987654321", "+55")
        assertEquals(0, removed)
        assertEquals(emptyList<String>(), login.calls)
    }

    @Test
    fun anExpiredCodeGoesBackToAskForANewOne() {
        login.codeFailure = "code_expired"
        model.sendCode("11987654321", "+55")

        model.submitCode("11111")

        assertEquals(Screen.Phone, state.screen)
        assertEquals(SignInError.CodeExpired, state.error)
    }

    @Test
    fun aLateRefusalOfACodeDoesNotShowUnderTheNumber() {
        model.sendCode("11987654321", "+55")
        val answer = CompletableDeferred<Unit>()
        login.slow = answer
        model.submitCode("11111")

        model.usePhone()
        answer.complete(Unit)

        assertEquals(Screen.Phone, state.screen)
        assertEquals(null, state.error)
    }

    @Test
    fun theRecycleBinListsWhatWasDeletedAndBackClosesIt() {
        withADeletedFile()

        assertEquals(listOf(Trashed(50, "/old.txt", 7)), state.trash)
        model.back()
        assertEquals(null, state.trash)
    }

    @Test
    fun refreshingBringsInWhatAnotherDeviceChanged() {
        onTheDrive()
        drive.mkdir(1uL, "FromThePc")
        val before = registry.syncs

        model.refreshDrive()

        assertEquals(listOf("FromThePc"), names())
        assertEquals(before + 1, registry.syncs)
    }

    @Test
    fun aNameAlreadyInTheFolderAsksWhetherToReplaceKeepOrSkip() {
        onTheDrive()
        fun send() = model.addFiles {
            listOf(PickedFile("a.mp4", 1).also { it.content = { ByteArrayInputStream(ByteArray(1)) } })
        }
        send()
        val first = drive.files.single().stat().id

        send()
        assertEquals(listOf("a.mp4"), state.duplicates)
        assertEquals(1, drive.files.size)
        model.answerDuplicates(Duplicate.Skip)
        assertEquals(null, state.duplicates)
        assertEquals(1, drive.files.size)

        send()
        model.answerDuplicates(Duplicate.KeepBoth)
        assertEquals(setOf("a.mp4", "a (2).mp4"), names().toSet())

        send()
        model.answerDuplicates(Duplicate.Replace)
        assertEquals(setOf("a.mp4", "a (2).mp4"), names().toSet())
        assertEquals(false, first in drive.nodes)
    }

    @Test
    fun aNameTheDriveTakesForOneInTheFolderAsksToo() {
        onTheDrive()
        fun send(name: String) = model.addFiles {
            listOf(PickedFile(name, 1).also { it.content = { ByteArrayInputStream(ByteArray(1)) } })
        }
        // One name to the drive, two to lowercase(): Greek final sigma and sigma.
        send("\u03c2")

        send("\u03c3")

        assertEquals(listOf("\u03c3"), state.duplicates)
        model.answerDuplicates(Duplicate.Replace)
        assertEquals(listOf("\u03c2"), names())
    }

    @Test
    fun aReplacementThatDoesNotCopyLeavesTheOldFile() {
        onTheDrive()
        model.addFiles {
            listOf(PickedFile("a.mp4", 1).also { it.content = { ByteArrayInputStream(ByteArray(1)) } })
        }
        val first = drive.files.single().stat().id

        model.addFiles {
            listOf(PickedFile("a.mp4", 2).also { it.content = { throw java.io.IOException("gone") } })
        }
        model.answerDuplicates(Duplicate.Replace)

        assertEquals("a.mp4", drive.nodes[first]?.name)
        assertEquals(listOf("a.mp4"), names())
    }

    @Test
    fun aReplacementSentInPartsRemovesTheOldFileOnlyOnceItIsSent() {
        val model = withSends()
        model.sendsTheLargeFile()
        val first = drive.nodes.values.single { it.name == "big" }.id
        drive.importing = { throw BridgeException.Failed("offline", null) }
        fun again() {
            model.addFiles {
                listOf(
                    PickedFile("big", 100).also {
                        it.content = { ByteArrayInputStream(ByteArray(1)) }
                        it.descriptor = { 7 }
                        it.source = "content://big"
                    },
                )
            }
            model.answerDuplicates(Duplicate.Replace)
        }

        again()
        assertEquals(true, first in drive.nodes)

        drive.importing = {}
        model.retryUpload(model.state.uploads.single().id)

        assertEquals(false, first in drive.nodes)
        assertEquals(listOf("big"), drive.nodes.values.map { it.name })
    }

    @Test
    fun withoutANetworkASignedInPhoneStillReachesItsDrives() {
        onTheDrive()
        login.reachable = false

        val again = AppModel(repository = repository, executor = OpenDriveExecutor(), login = login)
        again.start()

        assertEquals(Screen.Drives, again.state.screen)
        assertEquals(1, again.state.drives.size)

        val offline = AppModel(repository = repository, executor = OpenDriveExecutor(), login = login)
        offline.setOffline(true, holdUploads = false)
        offline.start()

        assertEquals(Screen.Drives, offline.state.screen)
    }

    @Test
    fun aFolderAndAFileInItChosenTogetherGoToTheBinOnce() {
        onTheDrive()
        val folder = drive.mkdir(1uL, "trip")
        val inside = drive.mkdir(folder.id, "deeper")
        val file = drive.createFile(inside.id, "a.jpg").stat()
        model.refreshDrive()

        model.toggleSelect(folder.id.toInt())
        model.toggleSelect(file.id.toInt())
        model.deleteSelected()

        // The folder takes the file with it; deleted again in the bin, it would be gone for good.
        assertEquals(emptyList<ULong>(), drive.deleted)
        assertEquals(emptyList<ULong>(), drive.nodes.keys.toList())
    }

    @Test
    fun aMoveFolderDeletesALargeFileOnceItsPartsAreOnTheDrive() {
        val model = AppModel(
            repository = repository,
            executor = OpenDriveExecutor(),
            login = login,
            backups = backups,
            phone = phone,
            room = { 0 },
            sends = sends,
        )
        login.stored = LoginState.LoggedIn
        model.start()
        model.createDrive()
        drive.importedSize = 1uL
        backups.folders = listOf(BackupFolder(repository.openDrive!!, "content://camera", "Camera", move = true))

        model.backUp()
        assertEquals(emptyList<String>(), phone.deleted)
        model.backUp()

        assertEquals(listOf("content://camera/a.jpg"), phone.deleted)
    }

    @Test
    fun anOlderSendNeverAuthorisesDeletingANewerVersion() {
        val model = AppModel(
            repository = repository,
            executor = OpenDriveExecutor(),
            login = login,
            backups = backups,
            phone = phone,
            room = { 0 },
            sends = sends,
        )
        login.stored = LoginState.LoggedIn
        model.start()
        model.createDrive()
        drive.importedSize = 1uL
        backups.folders = listOf(BackupFolder(repository.openDrive!!, "content://camera", "Camera", move = true))
        val older = CompletableDeferred<Unit>()
        val newer = CompletableDeferred<Unit>()
        drive.importing = { older.await() }
        model.backUp()
        // Edited without changing its size while the first send runs.
        phone.modified = 2
        phone.content = byteArrayOf(2)
        drive.importing = { newer.await() }
        model.backUp()

        older.complete(Unit)
        model.backUp()

        assertEquals(emptyList<String>(), phone.deleted)
    }

    @Test
    fun aLargeFileThatFinishesWhileAnotherDriveIsOpenIsStillDeletedByItsMoveFolder() {
        val model = AppModel(
            repository = repository,
            executor = OpenDriveExecutor(),
            login = login,
            backups = backups,
            phone = phone,
            room = { 0 },
            sends = sends,
        )
        registry.records += DriveRecord("b", "b", 1L, 2L, false)
        login.stored = LoginState.LoggedIn
        model.start()
        model.createDrive()
        drive.importedSize = 1uL
        backups.folders = listOf(BackupFolder(repository.openDrive!!, "content://camera", "Camera", move = true))
        val sent = CompletableDeferred<Unit>()
        drive.importing = { sent.await() }
        model.backUp()

        registry.current = FakeDrive()
        model.openDrive(1)
        sent.complete(Unit)
        registry.current = drive
        model.openDrive(2)
        model.backUp()

        assertEquals(listOf("content://camera/a.jpg"), phone.deleted)
    }

    @Test
    fun aDriveGetsAPasswordAndChangesItFromThePhone() {
        onTheDrive()

        model.encryptDrive("segredo")
        assertEquals(listOf("on segredo"), registry.secured)
        assertEquals(true, state.drive?.encrypted)
        assertEquals(PasswordNote.Done, state.passwordNote)

        model.changeDrivePassword("errada", "outra-senha")
        assertEquals(PasswordNote.Wrong, state.passwordNote)

        model.changeDrivePassword("segredo", "outra-senha")
        assertEquals(PasswordNote.Done, state.passwordNote)
        assertEquals("changed to outra-senha", registry.secured.last())
    }

    @Test
    fun aFolderOfThePhoneIsSentIntoTheOpenFolderOnce() {
        val model = backingUp()
        phone.names = listOf("a.jpg", "sub/b.jpg")

        model.sendFolder("content://trip", "Trip")
        model.sendFolder("content://trip", "Trip")

        assertEquals(listOf("a.jpg", "b.jpg"), drive.files.map { it.stat().name })
        val trip = drive.nodes.values.single { it.name == "Trip" }
        assertEquals(1uL, trip.parent)
        assertEquals(trip.id, drive.files.first().stat().parent)
    }

    @Test
    fun theRecycleBinFolderCanBeKeptOutOfTheFileList() {
        onTheDrive()
        val bin = drive.mkdir(1uL, ".Trash")
        drive.mkdir(bin.id, "old")
        model.refreshDrive()
        assertEquals(listOf(".Trash"), names())

        trashFolder = false
        model.refreshDrive()

        assertEquals(emptyList<String>(), names())
        assertEquals(false, state.entries.any { it.name == "old" })
    }

    @Test
    fun severalItemsAreChosenThenMovedOrDeletedTogether() {
        onTheDrive()
        model.createFolder("A")
        model.createFolder("B")
        model.createFolder("C")
        val id = { name: String -> state.entries.single { it.name == name }.id }
        val c = id("C")

        model.toggleSelect(id("A"))
        model.toggleSelect(id("B"))
        model.moveSelected(c)
        assertEquals(emptySet<Int>(), state.selected)
        assertEquals(setOf(c), state.entries.filter { it.name != "C" }.map { it.parent }.toSet())

        model.open(c)
        model.toggleSelect(id("A"))
        model.toggleSelect(id("B"))
        model.deleteSelected()
        assertEquals(listOf("C"), state.entries.map { it.name })
    }

    @Test
    fun aFileKeptOfflineSaysSoUntilItIsLetGoOrTheAccountSignsOut() {
        val held = mutableSetOf<Int>()
        val store = object : KeptFiles {
            override fun has(drive: String, file: Entry) = file.id in held
            override suspend fun keep(drive: String, file: Entry) {
                held += file.id
            }
            override fun drop(drive: String, file: Entry) {
                held -= file.id
            }
            override fun clear() = held.clear()
        }
        val model = AppModel(repository = repository, executor = OpenDriveExecutor(), login = login, kept = store)
        login.stored = LoginState.LoggedIn
        model.start()
        model.createDrive()
        model.addFiles { listOf(PickedFile("a.mp4", 1).also { it.content = { ByteArrayInputStream(ByteArray(1)) } }) }
        val id = model.state.entries.single().id

        model.keepOffline(id, true)
        assertEquals(true, model.state.entries.single().onPhone)
        model.refreshDrive()
        assertEquals(true, model.state.entries.single().onPhone)

        model.keepOffline(id, false)
        assertEquals(false, model.state.entries.single().onPhone)

        model.keepOffline(id, true)
        model.askSignOut()
        model.signOut()
        assertEquals(emptySet<Int>(), held)
    }

    @Test
    fun aFolderKeptOfflineAlsoKeepsWhatArrivesInItLater() {
        val held = mutableSetOf<Int>()
        val store = object : KeptFiles {
            override fun has(drive: String, file: Entry) = file.id in held
            override suspend fun keep(drive: String, file: Entry) {
                held += file.id
            }
            override fun drop(drive: String, file: Entry) {
                held -= file.id
            }
            override fun clear() = held.clear()
        }
        val model = AppModel(repository = repository, executor = OpenDriveExecutor(), login = login, kept = store)
        fun add(name: String) = model.addFiles {
            listOf(PickedFile(name, 1).also { it.content = { ByteArrayInputStream(ByteArray(1)) } })
        }
        fun files() = model.state.entries.filter { !it.isFolder }.associate { it.name to it.onPhone }
        login.stored = LoginState.LoggedIn
        model.start()
        model.createDrive()
        add("outside.txt")
        model.createFolder("Trip")
        val folder = model.state.entries.single { it.isFolder }.id
        model.open(folder)
        add("a.txt")

        model.keepFolderOffline(folder, true)
        assertEquals(mapOf("outside.txt" to false, "a.txt" to true), files())
        add("b.txt")
        model.refreshDrive()
        assertEquals(mapOf("outside.txt" to false, "a.txt" to true, "b.txt" to true), files())

        model.keepFolderOffline(folder, false)
        assertEquals(mapOf("outside.txt" to false, "a.txt" to false, "b.txt" to false), files())
        assertEquals(emptySet<Int>(), held)
    }

    @Test
    fun aSignInAfterTelegramEndedTheSessionLeavesNothingOfTheAccountBefore() {
        var copies = 1
        val store = object : KeptFiles {
            override fun has(drive: String, file: Entry) = false
            override suspend fun keep(drive: String, file: Entry) = Unit
            override fun drop(drive: String, file: Entry) = Unit
            override fun clear() {
                copies = 0
            }
        }
        val marks = MemoryMarks().apply {
            downloads = listOf(savedLine(Download(1, "private.pdf", 5, "content://saved/1", 5, DownloadStatus.Done)))
            kept = listOf("d/1")
            left = listOf("d/2")
        }
        val model = AppModel(
            repository = repository, executor = OpenDriveExecutor(), login = login, marks = marks, kept = store,
        )
        var shares = 1
        model.onSignOut = { shares = 0 }
        // Telegram no longer knows this phone: the sign-in screen, with no one having signed out.
        model.start()

        model.sendCode("11987654321", "55")

        assertEquals(emptyList<Download>(), model.state.downloads)
        assertEquals(emptyList<String>(), marks.downloads + marks.kept + marks.left)
        assertEquals(0 to 0, copies to shares)
    }

    @Test
    fun theSettingsShowTheAccountThatSignedInUntilItSignsOut() {
        onTheDrive()

        assertEquals(Account("Ana Souza", "+5511••••4321"), state.account)
        model.askSignOut()
        model.signOut()
        assertEquals(null, state.account)
    }

    @Test
    fun theSignInCodeCanBeAskedForAgain() {
        model.start()
        model.sendCode("11987654321", "+55")
        login.delivery = CodeDelivery.EMAIL

        model.resendCode()

        assertEquals("resend", login.calls.last())
        assertEquals(CodeDelivery.EMAIL, state.codeDelivery)
    }

    @Test
    fun aCodeSentAgainIsConfirmedAndCannotBeAskedForAgainAtOnce() {
        model.start()
        model.sendCode("11987654321", "+55")

        model.resendCode()
        model.resendCode()

        assertEquals(1, login.calls.count { it == "resend" })
        assertEquals(true, state.codeResent)
        repeat(RESEND_SECONDS) { model.tick() }
        model.resendCode()
        assertEquals(2, login.calls.count { it == "resend" })
    }

    @Test
    fun aFileMovesIntoAFolder() {
        onTheDrive()
        model.createFolder("Fotos")
        val folder = drive.nodes.values.single { it.name == "Fotos" }.id
        drive.createFile(1uL, "a.jpg")
        model.refreshDrive()
        val file = state.entries.single { it.name == "a.jpg" }.id

        model.move(file, folder.toInt())

        assertEquals(folder, drive.nodes.getValue(file.toULong()).parent)
        assertEquals(folder.toInt(), state.entries.single { it.id == file }.parent)
    }

    @Test
    fun aFolderIsNotMovedIntoItself() {
        onTheDrive()
        model.createFolder("Fotos")
        val folder = state.entries.single().id
        model.open(folder)
        model.createFolder("2026")
        val inside = state.entries.single { it.name == "2026" }.id

        model.move(folder, inside)
        model.move(folder, folder)

        assertEquals(1uL, drive.nodes.getValue(folder.toULong()).parent)
    }

    @Test
    fun aRestoredFileLeavesTheRecycleBinForTheDrive() {
        withADeletedFile()

        model.restoreTrashed(50)

        assertEquals(emptyList<Trashed>(), state.trash)
        assertEquals(listOf("old.txt"), names())
    }

    @Test
    fun theRecycleBinIsEmptiedOnlyAfterTheQuestion() {
        withADeletedFile()

        model.askEmptyTrash()
        assertEquals(true, state.emptyingTrash)
        model.keepTrash()
        assertEquals(1, drive.binned.size)
        model.askEmptyTrash()
        model.emptyTrash()

        assertEquals(0, drive.binned.size)
        assertEquals(false, state.emptyingTrash)
        assertEquals(emptyList<Trashed>(), state.trash)
    }

    @Test
    fun aNumberTypedWithItsCountryCodeIsSentAsTyped() {
        model.start()
        model.sendCode("+49 30 1234567", "+55")
        model.back()
        model.sendCode("00 81 90 1234 5678", "+55")

        assertEquals(listOf("code to +49301234567", "code to +819012345678"), login.calls)
    }

    @Test
    fun aCodeSentByEmailIsNotSaidToBeOnThePhone() {
        login.delivery = CodeDelivery.EMAIL_SETUP
        model.start()
        model.sendCode("11 91234-5678", "+55")
        assertEquals(Screen.Code, state.screen)
        assertEquals(CodeDelivery.EMAIL_SETUP, state.codeDelivery)

        login.delivery = CodeDelivery.PHONE
        model.usePhone()
        model.sendCode("11 91234-5678", "+55")
        assertEquals(CodeDelivery.PHONE, state.codeDelivery)
    }

    @Test
    fun aPhoneCodeAndPasswordSignInWithTelegram() {
        model.start()
        assertEquals(Screen.Phone, state.screen)
        assertEquals(false, state.demo)

        model.sendCode("11 91234-5678", "+55")
        assertEquals(Screen.Code, state.screen)
        assertEquals(listOf("code to +5511912345678"), login.calls)

        model.submitCode("11111")
        assertEquals(SignInError.CodeWrong, state.error)
        model.submitCode("24680")
        assertEquals(Screen.Password, state.screen)
        assertEquals("a hint", state.passwordHint)

        model.submitPassword("secret")
        assertEquals(Screen.Drives, state.screen)
        assertEquals(emptyList<Drive>(), state.drives)
    }

    @Test
    fun aStoredSessionGoesStraightToTheDrivesAndANewDriveOpensEmpty() {
        onTheDrive()

        assertEquals(Screen.Main, state.screen)
        assertEquals("TeleFS", state.drive?.name)
        assertEquals(emptyList<String>(), names())
    }

    @Test
    fun foldersAreMadeRenamedAndDeletedOnTheDrive() {
        onTheDrive()

        model.createFolder("Fotos")
        model.createFolder("Fotos")
        assertEquals(setOf("Fotos", "Fotos (2)"), names().toSet())

        val first = state.entries.first { it.name == "Fotos" }.id
        model.rename(first, "Viagem")
        assertEquals("Viagem", drive.nodes.getValue(first.toULong()).name)
        assertEquals(setOf("Viagem", "Fotos (2)"), names().toSet())

        model.open(first)
        model.deleteFolder()
    }

    private fun nodeNamed(name: String) = drive.nodes.values.single { it.name == name }

    @Test
    fun archivingOnARealDriveMovesTheFolderAndHidesIt() {
        drive.mkdir(1uL, "A")
        onTheDrive()

        model.archive(setOf(state.entries.single { it.name == "A" }.id))

        assertEquals(emptyList<String>(), names())
        assertEquals(nodeNamed(".Archive").id, nodeNamed("A").parent)
    }

    @Test
    fun aDriveThatOnlyReadsHereArchivesNothing() {
        drive.mkdir(1uL, "A")
        registry.synced = SyncState.READ_ONLY
        onTheDrive()

        model.archive(setOf(state.entries.single { it.name == "A" }.id))

        assertEquals(listOf("A"), drive.nodes.values.map { it.name })
    }

    @Test
    fun aFolderAFileIsStillBeingSentIntoSurvivesTheMergeIntoTheArchive() {
        val archive = drive.mkdir(1uL, ".Archive").id
        drive.mkdir(archive, ".telefs-archive")
        val there = drive.mkdir(archive, "A").id
        val folder = drive.mkdir(1uL, "A").id
        val inner = drive.mkdir(folder, "inner").id
        val sends = FakeSends()
        sends.kept = listOf(SavedSend("new", folder.toInt(), "big.mp4", 1, "src", stopped = true))
        val sending = AppModel(repository = repository, executor = OpenDriveExecutor(), login = login, sends = sends)
        login.stored = LoginState.LoggedIn
        sending.start()
        sending.createDrive()

        sending.archive(setOf(folder.toInt()))

        assertEquals(there, drive.nodes.getValue(inner).parent)
        assertEquals(1uL, drive.nodes.getValue(folder).parent)
    }

    @Test
    fun theDriveIsSyncedWhenOpenedAndAfterEachChange() {
        onTheDrive()
        assertEquals(1, registry.syncs)

        model.createFolder("Fotos")

        assertEquals(2, registry.syncs)
        assertEquals(false, state.readOnly)
    }

    @Test
    fun aDriveThePcPublishesWithoutSyncIsShownAsReadOnly() {
        registry.synced = SyncState.READ_ONLY
        onTheDrive()

        assertEquals(true, state.readOnly)
    }

    @Test
    fun aDriveSavedByANewerTeleFsSaysSoAndStaysOpen() {
        registry.syncFails = "unsupported_schema"
        onTheDrive()

        assertEquals(Screen.Main, state.screen)
        assertEquals(true, state.newerDrive)
        // What is made meanwhile is on the phone, and the line stays.
        model.createFolder("Fotos")
        assertEquals(setOf("Fotos"), names().toSet())
        assertEquals(true, state.newerDrive)

        // Out of reach says nothing new about the list.
        registry.syncFails = "network_transient"
        model.createFolder("Notas")
        assertEquals(true, state.newerDrive)

        registry.syncFails = null
        model.createFolder("Fim")
        assertEquals(false, state.newerDrive)
    }

    @Test
    fun sendingStartsAgainOnceASyncReadsTheNewerList() {
        val executor = OpenDriveExecutor().apply { this.drive = BridgeUploadExecutor(this@RealAccountTest.drive) }
        val model = AppModel(repository = repository, executor = executor, login = login)
        var started = 0
        model.onUploadAction = { started++ }
        registry.syncFails = "unsupported_schema"
        login.stored = LoginState.LoggedIn
        model.start()
        model.createDrive()
        // Queued, and left by the service while the drive is held.
        drive.queued = listOf(Queued(1uL, ByteArray(16), "a", 1uL, 0uL, UploadState.QUEUED))
        model.createFolder("Fotos")
        assertEquals(0, started)

        registry.syncFails = null
        model.createFolder("Fim")
        assertEquals(1, started)
    }

    @Test
    fun aDriveThatCannotBeRestoredFromANewerListSaysToUpdate() {
        login.stored = LoginState.LoggedIn
        registry.records += DriveRecord("a", "a", 1L, 2L, false)
        registry.opening = { throw BridgeException.Failed("unsupported_schema", null) }
        model.start()
        model.openDrive(state.drives.single().id)

        assertEquals(Screen.Drives, state.screen)
        assertEquals(DriveNote.Newer, state.driveNote)
    }

    /** An encrypted drive, and the app as a new process finds it. */
    private fun restarted(): AppModel {
        login.stored = LoginState.LoggedIn
        val again = AppModel(repository = BridgeRepository(registry, NoKeys, passwords), login = login)
        again.start()
        again.openDrive(again.state.drives.single().id)
        return again
    }

    private fun unlockedOnce() {
        registry.records += DriveRecord("secret", "Cofre", 1L, 2L, true)
        restarted().unlockDrive("segredo")
    }

    @Test
    fun theDrivePasswordIsAskedAgainAfterARestart() {
        unlockedOnce()

        assertEquals(Screen.DrivePassword, restarted().state.screen)
        assertEquals(emptyMap<String, ByteArray>(), secrets.entries)
    }

    @Test
    fun withTheQuestionOffADriveOpensAloneAfterARestart() {
        model.setAskPassword(false)
        unlockedOnce()

        assertEquals(Screen.Main, restarted().state.screen)
        assertEquals(listOf("segredo", "segredo"), registry.passwords)
    }

    @Test
    fun turningTheQuestionOnOrSigningOutForgetsThePassword() {
        model.setAskPassword(false)
        unlockedOnce()
        model.setAskPassword(true)
        assertEquals(emptyMap<String, ByteArray>(), secrets.entries)

        model.setAskPassword(false)
        restarted().apply { unlockDrive("segredo") }.signOut()
        assertEquals(emptyMap<String, ByteArray>(), secrets.entries)
    }

    @Test
    fun aRememberedPasswordThatNoLongerOpensIsAskedAgain() {
        model.setAskPassword(false)
        unlockedOnce()
        secrets.entries.keys.single().let { secrets.entries[it] = "old".toByteArray() }

        assertEquals(Screen.DrivePassword, restarted().state.screen)
        assertEquals(emptyMap<String, ByteArray>(), secrets.entries)
    }

    private var hidden = false
    private val documents = DriveDocuments(registry, NoKeys, passwords) { hidden }

    @Test
    fun otherAppsListAndOpenWhatIsOnTheDrive() {
        onTheDrive()
        val folder = drive.mkdir(1uL, "Fotos")
        val file = drive.createFile(folder.id, "a.jpg").stat()

        val root = documents.roots().single()
        assertEquals("new/1", root.id)
        assertEquals("TeleFS", documents.document(root.id).name)
        val listed = documents.children(root.id).single()
        assertEquals("Fotos" to true, listed.name to listed.folder)
        assertEquals("a.jpg", documents.children(listed.id).single().name)
        assertEquals(true, documents.isChild(listed.id, "new/${file.id}"))
        assertEquals(false, documents.isChild("new/${file.id}", listed.id))
        assertEquals("a.jpg", documents.open("new/${file.id}").stat().name)
    }

    @Test
    fun aHiddenOrSignedOutDriveCannotBeListedOrOpened() {
        onTheDrive()
        val id = "new/${drive.createFile(1uL, "a.jpg").stat().id}"
        assertEquals(1, documents.roots().size)

        hidden = true
        assertEquals(emptyList<Document>(), documents.roots())
        assertThrows(java.io.FileNotFoundException::class.java) { documents.open(id) }
        assertThrows(java.io.FileNotFoundException::class.java) { documents.children("new/1") }

        hidden = false
        model.signOut()
        assertThrows(java.io.FileNotFoundException::class.java) { documents.open(id) }
    }

    @Test
    fun onlyAFileThatDoesNotFitComfortablyIsSentInParts() {
        val model = AppModel(repository = repository, executor = OpenDriveExecutor(), login = login, room = { 100 })
        login.stored = LoginState.LoggedIn
        model.start()
        model.createDrive()
        fun picked(name: String, size: Long) = PickedFile(name, size).also {
            it.content = { ByteArrayInputStream(ByteArray(1)) }
            it.descriptor = { 7 }
        }

        model.addFiles { listOf(picked("small", 50), picked("large", 51)) }

        assertEquals(listOf("small"), drive.files.map { it.stat().name })
        assertEquals(listOf(LocalFile.Descriptor(7) to "large"), drive.sent)
    }

    private val sends = FakeSends()
    private val backups = FakeBackups()
    private val phone = FakePhone()

    private fun backingUp(): AppModel {
        val model = AppModel(
            repository = repository,
            executor = OpenDriveExecutor(),
            login = login,
            backups = backups,
            phone = phone,
        )
        login.stored = LoginState.LoggedIn
        model.start()
        model.createDrive()
        return model
    }

    /** Says whether the running code is on the copying dispatcher or on the main one. */
    private class Mark(private val io: Boolean) : CoroutineDispatcher() {
        override fun dispatch(context: CoroutineContext, block: Runnable) {
            val before = onIo
            onIo = io
            try {
                block.run()
            } finally {
                onIo = before
            }
        }

        companion object {
            var onIo = false
        }
    }

    /** Where each change to the list of sends in parts was made. */
    private fun sendsTheThreadOfAPartSend(backup: Boolean): List<Boolean> {
        val saved = mutableListOf<Boolean>()
        val watched = object : SendStore by sends {
            override fun save(all: List<SavedSend>) {
                saved += Mark.onIo
                sends.save(all)
            }
        }
        val model = AppModel(
            repository = repository,
            executor = OpenDriveExecutor(),
            login = login,
            room = { 0 },
            sends = watched,
            backups = backups,
            phone = phone,
            scope = CoroutineScope(Mark(false)),
            copies = Mark(true),
        )
        login.stored = LoginState.LoggedIn
        model.start()
        model.createDrive()
        if (backup) {
            backups.folders = listOf(BackupFolder(repository.openDrive!!, "content://camera", "Camera"))
            model.backUp()
        } else {
            model.addFiles {
                listOf(
                    PickedFile("big", 100).also {
                        it.content = { ByteArrayInputStream(ByteArray(1)) }
                        it.descriptor = { 7 }
                        it.source = "content://big"
                    },
                )
            }
        }
        return saved
    }

    @Test
    fun aPickedFileSentInPartsIsListedOnTheMainDispatcher() {
        val saved = sendsTheThreadOfAPartSend(backup = false)

        assertEquals(true, saved.isNotEmpty())
        assertEquals(false, true in saved)
    }

    @Test
    fun aBackedUpFileSentInPartsIsListedOnTheMainDispatcher() {
        val saved = sendsTheThreadOfAPartSend(backup = true)

        assertEquals(true, saved.isNotEmpty())
        assertEquals(false, true in saved)
    }

    @Test
    fun choosingAFolderBacksItUpAtOnceAndRemovingItStops() {
        val model = backingUp()

        model.addBackupFolder("content://camera", "Camera")
        model.addBackupFolder("content://camera", "Camera")

        assertEquals(listOf("Camera"), model.state.backupFolders.map { it.name })
        assertEquals(listOf("a.jpg"), drive.files.map { it.stat().name })

        model.removeBackupFolder("content://camera")

        assertEquals(emptyList<BackupFolder>(), model.state.backupFolders)
        assertEquals(emptyList<BackupFolder>(), backups.folders)
    }

    @Test
    fun removingAFolderStopsItsRunningBackup() {
        val model = backingUp()
        phone.names = listOf("a.jpg", "b.jpg")
        phone.opened = { model.removeBackupFolder("content://camera") }

        model.addBackupFolder("content://camera", "Camera")

        assertEquals(listOf("a.jpg"), drive.files.map { it.stat().name })
    }

    @Test
    fun aFolderAddedDuringABackupIsIncludedInIt() {
        val model = backingUp()
        phone.opened = {
            phone.opened = {}
            model.addBackupFolder("content://music", "Music")
        }

        model.addBackupFolder("content://camera", "Camera")

        assertEquals(2, phone.looked)
        assertEquals(listOf("a.jpg", "a.jpg"), drive.files.map { it.stat().name })
    }

    @Test
    fun aFolderThatCannotBeReadIsSaidSoAndChoosingItAgainBacksItUp() {
        val model = backingUp()
        phone.gone = true

        model.addBackupFolder("content://camera", "Camera")

        assertEquals(setOf("content://camera"), model.state.backupUnreadable)

        phone.gone = false
        model.addBackupFolder("content://camera", "Camera")

        assertEquals(emptySet<String>(), model.state.backupUnreadable)
        assertEquals(listOf("a.jpg"), drive.files.map { it.stat().name })
    }

    @Test
    fun backupIsOffUntilAFolderIsChosen() {
        backingUp().backUp()

        assertEquals(0, phone.looked)
        assertEquals(emptyList<String>(), drive.files.map { it.stat().name })
    }

    @Test
    fun aChosenFolderIsBackedUpToItsOwnDriveOnly() {
        val model = backingUp()
        backups.folders = listOf(BackupFolder("another drive", "content://camera", "Camera"))
        model.backUp()
        assertEquals(0, phone.looked)

        backups.folders = listOf(BackupFolder(repository.openDrive!!, "content://camera", "Camera"))
        model.backUp()

        assertEquals(listOf("a.jpg"), drive.files.map { it.stat().name })
        assertEquals(listOf("Backup", "Camera"), model.state.entries.filter { it.isFolder }.map { it.name })
    }

    private fun withSends() =
        AppModel(repository = repository, executor = OpenDriveExecutor(), login = login, room = { 0 }, sends = sends)

    private fun AppModel.sendsTheLargeFile() {
        login.stored = LoginState.LoggedIn
        start()
        createDrive()
        addFiles {
            listOf(
                PickedFile("big", 100).also {
                    it.content = { ByteArrayInputStream(ByteArray(1)) }
                    it.descriptor = { 7 }
                    it.source = "content://big"
                },
            )
        }
    }

    @Test
    fun aSendInPartsShowsItsProgressAndCanBeCancelled() {
        val held = CompletableDeferred<Unit>()
        drive.importing = { progress ->
            progress.onProgress(40uL, 100uL)
            held.await()
        }
        val model = withSends()
        model.sendsTheLargeFile()

        val upload = model.state.uploads.single()
        assertEquals(40L to UploadStatus.Uploading, upload.sent to upload.status)

        model.askCancel(upload.id)
        model.confirmCancel()
        held.completeExceptionally(BridgeException.Failed("cancelled", null))

        assertEquals(emptyList<Upload>(), model.state.uploads)
        assertEquals(emptyList<SavedSend>(), sends.kept)
    }

    @Test
    fun aPausedSendStaysPausedUntilItIsResumed() {
        val held = CompletableDeferred<Unit>()
        drive.importing = { held.await() }
        val model = withSends()
        model.sendsTheLargeFile()

        model.togglePause(model.state.uploads.single().id)
        held.completeExceptionally(BridgeException.Failed("cancelled", null))
        assertEquals(UploadStatus.Paused, model.state.uploads.single().status)

        // The app starts again: nothing resumes by itself.
        drive.importing = {}
        val again = withSends()
        again.start()
        again.openDrive(again.state.drives.single().id)
        val upload = again.state.uploads.single()
        assertEquals(UploadStatus.Paused, upload.status)
        assertEquals(emptyList<String>(), sends.opened)

        again.togglePause(upload.id)

        assertEquals(listOf("content://big"), sends.opened)
        assertEquals(emptyList<Upload>(), again.state.uploads)
        assertEquals(emptyList<String>(), drive.discarded)
    }

    @Test
    fun aSendThatStoppedIsKeptToBeTriedAgain() {
        drive.importing = { throw BridgeException.Failed("offline", null) }
        withSends().sendsTheLargeFile()

        // The app starts again.
        val again = withSends()
        again.start()
        again.openDrive(again.state.drives.single().id)
        val upload = again.state.uploads.single()
        assertEquals(UploadStatus.Failed, upload.status)

        drive.importing = {}
        again.retryUpload(upload.id)

        assertEquals(listOf("content://big"), sends.opened)
        assertEquals(emptyList<Upload>(), again.state.uploads)
        assertEquals(emptyList<SavedSend>(), sends.kept)
    }

    @Test
    fun aSendCutOffWithTheProcessGoesOnWhenTheAppIsReopened() {
        // Never answers: the process dies in the middle of it.
        drive.importing = { CompletableDeferred<Unit>().await() }
        withSends().sendsTheLargeFile()

        drive.importing = {}
        val again = withSends()
        again.start()
        again.openDrive(again.state.drives.single().id)

        assertEquals(listOf("content://big"), sends.opened)
        assertEquals(emptyList<Upload>(), again.state.uploads)
        assertEquals(emptyList<SavedSend>(), sends.kept)
    }

    @Test
    fun aCutOffSendWaitsWhileThePhoneMayNotSend() {
        drive.importing = { CompletableDeferred<Unit>().await() }
        withSends().sendsTheLargeFile()

        val again = AppModel(
            repository = repository, executor = OpenDriveExecutor(), login = login,
            room = { 0 }, sends = sends, maySend = { false },
        )
        again.start()
        again.openDrive(again.state.drives.single().id)

        assertEquals(emptyList<String>(), sends.opened)
        assertEquals(UploadStatus.Failed, again.state.uploads.single().status)
    }

    private var allowed = true

    private fun withRules() = AppModel(
        repository = repository, executor = OpenDriveExecutor(), login = login,
        room = { 0 }, sends = sends, maySend = { allowed },
    )

    @Test
    fun aPickedFileSentInPartsWaitsWhileThePhoneMayNotSend() {
        allowed = false
        val model = withRules()
        model.sendsTheLargeFile()

        assertEquals(emptyList<String>(), sends.opened.toList())
        assertEquals(emptyList<Pair<LocalFile, String>>(), drive.sent.toList())
        assertEquals(UploadStatus.Queued, model.state.uploads.single().status)

        allowed = true
        model.tick()

        assertEquals(listOf("big"), drive.sent.map { it.second })
        assertEquals(emptyList<SavedSend>(), sends.kept)
    }

    @Test
    fun aSendInPartsStopsWhenThePhoneMayNoLongerSendAndGoesOnLater() {
        val held = CompletableDeferred<Unit>()
        drive.importing = { held.await() }
        val model = withRules()
        model.sendsTheLargeFile()

        allowed = false
        model.tick()
        held.completeExceptionally(BridgeException.Failed("cancelled", null))

        assertEquals(UploadStatus.Queued, model.state.uploads.single().status)
        assertEquals(false, sends.kept.single().stopped)

        drive.importing = {}
        allowed = true
        model.tick()

        assertEquals(2, drive.sent.size)
        assertEquals(emptyList<SavedSend>(), sends.kept)
    }

    private fun secondDrive() = DriveRecord("other", "Other", 3L, 4L, false).also { registry.records += it }

    @Test
    fun deletingSeveralFilesStaysOnTheirDriveAfterASwitch() {
        onTheDrive()
        val mine = listOf("a.txt", "b.txt").map { drive.createFile(1uL, it).stat().id }
        model.refreshDrive()
        mine.forEach { model.toggleSelect(it.toInt()) }
        // The other drive numbers its files the same way.
        val other = FakeDrive()
        listOf("theirs-a.txt", "theirs-b.txt").forEach { other.createFile(1uL, it) }
        secondDrive()
        drive.deleting = {
            drive.deleting = {}
            registry.current = other
            // As an open on another thread does: not queued behind the deletes.
            repository.open(repository.drives.last(), null)
        }

        model.deleteSelected()

        assertEquals(emptyList<ULong>(), other.deleted)
        assertEquals(mine.toSet(), drive.deleted.toSet())
    }

    @Test
    fun aSendResumedAsTheDriveChangesDoesNotGoToTheOtherDrive() {
        val held = CompletableDeferred<Unit>()
        drive.importing = { held.await() }
        val model = withSends()
        model.sendsTheLargeFile()
        val id = model.state.uploads.single().id
        // Paused and resumed while the part on the wire is still going.
        model.togglePause(id)
        model.togglePause(id)

        secondDrive()
        repository.open(repository.drives.last(), null)
        drive.importing = {}
        held.completeExceptionally(BridgeException.Failed("cancelled", null))

        assertEquals(1, drive.sent.size)
        assertEquals("new" to false, sends.kept.single().let { it.drive to it.stopped })
    }

    @Test
    fun aBatchKeepsItsDriveWhenAnotherIsOpenedMeanwhile() {
        drive.importing = { CompletableDeferred<Unit>().await() }
        val model =
            AppModel(repository = repository, executor = OpenDriveExecutor(), login = login, room = { 10 }, sends = sends)
        login.stored = LoginState.LoggedIn
        model.start()
        model.createDrive()
        secondDrive()

        model.addFiles {
            listOf(
                PickedFile("small", 1).also {
                    it.content = {
                        repository.open(repository.drives.last(), null)
                        ByteArrayInputStream(ByteArray(1))
                    }
                },
                PickedFile("big", 100).also {
                    it.content = { ByteArrayInputStream(ByteArray(1)) }
                    it.descriptor = { 7 }
                    it.source = "content://big"
                },
            )
        }

        assertEquals("new", sends.kept.single().drive)
    }

    @Test
    fun addingFilesResumesThousandsOfPausedUploadsInOneCall() {
        onTheDrive()
        sends.resumeOnAdd = true
        drive.queued = List(3) {
            Queued(it.toULong() + 100uL, ByteArray(16), "p$it", 10uL, 0uL, UploadState.PAUSED)
        }
        val executor = OpenDriveExecutor().also { it.drive = BridgeUploadExecutor(drive) }
        val model =
            AppModel(repository = repository, executor = executor, login = login, room = { 100 }, sends = sends)
        model.start()
        model.openDrive(model.state.drives.single().id)

        model.addFiles { listOf(PickedFile("a", 1).also { it.content = { ByteArrayInputStream(ByteArray(1)) } }) }

        assertEquals(1 to 0, drive.resumedAll to drive.resumedOne)
    }

    @Test
    fun aPickedFileThatDoesNotOpenDoesNotHoldBackTheNext() {
        onTheDrive()

        model.addFiles {
            listOf(
                PickedFile("gone", 1).also { it.content = { throw java.io.IOException("gone") } },
                PickedFile("here", 1).also { it.content = { ByteArrayInputStream(ByteArray(1)) } },
            )
        }

        assertEquals(listOf("here"), model.state.entries.map { it.name })
        assertEquals(true, state.catalogError)
    }

    @Test
    fun removingAStoppedSendRemovesWhatItSent() {
        drive.importing = { throw BridgeException.Failed("offline", null) }
        val model = withSends()
        model.sendsTheLargeFile()

        model.removeUpload(model.state.uploads.single().id)

        assertEquals(listOf("big"), drive.discarded)
        assertEquals(emptyList<SavedSend>(), sends.kept)
    }

    @Test
    fun aPickedFileIsCopiedOntoTheDrive() {
        onTheDrive()
        val bytes = ByteArray((2 shl 20) + 3) { it.toByte() }
        val picked = PickedFile("a.mp4", bytes.size.toLong())
        picked.content = { ByteArrayInputStream(bytes) }

        model.addFiles { listOf(picked) }

        val file = drive.files.single()
        assertArrayEquals(bytes, file.written)
        assertEquals(true, file.complete)
        assertEquals(listOf("a.mp4"), names())
    }

    @Test
    fun aFileThatStopsHalfwayIsNotLeftOnTheDrive() {
        onTheDrive()
        val broken = PickedFile("b.mp4", 10)
        broken.content = { throw java.io.IOException("gone") }
        model.addFiles { listOf(broken) }
        runBlocking {
            val source = object : java.io.InputStream() {
                override fun read() = throw java.io.IOException("gone")
            }
            runCatching { repository.add(null, "c.mp4", source) }
        }

        assertEquals(emptyList<String>(), drive.nodes.values.map { it.name })
    }

    @Test
    fun onlyTheDemonstrationSaysSigningOutLosesUploads() {
        val queued = listOf(Upload(1, "a", null, 10, 0))
        assertEquals(1, AppState(demo = true, uploads = queued).lostBySigningOut)
        assertEquals(0, AppState(uploads = queued).lostBySigningOut)
    }

    @Test
    fun aCopyThatFailsAfterAnotherDriveIsOpenedCleansUpItsOwn() {
        onTheDrive()
        val other = FakeDrive()
        val theirs = other.mkdir(1uL, "keep")
        val source = object : java.io.InputStream() {
            override fun read() = -1

            override fun read(buffer: ByteArray): Int {
                registry.current = other
                repository.open(state.drives.first(), null)
                throw java.io.IOException("gone")
            }
        }

        runBlocking { runCatching { repository.add(null, "a.mp4", source) } }

        assertEquals(mapOf(theirs.id to theirs), other.nodes)
        assertEquals(emptyList<String>(), drive.nodes.values.map { it.name })
    }

    @Test
    fun anUploadThatWasInterruptedIsKeptOrDiscardedOnlyWhenAsked() {
        val executor = OpenDriveExecutor().also { it.drive = BridgeUploadExecutor(drive) }
        val model = AppModel(repository = repository, executor = executor, login = login)
        login.stored = LoginState.LoggedIn
        drive.queued = listOf(Queued(7uL, ByteArray(16), "a.mp4", 10uL, 0uL, UploadState.UNVERIFIED))
        model.start()
        model.createDrive()
        val upload = model.state.uploads.single()
        assertEquals(true, upload.unverified)

        model.retryUpload(upload.id)
        model.removeUpload(upload.id)
        assertEquals(emptyList<Pair<ULong, Boolean>>(), drive.resolved)

        model.resolveUpload(upload.id, keep = true)
        model.resolveUpload(upload.id, keep = false)
        assertEquals(listOf(7uL to true, 7uL to false), drive.resolved)
    }

    @Test
    fun theNextAccountDoesNotSeeThePreviousDrives() {
        onTheDrive()
        model.signOut()
        assertEquals(emptyList<DriveRecord>(), registry.records)

        // Nor after Telegram ended the session by itself.
        registry.records += DriveRecord("old", "Theirs", 9L, 9L, false)
        login.stored = LoginState.LoggedOut
        model.sendCode("11 91234-5678", "+55")

        assertEquals(emptyList<DriveRecord>(), registry.records)
    }

    @Test
    fun signingOutEndsTheSessionAndCancelsNoUpload() {
        onTheDrive()

        model.signOut()

        assertEquals(Screen.Phone, state.screen)
        assertEquals(listOf("log out"), login.calls)
    }
}
