package io.github.bielxdh3.telefs.sheets

import java.util.Locale
import org.junit.Assert.assertEquals
import org.junit.Test

class NumberFormatTest {
    private val us = Locale.US
    private val br = Locale.forLanguageTag("pt-BR")

    private fun show(value: Double, code: String, locale: Locale = us, from1904: Boolean = false) =
        formatNumber(value, code, from1904, locale)

    @Test
    fun aGeneralNumberHasNoNoiseAndUsesTheLanguagesDecimalMark() {
        assertEquals("0.3", show(0.1 + 0.2, "General"))
        assertEquals("1234,5", show(1234.5, "General", br))
        assertEquals("100", show(100.0, "General"))
        assertEquals("-7", show(-7.0, "General"))
        assertEquals("1.23457E+15", show(1234567890000000.0, "General"))
    }

    @Test
    fun theCommonFormatsFollowTheLanguage() {
        assertEquals("1,235", show(1234.5, "#,##0"))
        assertEquals("1.234,50", show(1234.5, "#,##0.00", br))
        assertEquals("2.68", show(2.675, "0.00"))
        assertEquals("26%", show(0.255, "0%"))
        assertEquals("12,50%", show(0.125, "0.00%", br))
        assertEquals("007", show(7.0, "000"))
        assertEquals("1.23E+04", show(12345.0, "0.00E+00"))
        assertEquals("1,235", show(1234567.0, "#,##0,"))
        assertEquals("2.5", show(2.5, "0.0#"))
    }

    @Test
    fun sectionsAndLiteralsAreShownAsTheFileAsks() {
        val money = "\"R$\" #,##0.00;[Red]-\"R$\" #,##0.00"
        assertEquals("R$ 1.234,00", show(1234.0, money, br))
        assertEquals("-R$ 5,00", show(-5.0, money, br))
        assertEquals("R$ 2,00", show(2.0, "[\$R\$-416] #,##0.00", br))
        assertEquals("(3)", show(-3.0, "#,##0 ;(#,##0)").trim())
        assertEquals("zero", show(0.0, "0;-0;\"zero\""))
        assertEquals("-4", show(-4.0, "0"))
    }

    @Test
    fun datesCountFromEitherStartingDay() {
        assertEquals("2024-12-31", show(45657.0, "yyyy-mm-dd"))
        assertEquals("1900-02-28", show(59.0, "yyyy-mm-dd"))
        assertEquals("1900-03-01", show(61.0, "yyyy-mm-dd"))
        assertEquals("2024-12-31", show(44195.0, "yyyy-mm-dd", from1904 = true))
    }

    @Test
    fun timesAndMonthNamesAreShown() {
        assertEquals("18:30", show(0.5 + 6.5 / 24, "h:mm"))
        assertEquals("6:05 PM", show(18.0 / 24 + 5.0 / 1440, "h:mm AM/PM"))
        assertEquals("30:00", show(1.25, "[h]:mm"))
        assertEquals("05:07", show((5 * 60 + 7) / 86400.0, "mm:ss"))
        assertEquals("31 de dezembro", show(45657.0, "d \"de\" mmmm", br))
    }

    @Test
    fun theBuiltInShortDateHasAFullYear() {
        assertEquals("12/31/2024", show(45657.0, builtInFormat(14)))
        assertEquals("31/12/2024", show(45657.0, builtInFormat(14), br))
    }

    @Test
    fun aDateOutsideTheCalendarIsShownAsANumber() {
        assertEquals("-1", show(-1.0, "yyyy-mm-dd"))
    }
}
