package io.github.bielxdh3.telefs

import kotlin.coroutines.CoroutineContext
import kotlinx.coroutines.CoroutineDispatcher
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.telefs_android_bridge.BridgeException
import uniffi.telefs_android_bridge.FoundDrive

/** Holds the calls to the account until the test lets them run, as a slow network does. */
private class Held : CoroutineDispatcher() {
    private val waiting = ArrayDeque<Runnable>()
    override fun dispatch(context: CoroutineContext, block: Runnable) {
        waiting += block
    }

    fun run() {
        while (waiting.isNotEmpty()) waiting.removeFirst().run()
    }
}

private val HOME = FoundDrive(3, "TeleFS - Casa", supported = true, added = false)

/** An account with one drive on the phone and others found in it. */
private class FoundAccount(
    var found: List<FoundDrive> = listOf(HOME),
    var searchFails: Boolean = false,
    var addFails: Exception? = null,
) : Repository {
    var searches = 0
    var adoptions = 0
    override val drives = listOf(Drive(1, "TeleFS"))
    override val entries = emptyList<Entry>()

    override fun discover(): List<FoundDrive> {
        searches++
        if (searchFails) error("no answer")
        return found
    }

    override fun adopt(channelId: Long): Drive {
        adoptions++
        addFails?.let { throw it }
        return Drive(channelId.toInt(), found.single { it.channelId == channelId }.name)
    }
}

class DiscoveryTest {
    private val account = FoundAccount()
    private val model = AppModel(account)
    private val state get() = model.state

    @Test
    fun signingInListsTheDrivesFoundThatThePhoneDoesNotHave() {
        account.found = listOf(FoundDrive(1, "TeleFS", supported = true, added = true), HOME)
        model.qrScanned()

        assertEquals(listOf(HOME), state.found)
    }

    @Test
    fun aFoundDriveIsAddedAndOpened() {
        model.qrScanned()
        model.adopt(3)

        assertEquals(Screen.Main, state.screen)
        assertEquals("TeleFS - Casa", state.drive?.name)
        assertEquals(listOf(1, 3), state.drives.map { it.id })
        assertTrue(state.found.isEmpty())
    }

    @Test
    fun aDriveWithoutAFileListSaysWhatToDoAndStaysFound() {
        account.addFails = DriveNotReady()
        model.qrScanned()
        model.adopt(3)

        assertEquals(DriveNote.NotReady, state.driveNote)
        assertEquals(Screen.Drives, state.screen)
        assertEquals(listOf(HOME), state.found)
        assertNull(state.adding)
    }

    @Test
    fun anyOtherRefusalSaysTheDriveWasNotAdded() {
        account.addFails = IllegalStateException("no answer")
        model.qrScanned()
        model.adopt(3)

        assertEquals(DriveNote.AddFailed, state.driveNote)
        assertNull(state.adding)
    }

    @Test
    fun aDriveWhoseListANewerTeleFsSavedSaysToUpdate() {
        account.addFails = BridgeException.Failed("unsupported_schema", null)
        model.qrScanned()
        model.adopt(3)

        assertEquals(DriveNote.Newer, state.driveNote)
        assertEquals(listOf(HOME), state.found)
        assertNull(state.adding)
    }

    @Test
    fun aDriveOfANewerTeleFsIsNotAdded() {
        account.found = listOf(FoundDrive(3, "TeleFS - Casa", supported = false, added = false))
        model.qrScanned()
        model.adopt(3)

        assertEquals(0, account.adoptions)
    }

    @Test
    fun aFailedSearchCanBeRunAgain() {
        account.searchFails = true
        model.qrScanned()
        assertEquals(DriveNote.SearchFailed, state.driveNote)

        account.searchFails = false
        model.discover()

        assertNull(state.driveNote)
        assertEquals(listOf(HOME), state.found)
    }

    @Test
    fun aSearchThatEndsAfterSigningOutShowsNothing() {
        val held = Held()
        val slow = AppModel(account, copies = held)
        slow.qrScanned()
        assertTrue(slow.state.searching)

        slow.signOut()
        held.run()

        assertTrue(slow.state.found.isEmpty())
        assertEquals(Screen.Phone, slow.state.screen)
    }

    @Test
    fun aSecondTapWhileADriveIsBeingAddedDoesNothing() {
        val held = Held()
        val slow = AppModel(account, copies = held)
        slow.qrScanned()
        held.run()

        slow.adopt(3)
        slow.adopt(3)
        held.run()

        assertEquals(1, account.adoptions)
    }

    @Test
    fun comingBackOnlineOnTheDriveListSearchesAgain() {
        model.qrScanned()
        model.setOffline(true)
        model.setOffline(false)

        assertEquals(2, account.searches)
    }
}
