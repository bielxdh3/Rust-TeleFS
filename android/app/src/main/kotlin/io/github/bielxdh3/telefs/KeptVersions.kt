package io.github.bielxdh3.telefs

import java.time.LocalDateTime
import java.time.ZoneId

/** An earlier content of a file. [change]: bytes more or fewer than the version before it; null for the first. */
data class Version(val id: Int, val name: String, val path: String, val size: Long, val savedMs: Long, val change: Long?)

data class VersionRules(
    val on: Boolean = false,
    val perFile: Int = 20,
    val minutesApart: Int = 5,
    val days: Int = 30,
    val maxBytes: Long? = null,
    /** Empty: the whole drive. */
    val folders: List<Int> = emptyList(),
    val ignored: Set<String> = setOf("log", "tmp", "temp"),
    val countRenames: Boolean = false,
)

/** Invented versions of the demonstration's files, held in memory. */
class FakeVersions {
    var rules = VersionRules()

    private fun at(day: Int, hour: Int) =
        LocalDateTime.of(2026, 12, day, hour, 15).atZone(ZoneId.systemDefault()).toInstant().toEpochMilli()

    private fun sheet(id: Int, size: Long, day: Int, change: Long?) =
        Version(id, "Orçamento 2027.xlsx", "Orçamento 2027.xlsx", size, at(day, 9), change)

    // By file id, newest first.
    private val kept = mutableMapOf(
        5 to mutableListOf(
            Version(1, "Contrato aluguel.pdf", "Contrato aluguel.pdf", 1_850_000, at(20, 14), null),
        ),
        7 to mutableListOf(
            sheet(4, 91_000, 19, 3_000),
            sheet(3, 88_000, 17, -2_000),
            sheet(2, 90_000, 15, null),
        ),
    )
    private var next = 5

    fun of(file: Int): List<Version> = kept[file].orEmpty().toList()

    fun all(): List<Version> = kept.values.flatten().sortedByDescending { it.savedMs }

    /** [current] is the file's size today, which becomes a version. */
    fun restore(id: Int, current: (Int) -> Long) {
        val (file, list) = kept.entries.first { entry -> entry.value.any { it.id == id } }
        val size = current(file)
        val newest = list.first()
        list.add(0, newest.copy(id = next++, size = size, savedMs = System.currentTimeMillis(), change = size - newest.size))
    }

    fun delete(id: Int) {
        kept.values.forEach { list -> list.removeAll { it.id == id } }
    }
}
