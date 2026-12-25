package io.github.bielxdh3.telefs

import java.time.LocalDate

/** Invented data held in memory, standing in for the Telegram bridge. */
class FakeRepository(
    val drives: List<Drive> = listOf(Drive(1, "TeleFS"), Drive(2, "TeleFS - Trabalho", encrypted = true)),
) {
    val entries: List<Entry> = listOf(
        folder(1, "Fotos", null),
        folder(2, "Documentos", null),
        folder(3, "Projetos", null),
        file(4, "IMG_2041.jpg", null, 4_300_000, 0, true),
        file(5, "Contrato aluguel.pdf", null, 1_900_000, 1, false),
        file(6, "IMG_2038.jpg", null, 3_800_000, 1, true),
        file(7, "Orçamento 2027.xlsx", null, 94_200, 4, false),
        file(8, "Receita da vó.pdf", null, 655_000, 7, false),
        file(9, "IMG_2033.jpg", 1, 3_100_000, 9, true),
        file(10, "IMG_2029.jpg", 1, 2_900_000, 12, false),
        file(11, "Comprovante.pdf", 2, 210_000, 20, false),
    )

    private fun folder(id: Int, name: String, parent: Int?) =
        Entry(id, name, parent, true, 0, LocalDate.of(2026, 12, 1), false)

    private fun file(id: Int, name: String, parent: Int?, size: Long, daysAgo: Long, onPhone: Boolean) =
        Entry(id, name, parent, false, size, LocalDate.of(2026, 12, 24).minusDays(daysAgo), onPhone)

    companion object {
        /** The only sign-in code the fake accepts. */
        const val CODE = "12345"

        /** The password of the fake encrypted drive. */
        const val DRIVE_PASSWORD = "demo"
    }
}
