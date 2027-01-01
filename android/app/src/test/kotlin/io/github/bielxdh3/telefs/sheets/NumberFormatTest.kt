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

    @Test
    fun commasBeforeTheDecimalPointScaleTheNumber() {
        assertEquals("12.5M", show(12_500_000.0, "0,,.0\"M\""))
        assertEquals("1,234.6 k", show(1_234_567.0, "#,##0,.0 \"k\""))
    }

    @Test
    fun aConditionPicksTheSection() {
        val short = "[>=1000000]0.0,,\"M\";[>=1000]0.0,\"K\";0"
        assertEquals("500", show(500.0, short))
        assertEquals("2.5K", show(2500.0, short))
        assertEquals("3.0M", show(3_000_000.0, short))
        val phone = "[<=9999999]###\\-####;\\(###\\)\\ ###\\-####"
        assertEquals("555-1234", show(5551234.0, phone))
        assertEquals("(115) 555-1234", show(1155551234.0, phone))
        assertEquals("-5", show(-5.0, short))
    }

    @Test
    fun anAccountingZeroIsADashAlone() {
        val accounting = "_-\"R$\"\\ * #,##0.00_-;\\-\"R$\"\\ * #,##0.00_-;_-\"R$\"\\ * \"-\"??_-;_-@_-"
        assertEquals("R$ -", show(0.0, accounting).trim())
    }

    @Test
    fun digitsAreLaidBetweenTheMarksOfAFormat() {
        assertEquals("012.345.678-90", show(1234567890.0, "000\\.000\\.000\\-00"))
        assertEquals("123-45-6789", show(123456789.0, "000-00-0000"))
        assertEquals("01310-100", show(1310100.0, "00000-000"))
    }

    @Test
    fun generalKeepsTheWordsAroundIt() {
        val weight = "General\" kg\";-General\" kg\""
        assertEquals("5 kg", show(5.0, weight))
        assertEquals("-5 kg", show(-5.0, weight))
        assertEquals("(2.5)", show(-2.5, "General;(General)"))
    }

    // Excel counts a 29 February 1900, and a file made with it holds that day as 60.
    @Test
    fun serial60IsTheDayExcelShows() {
        assertEquals("1900-02-29", show(60.0, "yyyy-mm-dd"))
        assertEquals("29/02/1900", show(60.0, builtInFormat(14), br))
        assertEquals("Wed 29 Feb", show(60.5, "ddd d mmm"))
        assertEquals("1904-03-01", show(60.0, "yyyy-mm-dd", from1904 = true))
    }

    @Test
    fun aNegativeNumberUnderConditionsKeepsItsFormatAndItsSign() {
        assertEquals("-5.00", show(-5.0, "[<=100]0.00;0"))
        assertEquals("-20.0", show(-20.0, "[<-10]0.0;0"))
        assertEquals("down 5", show(-5.0, "[Red][<0]\"down \"0;0"))
        assertEquals("(5)", show(-5.0, "[>=0]0;(0)"))
        assertEquals("-5 kg", show(-5.0, "[>=1000]0,\" t\";0\" kg\""))
        assertEquals("0", show(-0.2, "[<=100]0;0.0"))
    }
}
