package io.github.bielxdh3.telefs

import java.io.File
import javax.xml.parsers.DocumentBuilderFactory
import org.junit.Assert.assertEquals
import org.junit.Test
import org.w3c.dom.Element

// The phone and the desktop use the same words for the same things, and errors are plain.
class DesktopTermsTest {
    private fun strings(folder: String): Map<String, String> =
        listOf("strings.xml", "strings_upload.xml").flatMap { file ->
            val nodes = DocumentBuilderFactory.newInstance().newDocumentBuilder()
                .parse(File("src/main/res/$folder/$file")).getElementsByTagName("string")
            (0 until nodes.length).map { nodes.item(it) as Element }.map { it.getAttribute("name") to it.textContent }
        }.toMap()

    private fun check(folder: String, expected: Map<String, String>) {
        val actual = strings(folder)
        assertEquals(expected, expected.mapValues { actual[it.key] })
    }

    @Test
    fun portugueseMatchesTheDesktop() = check(
        "values-pt",
        mapOf(
            "sign_out" to "Sair da conta",
            "unlock" to "Desbloquear",
            "unlock_title" to "Desbloquear %1\$s",
            "resume" to "Retomar",
            "upload_resume" to "Retomar",
            "error_drive_password" to "Senha errada. Tente de novo.",
            "error_phone_invalid" to "Esse número não é válido. Confira o DDD e o número.",
            "catalog_error" to "Não foi possível abrir a lista de arquivos.",
            "demo_catalog_error" to "Simular erro na lista de arquivos",
        ),
    )

    // "Telefone" is the number one calls; the device is always "celular".
    @Test
    fun theDeviceHasOneName() {
        val number = Regex("[Nn]úmero de telefone|o seu telefone")
        val other = strings("values-pt").filterValues { "telefone" in it.replace(number, "") }
        assertEquals(emptyMap<String, String>(), other)
    }

    @Test
    fun lockingAndRemovingHaveOneWordEach() = check(
        "values-pt",
        mapOf(
            "app_lock" to "Bloquear o app",
            "remove_download_named" to "Remover %1\$s da lista",
            "trash_empty_text" to "Estes arquivos serão excluídos de vez.",
            "backup_move" to "Excluir do celular depois de enviar",
            "error_password_wrong" to "Senha errada. Tente de novo.",
            "note_keep_failed" to "Não foi possível manter no celular.",
        ),
    )

    @Test
    fun englishIsWrittenTheSameWayThroughout() = check(
        "values",
        mapOf(
            "accent" to "Accent color",
            "note_keep_failed" to "Couldn’t keep it on the phone.",
        ),
    )

    @Test
    fun englishMatchesTheDesktop() = check(
        "values",
        mapOf(
            "error_drive_password" to "Wrong password. Try again.",
            "error_phone_invalid" to "That number is not valid. Check the area code and the number.",
            "catalog_error" to "Couldn’t open the file list.",
            "demo_catalog_error" to "Simulate a file list error",
        ),
    )
}
