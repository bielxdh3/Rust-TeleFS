package io.github.bielxdh3.telefs

import java.io.FileNotFoundException
import uniffi.telefs_android_bridge.Cancellation
import uniffi.telefs_android_bridge.DriveKeyStore
import uniffi.telefs_android_bridge.DriveRegistry
import uniffi.telefs_android_bridge.Node
import uniffi.telefs_android_bridge.NodeKind
import uniffi.telefs_android_bridge.OpenFile
import uniffi.telefs_android_bridge.Drive as RemoteDrive

/** A drive, folder or file as other apps see it. [id] is the drive's, a slash, and the node's. */
data class Document(val id: String, val name: String, val folder: Boolean, val size: Long, val modified: Long)

private const val ROOT = 1uL
private const val PAGE = 500u

/**
 * The drives for other apps, read only. While [hidden] there is nothing to list or open; a file
 * already open in another app stays readable until that app closes it.
 */
class DriveDocuments(
    private val registry: DriveRegistry,
    private val keys: DriveKeyStore,
    private val passwords: RememberedPasswords? = null,
    private val hidden: () -> Boolean = { false },
) {
    private fun records() = if (hidden()) emptyList() else registry.drives()

    fun roots(): List<Document> = records().map { Document("${it.id}/$ROOT", it.name, true, 0, 0) }

    fun document(id: String): Document {
        val (drive, node) = parse(id)
        if (node == ROOT) return roots().find { it.id == id } ?: throw FileNotFoundException(id)
        return found(id) { document(drive, remote(drive).stat(node)) }
    }

    fun children(id: String): List<Document> {
        val (drive, node) = parse(id)
        return found(id) {
            val remote = remote(drive)
            val all = mutableListOf<Node>()
            do {
                val page = remote.listChildren(node, all.size.toUInt(), PAGE)
                all += page
            } while (page.size.toUInt() == PAGE)
            all.map { document(drive, it) }
        }
    }

    /** Whether [child] is somewhere under [parent]: what a grant on a folder covers. */
    fun isChild(parent: String, child: String): Boolean {
        val (drive, top) = parse(parent)
        val (other, node) = parse(child)
        if (drive != other) return false
        return found(child) {
            val remote = remote(drive)
            generateSequence(remote.stat(node).parent) { if (it == ROOT) null else remote.stat(it).parent }
                .any { it == top }
        }
    }

    fun open(id: String): OpenFile {
        val (drive, node) = parse(id)
        return found(id) { remote(drive).open(node) }
    }

    private fun document(drive: String, node: Node) = Document(
        "$drive/${node.id}", node.name, node.kind == NodeKind.FOLDER, node.size.toLong(), node.mtimeMs,
    )

    private fun parse(id: String): Pair<String, ULong> {
        val node = id.substringAfter('/', "").toULongOrNull() ?: throw FileNotFoundException(id)
        return id.substringBefore('/') to node
    }

    private fun remote(drive: String): RemoteDrive {
        // Asked every time: a grant handed out earlier must not outlast hiding or signing out.
        val record = records().find { it.id == drive } ?: throw FileNotFoundException(drive)
        // Removed, it opens with none, and the one kept for it goes.
        if (record.passwordRemoved) passwords?.remove(drive)
        val password = passwords?.get(drive)
        return Cancellation().use {
            if (password == null) registry.open(drive, it) else registry.openEncrypted(drive, password, keys, it)
        }
    }

    /** The system takes "not found" for anything that cannot be had now, a locked drive included. */
    private fun <T> found(id: String, work: () -> T): T = try {
        work()
    } catch (failure: FileNotFoundException) {
        throw failure
    } catch (failure: Exception) {
        throw FileNotFoundException("$id: ${failure.message}")
    }
}
