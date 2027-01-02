package io.github.bielxdh3.telefs

import android.content.ContentResolver
import android.content.Intent
import android.net.Uri
import android.provider.OpenableColumns
import java.io.IOException
import java.io.InputStream
import java.util.Locale

/** A file chosen in the system picker. Only its name and size: the fake drive never reads it. */
data class PickedFile(val name: String, val size: Long) {
    /** The file's content, for a real drive. */
    var content: (() -> InputStream)? = null

    /** Its descriptor, detached: whoever takes it closes it. */
    var descriptor: (() -> Int)? = null

    /** Where it came from, to open it again after a restart. */
    var source: String = ""
}

/** Asks each file's provider for its name and size. The provider may be slow: not for the main thread. */
fun pickedFiles(resolver: ContentResolver, uris: List<Uri>): List<PickedFile> = uris.map { uri ->
    var name: String? = null
    var size = 0L
    // A provider that does not answer must not take the app down with it.
    runCatching {
        resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null)?.use {
            if (it.moveToFirst()) {
                name = it.getString(0)
                // An unknown size reads as 0.
                size = it.getLong(1).coerceAtLeast(0)
            }
        }
    }
    // Another app names the file: a slash would read as a folder.
    val given = (name?.takeIf(String::isNotBlank) ?: uri.lastPathSegment).orEmpty()
    PickedFile(given.replace('/', '_').ifBlank { "file" }, size).also {
        it.content = { resolver.openInputStream(uri) ?: throw IOException("The file did not open") }
        it.source = uri.toString()
        // So that it can be opened again after a restart. Not every provider allows it.
        runCatching { resolver.takePersistableUriPermission(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION) }
        it.descriptor = {
            resolver.openFileDescriptor(uri, "r")?.detachFd() ?: throw IOException("The file did not open")
        }
    }
}

/** [name], or what the PC would call a second one: "name (2).ext". [taken] holds the [nameKey] of each. */
fun freeName(name: String, taken: Set<String>): String {
    val dot = name.lastIndexOf('.')
    val split = if (dot > 0 && dot < name.length - 1) dot else name.length
    return generateSequence(2) { it + 1 }
        .map { "${name.substring(0, split)} ($it)${name.substring(split)}" }
        .let { sequenceOf(name) + it }
        .first { nameKey(it) !in taken }
}

/**
 * Two names are one to a drive when these are equal: each code point in upper case, unless that takes
 * more than one, as `name_key` in crates/core/src/path.rs does. lowercase() is not the same: it keeps
 * the two Greek sigmas, the dotless i and the micro sign apart.
 */
internal fun nameKey(name: String) = buildString {
    var at = 0
    while (at < name.length) {
        val point = name.codePointAt(at)
        val up = String(Character.toChars(point)).uppercase(Locale.ROOT)
        if (up.codePointCount(0, up.length) == 1) append(up) else appendCodePoint(point)
        at += Character.charCount(point)
    }
}
