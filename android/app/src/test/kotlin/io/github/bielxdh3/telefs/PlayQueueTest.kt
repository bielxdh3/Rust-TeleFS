package io.github.bielxdh3.telefs

import kotlin.random.Random
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/** The order, shuffle, repeat and sleep timer rules of the player, with no screen. */
class PlayQueueTest {
    private val files = listOf(1, 2, 3, 4, 5)
    private val random = Random(7)

    /** Every file that plays by itself from [start], one end of file after another. */
    private fun played(start: PlayQueue, ends: Int): List<Int> {
        var queue = start
        return List(ends) {
            val (next, plays) = queue.ended(random)
            queue = next
            if (plays) next.current else 0
        }
    }

    @Test
    fun atTheEndOfAFileTheNextPlaysAndWithRepeatOffItStopsAfterTheLast() {
        assertEquals(listOf(2, 3, 4, 5, 0), played(PlayQueue(files, 1), 5))
    }

    @Test
    fun repeatAllStartsOverAndRepeatOneStays() {
        val all = PlayQueue(files, 4).cycleRepeat()
        assertEquals(Repeat.All, all.repeat)
        assertEquals(listOf(5, 1, 2), played(all, 3))
        val one = all.cycleRepeat()
        assertEquals(Repeat.One, one.repeat)
        assertEquals(listOf(4, 4), played(one, 2))
        assertEquals(Repeat.Off, one.cycleRepeat().repeat)
    }

    @Test
    fun previousAndNextStopAtTheEndsUnlessAllRepeats() {
        assertNull(PlayQueue(files, 1).previous())
        assertNull(PlayQueue(files, 5).next(random))
        assertEquals(2, PlayQueue(files, 3).previous()!!.current)
        assertEquals(4, PlayQueue(files, 3).next(random)!!.current)
        assertEquals(5, PlayQueue(files, 1, repeat = Repeat.All).previous()!!.current)
        assertEquals(1, PlayQueue(files, 5, repeat = Repeat.All).next(random)!!.current)
        // Asked for by hand, the next file comes even when one file repeats.
        assertEquals(4, PlayQueue(files, 3, repeat = Repeat.One).next(random)!!.current)
    }

    @Test
    fun shufflePlaysEveryFileOnceBeforeAnyRepeats() {
        repeat(50) { seed ->
            val chance = Random(seed)
            var queue = PlayQueue(files, 3).shuffle(true, chance).cycleRepeat()
            val heard = mutableListOf(queue.current)
            repeat(14) {
                queue = queue.next(chance)!!
                heard += queue.current
            }
            assertEquals(3, heard.first())
            heard.chunked(5).forEach { assertEquals(files, it.sorted()) }
            heard.zipWithNext().forEach { (before, after) -> assert(before != after) { "$heard" } }
        }
    }

    @Test
    fun shuffleOffGoesBackToTheScreensOrderAtTheSameFile() {
        val queue = PlayQueue(files, 3).shuffle(true, random).shuffle(false, random)
        assertEquals(3, queue.current)
        assertEquals(4, queue.next(random)!!.current)
    }

    @Test
    fun theSleepTimerPausesWhenItsMinutesArePast() {
        var now = 1_000L
        for ((choice, minutes) in listOf(Sleep.In15 to 15, Sleep.In30 to 30, Sleep.In45 to 45, Sleep.In60 to 60)) {
            val queue = PlayQueue(files, 1).sleep(choice, now)
            now += minutes * 60_000L - 1
            assertNull(queue.expire(now))
            now += 1
            assertEquals(Sleep.Off, queue.expire(now)!!.sleep)
        }
        assertNull(PlayQueue(files, 1).sleep(Sleep.In15, 0).sleep(Sleep.Off, 0).expire(Long.MAX_VALUE))
        assertNull(PlayQueue(files, 1).sleep(Sleep.FileEnd, 0).expire(Long.MAX_VALUE))
    }

    @Test
    fun theTimerAtTheEndOfTheFileStopsThereEvenWhenOneFileRepeats() {
        val (queue, plays) = PlayQueue(files, 2, repeat = Repeat.One).sleep(Sleep.FileEnd, 0).ended(random)
        assertEquals(false, plays)
        assertEquals(2, queue.current)
        assertEquals(Sleep.Off, queue.sleep)
    }

    /** A type added to [PLAYABLE] fails here until it is said to be heard or watched. */
    @Test
    fun everyPlayableTypeIsEitherAudioOrVideo() {
        assertEquals(emptyList<String>(), PLAYABLE.filter { (it in AUDIO) == (it in VIDEO) })
        assertEquals(PLAYABLE, AUDIO + VIDEO)
    }

    @Test
    fun aFileNoLongerOnTheDriveIsPassedOver() {
        assertEquals(4, PlayQueue(files, 2).keep(setOf(1, 2, 4, 5)).next(random)!!.current)
        // The one being played was deleted: what follows it still follows.
        assertEquals(3, PlayQueue(files, 2).keep(setOf(1, 3)).next(random)!!.current)
    }
}
