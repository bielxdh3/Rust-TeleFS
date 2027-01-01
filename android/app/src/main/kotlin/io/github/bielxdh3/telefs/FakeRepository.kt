package io.github.bielxdh3.telefs

import java.io.IOException
import java.io.InputStream
import uniffi.telefs_android_bridge.Cancellation
import java.time.LocalDate
import uniffi.telefs_android_bridge.FoundDrive

fun interface Destination {
    /** Copies [source] onto the phone, where it waits to be uploaded. */
    suspend fun add(parent: Int?, name: String, source: InputStream)

    /**
     * Sends the file behind [descriptor] in parts, with no copy. Done when the drive has it all.
     * What a try that failed had sent is not sent again.
     */
    suspend fun send(parent: Int?, name: String, descriptor: Int, cancel: Cancellation, progress: (Long) -> Unit): Unit =
        throw IOException("Cannot send")
}

/** What the screens read their drives from. */
interface Repository {
    val drives: List<Drive>
    val entries: List<Entry>

    /** True only for invented data: the screens then say that nothing is real. */
    val demo: Boolean get() = false

    /** Who is signed in; null when that is not known. */
    val account: Account? get() = null

    /** Telegram's hint for the two-step password, if the account has one. */
    val passwordHint: String? get() = null

    /** The account's drive channels. Asks Telegram: not for the main thread. */
    fun discover(): List<FoundDrive> = emptyList()

    /** Adds a found drive to this phone. [DriveNotReady] when it has published no file list. */
    fun adopt(channelId: Long): Drive = throw UnsupportedOperationException()

    // The rest is for a real drive only: the demonstration keeps its files in the screen's state.

    fun create(name: String): Drive = throw UnsupportedOperationException()

    /** What is in [file], from the start; [cancel] stops a read that waits on the network. */
    fun contents(file: Entry, cancel: Cancellation): InputStream = throw IOException("Cannot read")

    /** The start of the picture [id], or all of a small one; null when there is none. */
    suspend fun thumbnail(id: Int): ByteArray? = null

    fun renameDrive(id: Int, name: String): Unit = throw UnsupportedOperationException()

    /** Whether other devices have drive [id] too. Asks Telegram: not for the main thread. */
    fun driveShared(id: Int): Boolean = false

    /** Finishes the removals the app died in; [forget] is as in [removeDrive]. */
    fun finishRemovals(forget: (String) -> Unit) = Unit

    /**
     * Takes drive [id] off this phone; Telegram keeps it. [forget] gets its key, once it is going,
     * to drop what the app keeps of it. Asks Telegram: not for the main thread.
     */
    fun removeDrive(id: Int, forget: (String) -> Unit): Unit = throw UnsupportedOperationException()

    /** Whether this phone holds half of drive [drive]'s recovery, which removing it destroys. */
    fun holdsRecoveryHalf(drive: Int): Boolean = false

    /** The same, deleting it from Telegram first. There is no undo. */
    fun deleteDrive(id: Int, forget: (String) -> Unit): Unit = throw UnsupportedOperationException()

    /** Whether the open drive's channel has everything changed here. */
    fun upToDate(): Boolean = false

    fun encryptDrive(id: Int, password: String): Unit = throw UnsupportedOperationException()

    fun changePassword(id: Int, old: String, password: String): Unit = throw UnsupportedOperationException()

    /** What the person wrote to remember the drive's password by. Asks Telegram: not for the main thread. */
    fun drivePasswordHint(id: Int): String? = null

    /** Keeps [hint] for the drive's [password], which it may not contain. */
    fun setPasswordHint(id: Int, password: String, hint: String) = Unit

    fun open(drive: Drive, password: String?) = Unit

    fun createFolder(parent: Int?, name: String) = Unit

    fun rename(id: Int, name: String) = Unit

    fun move(id: Int, parent: Int?, name: String) = Unit

    fun delete(id: Int) = Unit

    fun deleteFolder(id: Int) = Unit

    /** The files in the recycle bin. */
    fun trash(): List<Trashed> = emptyList()

    fun restore(id: Int) = Unit

    fun emptyTrash() = Unit

    /** The open drive's changes, which stay on it even if another one is opened meanwhile. */
    fun held(): Repository = this

