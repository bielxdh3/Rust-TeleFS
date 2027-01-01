package io.github.bielxdh3.telefs

import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class BackgroundJobsTest {
    private val app get() = RuntimeEnvironment.getApplication()
    private var allowed = true
    private val watch by lazy { PhoneJobs(app) { allowed } }

    @Before
    @After
    fun noJobs() = LiveJobs.jobs.clear()

    private fun begin(name: String = "a.zip", cancel: () -> Unit = {}) =
        watch.begin(JobKind.Extract, { name }, { 0 }, cancel)

    /** What a new process finds. */
    private fun reopened(): List<Pair<String, JobEnd>> {
        LiveJobs.jobs.clear()
        return PhoneJobs(app) { true }.ended().map { it.name to it.how }
    }

    @Test
    fun aJobTheProcessDiedInIsReportedOnceItIsGone() {
        assertNotNull(begin())
        assertEquals(emptyList<EndedJob>(), watch.ended())

        assertEquals(listOf("a.zip" to JobEnd.Closed), reopened())

        PhoneJobs(app) { true }.dismiss()
        assertEquals(emptyList<Pair<String, JobEnd>>(), reopened())
    }

    @Test
    fun aJobThatEndedLeavesNothing() {
        begin()!!.end()

        assertEquals(emptyList<Pair<String, JobEnd>>(), reopened())
    }

    @Test
    fun aJobAndroidStoppedIsCancelledAndKeepsWhy() {
        var cancelled = false
        val ticket = begin { cancelled = true }!!

        LiveJobs.jobs.single().stop(JobEnd.TimeUp)
        ticket.end()

        assertEquals(true, cancelled)
        assertEquals(listOf("a.zip" to JobEnd.TimeUp), reopened())
    }

    @Test
    fun aJobThatMayNotStartSaysSo() {
        allowed = false

        assertNull(begin())

        assertEquals(listOf("a.zip" to JobEnd.NotAllowed), watch.ended().map { it.name to it.how })
    }

    @Test
    fun aNameKnownLaterIsTheOneReported() {
        begin("")!!.named("Trip.zip")

        assertEquals(listOf("Trip.zip" to JobEnd.Closed), reopened())
    }
}
