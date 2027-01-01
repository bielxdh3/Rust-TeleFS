package io.github.bielxdh3.telefs

import org.junit.Assert.assertEquals
import org.junit.Test
import uniffi.telefs_android_bridge.Cancellation
import uniffi.telefs_android_bridge.Drive as RemoteDrive
import uniffi.telefs_android_bridge.Node
import uniffi.telefs_android_bridge.NodeKind
import uniffi.telefs_android_bridge.NoHandle
import uniffi.telefs_android_bridge.OpenFile

/** No Robolectric: this one loads the bridge. */
class UnzipBridgeTest {
    /** One read or write of the bridge takes at most 1 MiB. */
    @Test
    fun aDriveFileIsReadInRangesTheBridgeTakes() {
        val bytes = ByteArray(3 shl 20) { (it % 251).toByte() }
        var closed = false
        val opened = object : OpenFile(NoHandle) {
            override fun stat() = Node(5uL, 1uL, "a.zip", NodeKind.FILE, bytes.size.toULong(), 0L)

            override suspend fun readAt(offset: ULong, len: UInt, cancel: Cancellation): ByteArray {
                check(len.toInt() <= 1 shl 20)
                return bytes.copyOfRange(offset.toInt(), minOf(bytes.size, offset.toInt() + len.toInt()))
            }

            override fun closeFile() {
                closed = true
            }

            override fun close() = Unit
        }
        val remote = object : RemoteDrive(NoHandle) {
            override fun `open`(id: ULong) = opened
        }
        val repository = BridgeRepository(FakeRegistry(FakeDrive()).apply { current = remote }, NoKeys)
        repository.create("TeleFS")
        repository.open(repository.drives.single(), null)
        repository.archive(5).use {
            assertEquals(bytes.size.toLong(), it.size)
            assertEquals(1 shl 20, it.read(10, 2 shl 20).size)
        }
        assertEquals(true, closed)
    }
}