    /** The open drive as a place to copy into, which stays it however long the copying takes. */
    fun destination(): Destination = Destination { _, _, _ -> }

    suspend fun add(parent: Int?, name: String, source: InputStream) = destination().add(parent, name, source)

    /** Makes the folder [name], which the caller knows to be free, and says its id. */
    fun newFolder(parent: Int?, name: String): Int {
        createFolder(parent, name)
        return entries.first { it.parent == parent && it.isFolder && it.name == name }.id
    }

    /** The file [id] of the open drive, to be read by ranges. */
    fun archive(id: Int): Archive = throw IOException("Cannot read")

    /**
     * Brings the open drive and its channel in step. True when the phone may only read it, as the
     * PC publishes it without sync.
     */
    fun sync(): Boolean = false

    /** Whether what is sent is read back before it counts. */
    fun setVerifyUploads(on: Boolean) = Unit

    /** The most each drive keeps of files already sent, to open them again. */
    fun setReadCacheLimit(bytes: Long) = Unit

    fun clearReadCache() = Unit

    /** Bytes per second each way for all drives together; 0 is no limit. */
    fun setSpeedLimits(upload: Long, download: Long) = Unit

    val proxies: ProxyAccess get() = NoProxy

    /** Whether an encrypted drive's password is asked again after the app restarts. */
    var asksDrivePassword: Boolean
        get() = true
        set(_) = Unit

    /** True when the drive can be opened without asking for its password. */
    fun opensAlone(drive: Drive): Boolean = false

    /** What [openDrive] would be with [drive] open; null when that is not known. */
    fun driveKey(drive: Drive): String? = null

    /** Drops any opening still on its way, and says which drive is open. */
    fun claim(): String? = openDrive

    /** The open drive, as a send that outlives the process knows it. */
    val openDrive: String? get() = null

    /** Removes what an unfinished send of [name] into [parent] left behind. */
    suspend fun discard(parent: Int?, name: String) = Unit

    /** Another account may be signing in: the drives listed on the phone are not its own. */
    fun forget() = Unit

    /** Signing out: forget the open drive. */
    fun close() = Unit

    /** False until the engine is connected: the screens then offer nothing about versions. */
    val keepsVersions: Boolean get() = false

    fun versionRules(): VersionRules = VersionRules()

    fun setVersionRules(rules: VersionRules): Unit = throw UnsupportedOperationException()

    /** Newest first. */
    fun versions(file: Int): List<Version> = emptyList()

    /** Shown beside the recycle bin. */
    fun allVersions(): List<Version> = emptyList()

    /** Today's content becomes a version. */
    fun restoreVersion(version: Int): Unit = throw UnsupportedOperationException()

    fun deleteVersion(version: Int): Unit = throw UnsupportedOperationException()

    /** False until the engine is connected: the screens then offer nothing about recovery. */
    val recoversPasswords: Boolean get() = false

    fun recovery(drive: Int): Recovery = Recovery()

    /** Turns the recovery key on and returns it, to be shown once. Replaces an earlier one. */
    fun newRecoveryKey(drive: Int, password: String): String = throw UnsupportedOperationException()

    fun trustThisPhone(drive: Int, password: String, on: Boolean): Unit = throw UnsupportedOperationException()

    /** A new key when it had to change. */
    fun requireBoth(drive: Int, password: String, on: Boolean): String? = throw UnsupportedOperationException()

    fun removeRecoveryKey(drive: Int, password: String): Unit = throw UnsupportedOperationException()

    /**
     * Sets a new password without the old one. [key] is null when this phone alone is enough.
     * False when the new password is only on this phone so far.
     */
    fun recover(drive: Int, key: String?, newPassword: String): Boolean = throw UnsupportedOperationException()

    /** The person wrote down the key that was just made. */
    fun confirmRecoveryKey(drive: Int) = Unit

    /** Stops the recovery calls on their way. */
    fun cancelRecovery() = Unit
}

