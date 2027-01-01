package io.github.bielxdh3.telefs

import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.util.concurrent.Executors
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

private class Watch : JobWatch {
    class Held(val kind: JobKind, var name: () -> String, val cancel: () -> Unit) : JobTicket {
        @Volatile
        var over = false
        var named = ""

        @Volatile
        var endedOn = ""

        override fun named(name: String) {
            named = name
        }

        override fun end(how: JobEnd?) {
            endedOn = Thread.currentThread().name
            over = true
        }
    }

    val jobs = mutableListOf<Held>()
    var allowed = true
    var left = listOf<EndedJob>()

    override fun begin(kind: JobKind, name: () -> String, percent: () -> Int, cancel: () -> Unit): JobTicket? {
        if (!allowed) {
            left = listOf(EndedJob("1", kind, name(), JobEnd.NotAllowed))
            return null
        }
        return Held(kind, name, cancel).also { jobs += it }
    }

    override fun ended() = left

    override fun dismiss() {
        left = emptyList()
    }
}

class BackgroundJobsModelTest {
    private val watch = Watch()
    private val drive = ZipDrive().apply { add(1, "b.txt") }

    private val model by lazy {
        AppModel(repository = drive, jobs = watch).apply {
            qrScanned()
            openDrive(1)
        }
    }

    @Test
    fun makingAZipIsAJobFromStartToEnd() {
        var over: Boolean? = null
        drive.read = {
            over = watch.jobs.single().over
            ByteArrayInputStream(ByteArray(4))
        }

        model.makeZip(setOf(1))

        val job = watch.jobs.single()
        assertEquals(Triple(JobKind.Make, "b.zip", false), Triple(job.kind, job.named, over))
        assertEquals(true, job.over)
    }

    @Test
    fun cancelOnTheNotificationStopsTheZip() {
        drive.read = {
            watch.jobs.single().cancel()
            ByteArrayInputStream(ByteArray(4))
        }

        model.makeZip(setOf(1))

        assertEquals(emptySet<String>(), drive.made.keys)
        assertNull(model.state.zip)
        assertEquals(true, watch.jobs.single().over)
    }

    @Test
    fun aJobAndroidDoesNotAllowWritesNothingAndSaysWhy() {
        watch.allowed = false

        model.makeZip(setOf(1))

        assertEquals(emptySet<String>(), drive.made.keys)
        assertNull(model.state.zip)
        assertEquals(listOf(JobEnd.NotAllowed), model.state.zipEnded.map { it.how })
    }

    @Test
    fun aZipDownloadIsAJobToo() {
        model.askZipDownload(setOf(1))
        model.zipTo("content://saved/1") { write -> write(ByteArrayOutputStream()) }

        val job = watch.jobs.single()
        assertEquals(Triple(JobKind.Download, "b.zip", true), Triple(job.kind, job.name(), job.over))
    }

    /** The model as on a phone: its screen's thread, and another one for copies. */
    private fun onThreads(test: suspend (AppModel) -> Unit) {
        val main = Executors.newSingleThreadExecutor { Thread(it, "main") }.asCoroutineDispatcher()
        val copies = Executors.newSingleThreadExecutor { Thread(it, "copies") }.asCoroutineDispatcher()
        try {
            runBlocking(main) {
                val model = AppModel(repository = drive, jobs = watch, scope = CoroutineScope(main), copies = copies)
                model.qrScanned()
                model.openDrive(1)
                model.askZipDownload(setOf(1))
                withTimeout(5_000) { while (!model.zipAsked) delay(10) }
                test(model)
            }
        } finally {
            main.close()
            copies.close()
        }
    }

    @Test
    fun theEndOfAZipDownloadIsToldOnTheScreensThread() {
        onThreads { model ->
            model.zipTo("content://saved/1") { write -> write(ByteArrayOutputStream()) }
            withTimeout(5_000) { while (!watch.jobs.single().over) delay(10) }
        }
        // Coroutines may add their own mark to a thread's name.
        assertEquals("main", watch.jobs.single().endedOn.substringBefore(' '))
    }

    @Test
    fun aZipDownloadCancelledBeforeItBeganStillEndsItsJob() {
        onThreads { model ->
            model.zipTo("content://saved/1") { write -> write(ByteArrayOutputStream()) }
            model.cancelDownload(model.state.downloads.single().key)
            withTimeout(5_000) { while (!watch.jobs.single().over) delay(10) }
        }
    }

    @Test
    fun anExtractionIsAJobToo() {
        val tree = TreeDrive()
        tree.zip = zipFile(Raw("a"))
        val file = tree.put("photos.zip", null, false)
        AppModel(repository = tree, jobs = watch).apply {
            qrScanned()
            openDrive(1)
            extract(file)
        }

        val job = watch.jobs.single()
        assertEquals(Triple(JobKind.Extract, "photos.zip", true), Triple(job.kind, job.name(), job.over))
    }

    @Test
    fun whatWasCutOffIsShownAtTheNextOpeningUntilDismissed() {
        watch.left = listOf(EndedJob("1", JobKind.Make, "Trip.zip", JobEnd.Closed))

        assertEquals(listOf("Trip.zip"), model.state.zipEnded.map { it.name })

        model.dismissZipEnded()
        assertEquals(emptyList<EndedJob>(), model.state.zipEnded)
        assertEquals(emptyList<EndedJob>(), watch.left)
    }
}
