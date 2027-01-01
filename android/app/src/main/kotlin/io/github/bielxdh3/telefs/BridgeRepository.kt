package io.github.bielxdh3.telefs

import android.os.ParcelFileDescriptor
import java.util.concurrent.atomic.AtomicInteger
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.io.InputStream
import java.time.Instant
import java.time.ZoneId
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.runBlocking
import uniffi.telefs_android_bridge.BridgeException
import uniffi.telefs_android_bridge.Cancellation
import uniffi.telefs_android_bridge.Drive as RemoteDrive
import uniffi.telefs_android_bridge.DriveKeyStore
import uniffi.telefs_android_bridge.DriveLeftovers
import uniffi.telefs_android_bridge.DriveRecord
import uniffi.telefs_android_bridge.DriveRegistry
import uniffi.telefs_android_bridge.Node
import uniffi.telefs_android_bridge.AndroidSecretStore
import uniffi.telefs_android_bridge.LocalFile
import uniffi.telefs_android_bridge.NodeKind
import uniffi.telefs_android_bridge.StoreException
import uniffi.telefs_android_bridge.SyncState
import uniffi.telefs_android_bridge.TransferProgress
import uniffi.telefs_android_bridge.VersionItem
import uniffi.telefs_android_bridge.VersionSettings
import uniffi.telefs_android_bridge.setSpeedLimits as limitSpeed

/** The id of a drive's top folder. */
private const val ROOT = 1uL
private const val PAGE = 500u
/** The most one read or write of the bridge takes. */
private const val CHUNK = 1 shl 20

/** The name a drive made on the phone gets. */
const val NEW_DRIVE_NAME = "TeleFS"

private const val TRASH_FOLDER = ".Trash"

/** The codes a set-up answers with before it publishes, or when the channel did not take it. */
private val NOTHING_PUBLISHED = setOf("bad_password", "read_only", "key_unavailable", "wrong_state")

/**
 * The drives of the signed-in account, over the bridge. Every call blocks, and most reach Telegram:
 * not for the main thread. [onOpen] gets each drive as it becomes the open one.
 */
