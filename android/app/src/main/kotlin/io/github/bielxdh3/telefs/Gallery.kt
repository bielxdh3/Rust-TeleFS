package io.github.bielxdh3.telefs

import java.text.Normalizer

private val accents = Regex("[\\u0300-\\u036f]")

/** A name as search and order take it: without case or accents, however the accents were stored. */
fun folded(name: String) =
    if (name.all { it < '\u0080' }) {
        name.lowercase()
    } else {
        Normalizer.normalize(name, Normalizer.Form.NFD).replace(accents, "").lowercase()
    }

enum class Category { All, Photos, Videos, Albums, Audio, Documents, Apps, Archives, Books, Other }

private val extensions = mapOf(
    Category.Photos to "jpg jpeg png gif webp heic heif bmp",
    Category.Videos to "mp4 mkv mov webm avi 3gp m4v",
    Category.Audio to "mp3 flac m4a aac ogg opus wav",
    Category.Documents to "pdf txt md doc docx xls xlsx ppt pptx odt ods odp csv rtf",
    Category.Apps to "apk apks xapk exe msi",
    Category.Archives to "zip rar 7z tar gz bz2 xz",
    Category.Books to "epub mobi azw3 cbz cbr",
).flatMap { (category, all) -> all.split(' ').map { it to category } }.toMap()

fun category(name: String) = extensions[name.substringAfterLast('.', "").lowercase()] ?: Category.Other

/** The entries outside the recycle bin and the archive. */
fun AppState.live(): List<Entry> {
    val gone = binned(entries) + archived(entries)
    return if (gone.isEmpty()) entries else entries.filterNot { it.id in gone }
}

/** The whole drive's files of one kind, newest first. */
fun AppState.gallery(of: Category): List<Entry> =
    live().filter { !it.isFolder && (of == Category.All || category(it.name) == of) }
        .sortedByDescending { it.modified }

/** The folders that hold files, with how many, by name. */
fun AppState.albums(): List<Pair<Entry, Int>> {
    val entries = live()
    val counts = entries.filter { !it.isFolder }.groupingBy { it.parent }.eachCount()
    return entries.filter { it.isFolder }.mapNotNull { folder -> counts[folder.id]?.let { folder to it } }
        .sortedBy { folded(it.first.name) }
}
