package io.github.bielxdh3.telefs

import android.content.ContentResolver
import android.net.Uri

/** A file chosen in the system picker. Only its name and size: the fake drive never reads it. */
data class PickedFile(val name: String, val size: Long)

fun pickedFiles(resolver: ContentResolver, uris: List<Uri>): List<PickedFile> = emptyList()