class BridgeRepository(
    private val registry: DriveRegistry,
    private val keys: DriveKeyStore,
    private val passwords: RememberedPasswords? = null,
    /** Whether the recycle bin's folder shows among the files; the bin itself is there either way. */
    private val showsTrashFolder: () -> Boolean = { true },
    private val kept: KeptStore? = null,
    private val halfCopies: HalfCopies = NoHalfCopies,
    /** What a trusted phone keeps to set a new password; null offers no recovery. */
    private val recoverySecrets: AndroidSecretStore? = null,
    private val cancellations: () -> Cancellation = { Cancellation() },
    override val proxies: ProxyAccess = NoProxy,
    private val onOpen: (RemoteDrive?) -> Unit = {},
) : Repository {
    private var open: RemoteDrive? = null
    private var openId: String? = null

    /** Counts the opens asked for: a slow one that a newer one passed is dropped. */
    private val asked = AtomicInteger()

    /**
     * A drive's place in the list names it. Removing one moves the later ones up, so whatever was
     * read by place is read again.
     */
    private fun listed(index: Int, record: DriveRecord) = Drive(index + 1, record.name, record.encrypted)

    override val drives: List<Drive> get() = registry.drives().mapIndexed(::listed)

    private fun added(record: DriveRecord) = drives[registry.drives().indexOfFirst { it.id == record.id }]

    override fun discover() = Cancellation().use { registry.discover(it) }

    override fun driveShared(id: Int): Boolean =
        Cancellation().use { registry.shared(registry.drives()[id - 1].id, it) }

    override fun removeDrive(id: Int, forget: (String) -> Unit) = takeOff(id, forget, registry::removeFromPhone)

    override fun deleteDrive(id: Int, forget: (String) -> Unit) = takeOff(id, forget, registry::deleteEverywhere)

    private fun takeOff(id: Int, forget: (String) -> Unit, how: (String, DriveLeftovers, Cancellation) -> Unit) {
        val record = registry.drives()[id - 1].id
        Cancellation().use { how(record, leftovers(forget), it) }
        // Other apps list the drives: once more, now that it is off the list.
        onOpen(open)
    }

    override fun finishRemovals(forget: (String) -> Unit) = registry.finishRemovals(leftovers(forget))

    private fun leftovers(forget: (String) -> Unit) = object : DriveLeftovers {
        override fun remove(driveId: String) = try {
            // Closed first, with any opening of it still on its way.
            if (claim() == driveId) close()
            passwords?.remove(driveId)
            (keys as? DriveKeys)?.remove(driveId)
            // The drive's id is its channel's: added again, it must not find the phone still trusted.
            recoverySecrets?.remove(recoveryEntry(driveId))
            recoverySecrets?.remove(mark(driveId))
            forget(driveId)
        } catch (_: Exception) {
            // The bridge takes only its own error from a callback.
            throw StoreException.Failed()
        }
    }

    override fun adopt(channelId: Long): Drive = try {
        added(Cancellation().use { registry.adopt(channelId, it) })
    } catch (failure: BridgeException.Failed) {
        if (failure.code == "not_found") throw DriveNotReady()
        throw failure
    }

    override fun create(name: String): Drive = added(Cancellation().use { registry.create(name, it) })

    override suspend fun thumbnail(id: Int): ByteArray? {
        val file = drive().open(id.toULong())
        return try {
            // A small picture is read whole; of a large one only the start, where the camera puts its own thumbnail.
            val size = file.stat().size
            val wanted = if (size <= WHOLE_PICTURE) size.toInt() else PICTURE_START
            val out = java.io.ByteArrayOutputStream(wanted)
            Cancellation().use { cancel ->
                while (out.size() < wanted) {
                    val bytes = file.readAt(out.size().toULong(), (wanted - out.size()).toUInt(), cancel)
                    if (bytes.isEmpty()) break
                    out.write(bytes)
                }
            }
            file.closeFile()
            out.toByteArray()
        } finally {
            file.close()
        }
    }


    override fun renameDrive(id: Int, name: String) =
        Cancellation().use { registry.rename(registry.drives()[id - 1].id, name, it) }

    override fun encryptDrive(id: Int, password: String) {
        val record = registry.drives()[id - 1].id
        Cancellation().use { registry.enableEncryption(record, password, keys, it) }
        passwords?.put(record, password)
        // The volume was closed to take the key.
        if (openId == record) open(drives[id - 1], password)
    }

    override fun changePassword(id: Int, old: String, password: String) {
        val record = registry.drives()[id - 1].id
        Cancellation().use { registry.changePassword(record, old, password, keys, it) }
        passwords?.put(record, password)
    }

    override fun drivePasswordHint(id: Int): String? =
        Cancellation().use { registry.passwordHint(registry.drives()[id - 1].id, it) }

    override fun setPasswordHint(id: Int, password: String, hint: String) =
        Cancellation().use { registry.setPasswordHint(registry.drives()[id - 1].id, password, hint, keys, it) }

    override fun open(drive: Drive, password: String?) {
        val turn = asked.incrementAndGet()
        val id = registry.drives()[drive.id - 1].id
        val secret = password ?: passwords?.get(id)
        val opened = try {
            Cancellation().use {
                if (secret == null) registry.open(id, it) else registry.openEncrypted(id, secret, keys, it)
            }
        } catch (failure: BridgeException.Failed) {
            if (failure.code == "bad_password") passwords?.remove(id)
            throw failure
        }
        if (secret != null) passwords?.put(id, secret)
        synchronized(asked) {
            if (turn != asked.get()) return
            open = opened
            openId = id
            onOpen(opened)
        }
        // Outside the lock: it reads the queue, and claim() is asked on the main thread.
        halfCopies.remove(opened, id)
    }

    override fun claim(): String? = synchronized(asked) {
        asked.incrementAndGet()
        openId
    }

    private fun drive() = open ?: throw IOException("No drive is open")

    // Read together: an opening landing in between would leave one drive's volume under the other's name.
    override fun held(): Repository = synchronized(asked) {
        BridgeRepository(registry, keys, passwords, showsTrashFolder, kept, halfCopies, recoverySecrets).also {
            it.open = open
            it.openId = openId
        }
    }

    private fun children(id: ULong): List<Node> {
        val all = mutableListOf<Node>()
        do {
            val page = drive().listChildren(id, all.size.toUInt(), PAGE)
            all += page
        } while (page.size.toUInt() == PAGE)
        return all
    }

    /** The whole tree of the open drive. */
    override val entries: List<Entry>
        get() {
            val all = mutableListOf<Entry>()
            val folders = ArrayDeque(listOf(ROOT))
            while (folders.isNotEmpty()) {
                for (node in children(folders.removeFirst())) {
                    val folder = node.kind == NodeKind.FOLDER
                    if (folder && node.parent == ROOT && node.name == TRASH_FOLDER && !showsTrashFolder()) continue
                    if (folder) folders += node.id
                    val changed = Instant.ofEpochMilli(node.mtimeMs).atZone(ZoneId.systemDefault()).toLocalDate()
                    val parent = node.parent?.takeIf { it != ROOT }?.toInt()
                    all += Entry(node.id.toInt(), node.name, parent, folder, node.size.toLong(), changed, false, changedMs = node.mtimeMs)
                }
            }
            return all
        }

    private fun node(folder: Int?) = folder?.toULong() ?: ROOT

    override fun createFolder(parent: Int?, name: String) {
        drive().mkdir(node(parent), name)
    }

    override fun newFolder(parent: Int?, name: String) = drive().mkdir(node(parent), name).id.toInt()

    override fun archive(id: Int): Archive {
        val file = drive().open(id.toULong())
        val bytes = file.stat().size.toLong()
        val cancel = Cancellation()
        return object : Archive {
            override val size = bytes

            override fun read(offset: Long, length: Int) =
                runBlocking { file.readAt(offset.toULong(), minOf(length, CHUNK).toUInt(), cancel) }

            // It may be asked while the archive is being closed.
            override fun cancel() {
                runCatching { cancel.cancel() }
            }

            override fun close() {
                cancel.close()
                runCatching { file.closeFile() }
                file.close()
            }
        }
    }

    override fun rename(id: Int, name: String) {
        val node = drive().stat(id.toULong())
        drive().rename(node.id, node.parent ?: ROOT, name)
    }

    override fun move(id: Int, parent: Int?, name: String) {
        drive().rename(id.toULong(), node(parent), name)
    }

    override fun delete(id: Int) = drive().delete(id.toULong())

    override fun deleteFolder(id: Int) = Cancellation().use { drive().deleteTree(id.toULong(), it) }

    override fun trash() = drive().trash().map { Trashed(it.id.toInt(), it.path, it.size.toLong()) }

    override fun restore(id: Int) {
        drive().restore(id.toULong())
    }

    override fun emptyTrash() {
        drive().emptyTrash()
    }

    override fun destination(): Destination {
        val drive = drive()
        // Taken with the drive: one kept while another is opened still notes its own.
        val key = openId.orEmpty()
        return object : Destination {
            override suspend fun add(parent: Int?, name: String, source: InputStream) =
                copy(drive, key, parent, name, source)

            override suspend fun send(
                parent: Int?,
                name: String,
                descriptor: Int,
                cancel: Cancellation,
                progress: (Long) -> Unit,
            ) {
                val report = object : TransferProgress {
                    override fun onProgress(done: ULong, total: ULong) = progress(done.toLong())
                }
                drive.importFile(LocalFile.Descriptor(descriptor), node(parent), name, report, cancel)
            }
        }
    }

    /** Copies [source] onto [drive], which keeps it on the phone and queues it for upload. */
    private suspend fun copy(drive: RemoteDrive, key: String, parent: Int?, name: String, source: InputStream) {
        val file = drive.createFile(node(parent), name)
        var complete = false
        var noted: String? = null
        try {
            noted = drive.uid(file.stat().id).also { halfCopies.begin(key, it) }
            Cancellation().use { cancel ->
                val buffer = ByteArray(CHUNK)
                var offset = 0uL
                while (true) {
                    val read = source.read(buffer)
                    if (read < 0) break
                    file.writeAt(offset, buffer.copyOf(read), cancel)
                    offset += read.toULong()
                }
            }
            // Forgotten before it is closed: closing does not write it through, so after a power loss
            // a whole file is doubted too, and a note left on it would have it removed.
            noted?.let { halfCopies.end(key, it) }
            file.closeFile()
            complete = true
        } finally {
            // Half a copy is not the file the user picked. Not closed first: that would queue it as whole.
            if (!complete) {
                val removed = runCatching { drive.purge(file.stat().id) }.isSuccess
                // Not removed: it stays noted, for the next opening.
                noted?.let { if (removed) halfCopies.end(key, it) else halfCopies.begin(key, it) }
            }
            file.close()
        }
    }

    override fun contents(file: Entry, cancel: Cancellation): InputStream {
        val drive = openId
        if (kept != null && drive != null) {
            kept.open(drive, file.id, file.size, file.changedMs)?.let { return it }
        }
        val open = drive().open(file.id.toULong())
        return object : InputStream() {
            private var offset = 0uL

            override fun read(): Int {
                val one = ByteArray(1)
                return if (read(one, 0, 1) < 0) -1 else one[0].toInt() and 0xff
            }

            override fun read(b: ByteArray, off: Int, len: Int): Int {
                if (len == 0) return 0
                // The bridge blocks on the network: this is not for the main thread.
                val bytes = runBlocking { open.readAt(offset, minOf(len, CHUNK).toUInt(), cancel) }
                if (bytes.isEmpty()) return -1
                bytes.copyInto(b, off)
                offset += bytes.size.toULong()
                return bytes.size
            }

            override fun close() {
                runCatching { open.closeFile() }
                open.close()
            }
        }
    }

    /** Writes the drive file [id] into [dest]. */
    suspend fun export(id: Int, dest: ParcelFileDescriptor) {
        val drive = openId
        if (kept != null && drive != null) {
            val node = drive().stat(id.toULong())
            val copy = kept.open(drive, id, node.size.toLong(), node.mtimeMs)
            if (copy != null) {
                // In chunks too, so that the download's progress, pause and cancel work on a kept copy.
                copy.use { input ->
                    val out = FileOutputStream(dest.fileDescriptor)
                    val buffer = ByteArray(CHUNK)
                    var done = 0L
                    while (true) {
                        val read = input.read(buffer)
                        if (read < 0) break
                        out.write(buffer, 0, read)
                        done += read
                        currentCoroutineContext()[SaveControl]?.step(done)
                    }
                }
                return
            }
        }
        val file = drive().open(id.toULong())
        try {
            val out = FileOutputStream(dest.fileDescriptor)
            Cancellation().use { cancel ->
                var offset = 0uL
                while (true) {
                    val bytes = file.readAt(offset, CHUNK.toUInt(), cancel)
                    if (bytes.isEmpty()) break
                    out.write(bytes)
                    offset += bytes.size.toULong()
                    currentCoroutineContext()[SaveControl]?.step(offset.toLong())
                }
            }
            file.closeFile()
        } finally {
            file.close()
        }
    }

    override fun upToDate(): Boolean {
        val id = openId ?: return false
        return Cancellation().use { registry.sync(id, it) } == SyncState.UP_TO_DATE
    }

    override fun sync(): Boolean {
        val id = openId ?: return false
        return Cancellation().use { registry.sync(id, it) } == SyncState.READ_ONLY
    }

    override fun setVerifyUploads(on: Boolean) = registry.setVerifyUploads(on)

    override fun setReadCacheLimit(bytes: Long) = registry.setReadCacheLimit(bytes.toULong())

    override fun setSpeedLimits(upload: Long, download: Long) = limitSpeed(upload.toULong(), download.toULong())

    override fun clearReadCache() {
        registry.clearReadCache()
    }

    override val keepsVersions get() = true

    override fun versionRules() = drive().versionRules().let {
        VersionRules(
            it.on, it.perFile.toInt(), it.minutesApart.toInt(), it.days.toInt(), it.maxBytes?.toLong(),
            it.folders.map(ULong::toInt), it.ignored.toSet(), it.countRenames,
        )
    }

    override fun setVersionRules(rules: VersionRules) = drive().setVersionRules(
        VersionSettings(
            rules.on, rules.perFile.toUInt(), rules.minutesApart.toUInt(), rules.days.toUInt(),
            rules.maxBytes?.toULong(), rules.folders.map { it.toULong() }, rules.ignored.toList(), rules.countRenames,
        ),
    )

    private fun version(item: VersionItem) =
        Version(item.id.toInt(), item.name, item.path, item.size.toLong(), item.savedMs, item.change)

    override fun versions(file: Int) = drive().versions(file.toULong()).map(::version)

    override fun allVersions() = drive().allVersions().map(::version)

    override fun restoreVersion(version: Int) {
        drive().restoreVersion(version.toULong())
    }

    override fun deleteVersion(version: Int) = drive().deleteVersion(version.toULong())

    override val recoversPasswords get() = recoverySecrets != null

    /** The recovery calls on their way, for [cancelRecovery]. */
    private val recovering = mutableSetOf<Cancellation>()

    private fun <T> recoveryCall(drive: Int, work: (String, AndroidSecretStore, Cancellation) -> T): T {
        val secrets = recoverySecrets ?: throw UnsupportedOperationException()
        val id = registry.drives()[drive - 1].id
        return cancellations().use { cancel ->
            synchronized(recovering) { recovering += cancel }
            try {
                work(id, secrets, cancel)
            } finally {
                synchronized(recovering) { recovering -= cancel }
            }
        }
    }

    override fun cancelRecovery() = synchronized(recovering) { recovering.forEach { it.cancel() } }

    private fun mark(drive: String) = "unseen:$drive"

    /** What the engine calls the drive's entry in the same store. */
    private fun recoveryEntry(drive: String) = "recovery:$drive"

    override fun holdsRecoveryHalf(drive: Int): Boolean {
        val secrets = recoverySecrets ?: return false
        return registry.holdsHalf(registry.drives()[drive - 1].id, secrets)
    }

    /**
     * Around a call that may make a key. The engine publishes it before answering, so that it is
     * marked as not seen first: the app may die before the person sees it.
     */
    private fun <T : String?> makingKey(secrets: AndroidSecretStore, drive: String, make: () -> T): T {
        val before = secrets.get(mark(drive)) != null
        secrets.put(mark(drive), byteArrayOf(1))
        val key = try {
            make()
        } catch (failure: BridgeException.Failed) {
            // These are said before anything is published; after another, the channel may have the key.
            if (!before && failure.code in NOTHING_PUBLISHED) secrets.remove(mark(drive))
            throw failure
        }
        if (key == null && !before) secrets.remove(mark(drive))
        return key
    }

    override fun recovery(drive: Int): Recovery = recoveryCall(drive) { id, secrets, cancel ->
        val now = registry.recovery(id, secrets, cancel)
        // A mark that cannot be read counts: better a key made again than one trusted unseen.
        val unseen = runCatching { secrets.get(mark(id)) != null }.getOrDefault(true)
        Recovery(now.key, now.thisPhone, now.both, unseen)
    }

    override fun newRecoveryKey(drive: Int, password: String) = recoveryCall(drive) { id, secrets, cancel ->
        makingKey(secrets, id) { registry.newRecoveryKey(id, password, keys, secrets, cancel) }
    }

    override fun confirmRecoveryKey(drive: Int) {
        recoverySecrets?.remove(mark(registry.drives()[drive - 1].id))
    }

    override fun trustThisPhone(drive: Int, password: String, on: Boolean) = recoveryCall(drive) { id, secrets, cancel ->
        registry.trustThisPhone(id, password, on, keys, secrets, cancel)
    }

    override fun requireBoth(drive: Int, password: String, on: Boolean) = recoveryCall(drive) { id, secrets, cancel ->
        makingKey(secrets, id) { registry.requireBoth(id, password, on, keys, secrets, cancel) }
    }

    override fun removeRecoveryKey(drive: Int, password: String) = recoveryCall(drive) { id, secrets, cancel ->
        registry.removeRecoveryKey(id, password, keys, cancel)
        secrets.remove(mark(id))
    }

    /** Counts sign-outs: a password recovered before one is not remembered after it. */
    private val forgotten = AtomicInteger()

    override fun recover(drive: Int, key: String?, newPassword: String) = recoveryCall(drive) { id, secrets, cancel ->
        val before = forgotten.get()
        // Before the engine saves the new one: opening with the old one would take back the key a PC publishes.
        passwords?.remove(id)
        val posted = registry.recover(id, key, newPassword, keys, secrets, cancel)
        synchronized(forgotten) { if (forgotten.get() == before) passwords?.put(id, newPassword) }
        posted
    }

    override var asksDrivePassword: Boolean
        get() = passwords?.ask ?: true
        set(value) {
            passwords?.ask = value
            if (value) forgetPasswords()
        }

    override fun opensAlone(drive: Drive) = passwords?.get(registry.drives()[drive.id - 1].id) != null

    private fun forgetPasswords() {
        for (record in registry.drives()) passwords?.remove(record.id)
    }

    override fun driveKey(drive: Drive) = registry.drives()[drive.id - 1].id

    override val openDrive get() = openId

    override suspend fun discard(parent: Int?, name: String) = drive().discardImport(node(parent), name)

    override fun forget() {
        synchronized(forgotten) {
            forgotten.incrementAndGet()
            forgetPasswords()
        }
        registry.forget()
    }

    override fun close() {
        openId = null
        open = null
        onOpen(null)
    }
}

