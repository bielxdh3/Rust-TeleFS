package io.github.bielxdh3.telefs

/** The SOCKS5 proxy as typed. Its user and password never print. */
data class Proxy(
    val enabled: Boolean = false,
    val host: String = "",
    val port: Int = 0,
    val user: String = "",
    val password: String = "",
) {
    override fun toString() = "Proxy(${host.substringAfterLast('@')}:$port, enabled=$enabled)"
}

/** What the Test button found. */
enum class ProxyCheck { Works, Login, Unreachable, Refused, NoAnswer, NoLoopback }

/** The engine's side of the proxy screen. Every call blocks: not for the main thread. */
interface ProxyAccess {
    fun load(): Proxy = Proxy()

    fun save(proxy: Proxy) {}

    suspend fun check(proxy: Proxy): ProxyCheck = ProxyCheck.NoAnswer
}

object NoProxy : ProxyAccess

private val TELEGRAM_PROXY_LINK =
    Regex("^(tg://|(https?://)?(t|telegram)\\.me/)proxy\\?", RegexOption.IGNORE_CASE)

/** A link that sets Telegram's own proxy kind up, which this app does not have. */
fun isTelegramProxyLink(typed: String): Boolean = TELEGRAM_PROXY_LINK.containsMatchIn(typed.trim())
