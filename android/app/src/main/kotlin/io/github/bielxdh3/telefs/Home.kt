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

    /** The files chosen one by one: switching their folder off leaves their copies. */
    var kept: List<String>

    /** The files let go one by one: their folder does not copy them again. */
    var left: List<String>

    /** The copies a kept folder made: they go when their file leaves it. */
    var followed: List<String>
}

class MemoryMarks : MarkStore {
    override var stars = emptyList<String>()
    override var opened = emptyList<String>()
    override var downloads = emptyList<String>()
    override var folders = emptyList<String>()
    override var kept = emptyList<String>()
    override var left = emptyList<String>()
    override var followed = emptyList<String>()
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

    override var kept
        get() = read("keptFiles")
        set(value) = write("keptFiles", value)

    override var left
        get() = read("leftFiles")
        set(value) = write("leftFiles", value)

    override var followed
        get() = read("followedFiles")
        set(value) = write("followedFiles", value)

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

/** The files under [folder], at any depth, outside the recycle bin. */
fun AppState.filesIn(folder: Int): List<Entry> {
    // Looked up once: a search of the list for every step of every file stalls a huge folder.
    val parents = entries.associate { it.id to it.parent }
    val above = { at: Int -> parents[at] }
    // Not live(): a kept folder that was archived keeps its files.
    val gone = binned(entries)
    return entries.filter {
        !it.isFolder && it.id !in gone && generateSequence(it.parent, above).any { at -> at == folder }
    }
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