/**
 * The drive passwords kept while the person chose not to be asked after a restart, in [store],
 * which encrypts them with a key that stays in the phone's Keystore.
 */
class RememberedPasswords(
    private val store: AndroidSecretStore,
    private val asks: () -> Boolean,
    private val choose: (Boolean) -> Unit,
) {
    var ask: Boolean
        get() = asks()
        set(value) = choose(value)

    // Unreadable or unwritable, the person is simply asked.
    fun get(drive: String): String? =
        if (ask) null else runCatching { store.get(name(drive))?.decodeToString() }.getOrNull()

    fun put(drive: String, password: String) {
        if (!ask) runCatching { store.put(name(drive), password.toByteArray()) }
    }

    fun remove(drive: String) {
        runCatching { store.remove(name(drive)) }
    }

    private fun name(drive: String) = "password:$drive"
}

/** The wrapped keys of encrypted drives: already locked with the drive's password. */
class DriveKeys(private val dir: File) : DriveKeyStore {
    override fun load(driveId: String): ByteArray? = guarded {
        File(dir, driveId).takeIf(File::exists)?.readBytes()
    }

    /** Written aside and renamed: a crash never leaves half a key, without which the drive stays shut. */
    override fun save(driveId: String, blob: ByteArray) = guarded {
        dir.mkdirs()
        val aside = File(dir, "$driveId.new")
        FileOutputStream(aside).use {
            it.write(blob)
            it.fd.sync()
        }
        if (!aside.renameTo(File(dir, driveId))) throw IOException("rename")
    }

    fun remove(driveId: String) {
        for (file in listOf(File(dir, driveId), File(dir, "$driveId.new"))) {
            if (!file.delete() && file.exists()) throw IOException("delete")
        }
    }

    /** The bridge takes only its own error from a callback. */
    private fun <T> guarded(work: () -> T): T = try {
        work()
    } catch (_: IOException) {
        throw StoreException.Failed()
    }
}
