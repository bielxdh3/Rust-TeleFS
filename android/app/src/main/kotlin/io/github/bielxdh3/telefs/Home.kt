package io.github.bielxdh3.telefs

import android.content.Context
import java.time.LocalDate

/** What Home remembers, as "drive/id" and "drive/id/epochDay". Only this phone knows it. */
interface MarkStore {
    var stars: List<String>
    var opened: List<String>
    var downloads: List<String>

    /** The folders kept offline. */
    var folders: List<String>
}

class MemoryMarks : MarkStore {
    override var stars = emptyList<String>()
    override var opened = emptyList<String>()
    override var downloads = emptyList<String>()
    override var folders = emptyList<String>()
}

class PrefMarks(context: Context) : MarkStore {
    private val prefs = context.getSharedPreferences(MainActivity.PREFS, Context.MODE_PRIVATE)

    private fun read(key: String) = prefs.getString(key, "").orEmpty().split('\n').filter { it.isNotEmpty() }

    private fun write(key: String, all: List<String>) = prefs.edit().putString(key, all.joinToString("\n")).apply()

    override var stars
        get() = read("stars")
        set(value) = write("stars", value)

    override var folders
        get() = read("keptFolders")
        set(value) = write("keptFolders", value)

    override var downloads
        get() = read("downloads")
        set(value) = write("downloads", value)

    override var opened
        get() = read("opened")
        set(value) = write("opened", value)
}

data class Used(val photos: Long, val videos: Long, val others: Long) {
    val total get() = photos + videos + others
}

/** A file on the recent list: the day it was last opened, or else last changed. */
data class Recent(val entry: Entry, val day: LocalDate, val opened: Boolean)

private const val RECENT = 5

fun AppState.used(): Used {
    val sizes = entries.filter { !it.isFolder }.groupBy { category(it.name) }
        .mapValues { (_, files) -> files.sumOf { it.size } }
    val photos = sizes[Category.Photos] ?: 0
    val videos = sizes[Category.Videos] ?: 0
    return Used(photos, videos, sizes.values.sum() - photos - videos)
}

/** In the order they were starred; what is gone from the drive is left out. */
fun AppState.favorites(): List<Entry> = live().let { there -> stars.mapNotNull { id -> there.find { it.id == id } } }

/** Opened files first, the latest first, then the newest of the rest. */
fun AppState.recent(): List<Recent> {
    val byId = live().filter { !it.isFolder }.associateBy { it.id }
    val used = opened.mapNotNull { (id, day) -> byId[id]?.let { Recent(it, day, true) } }
    val seen = used.map { it.entry.id }.toSet()
    val others = byId.values.filter { it.id !in seen }.sortedByDescending { it.modified }
    return (used + others.map { Recent(it, it.modified, false) }).take(RECENT)
}