/** Invented data held in memory, standing in for the Telegram bridge. */
class FakeRepository(
    drives: List<Drive> = listOf(Drive(1, "TeleFS"), Drive(2, "TeleFS - Trabalho", encrypted = true)),
) : Repository {
    private val listed = drives.toMutableList()
    override val drives: List<Drive> get() = listed.toList()

    override fun discover() =
        listOf(FoundDrive(3, "TeleFS - Casa", supported = true, added = listed.any { it.id == 3 }))

    override fun adopt(channelId: Long) = Drive(3, "TeleFS - Casa").also { listed += it }
    override val demo = true

    override fun removeDrive(id: Int, forget: (String) -> Unit) {
        listed.removeAll { it.id == id }
    }

    override fun deleteDrive(id: Int, forget: (String) -> Unit) = removeDrive(id, forget)
    override val account = Account("Marina Alves", "+55 11 9••••-4321")
    override val passwordHint = "nome do primeiro cachorro"

    private val earlier = FakeVersions()
    override val keepsVersions = true
    override fun versionRules() = earlier.rules
    override fun setVersionRules(rules: VersionRules) {
        earlier.rules = rules
    }
    override fun versions(file: Int) = earlier.of(file)
    override fun allVersions() = earlier.all()
    override fun restoreVersion(version: Int) = earlier.restore(version) { file -> entries.first { it.id == file }.size }
    override fun deleteVersion(version: Int) = earlier.delete(version)

    private val recovering = FakeRecovery()
    override val recoversPasswords = true
    override fun holdsRecoveryHalf(drive: Int) = recovering.of(drive).let { it.both && it.thisPhone }
    override fun recovery(drive: Int) = recovering.of(drive)
    override fun newRecoveryKey(drive: Int, password: String) = recovering.newKey(drive, password)
    override fun trustThisPhone(drive: Int, password: String, on: Boolean) = recovering.trust(drive, password, on)
    override fun requireBoth(drive: Int, password: String, on: Boolean) = recovering.requireBoth(drive, password, on)
    override fun removeRecoveryKey(drive: Int, password: String) = recovering.removeKey(drive, password)
    override fun recover(drive: Int, key: String?, newPassword: String) = recovering.recover(drive, key, newPassword)
    override fun confirmRecoveryKey(drive: Int) = recovering.confirm(drive)

    override val entries: List<Entry> = listOf(
        folder(1, "Fotos", null),
        folder(2, "Documentos", null),
        folder(3, "Projetos", null),
        file(4, "IMG_2041.jpg", null, 4_300_000, 0, true),
        file(5, "Contrato aluguel.pdf", null, 1_900_000, 1, false),
        file(6, "IMG_2038.jpg", null, 3_800_000, 1, true),
        file(7, "Orçamento 2027.xlsx", null, 94_200, 4, false),
        file(8, "Receita da vó.pdf", null, 655_000, 7, false),
        file(9, "IMG_2033.jpg", 1, 3_100_000, 9, true),
        file(10, "IMG_2029.jpg", 1, 2_900_000, 12, false),
        file(11, "Comprovante.pdf", 2, 210_000, 20, false),
        file(12, "IMG_2024.jpg", 1, 2_000_000, 13, true),
        file(13, "IMG_2017.jpg", 1, 2_137_000, 14, false),
        file(14, "IMG_2011.jpg", 1, 2_274_000, 15, false),
        file(15, "IMG_2008.jpg", 1, 2_411_000, 16, true),
        file(16, "IMG_1996.jpg", 1, 2_548_000, 18, false),
        file(17, "IMG_1990.jpg", 1, 2_685_000, 19, false),
        file(18, "IMG_1987.jpg", 1, 2_822_000, 21, true),
        file(19, "IMG_1979.jpg", 1, 2_959_000, 22, false),
        file(20, "IMG_1968.jpg", 1, 3_096_000, 23, false),
        file(21, "IMG_1960.jpg", 1, 3_233_000, 26, true),
        file(22, "IMG_1952.jpg", 1, 3_370_000, 28, false),
    )

    private fun folder(id: Int, name: String, parent: Int?) =
        Entry(id, name, parent, true, 0, LocalDate.of(2026, 12, 1), false)

    private fun file(id: Int, name: String, parent: Int?, size: Long, daysAgo: Long, onPhone: Boolean) =
        Entry(id, name, parent, false, size, LocalDate.of(2026, 12, 24).minusDays(daysAgo), onPhone)

    companion object {
        /** The only sign-in code the fake accepts. */
        const val CODE = "12345"

        /** The password of the fake encrypted drive. */
        const val DRIVE_PASSWORD = "demo"
    }
}
