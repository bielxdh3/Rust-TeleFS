package io.github.bielxdh3.telefs

import uniffi.telefs_android_bridge.AndroidBackend
import uniffi.telefs_android_bridge.ProxyConfig
import uniffi.telefs_android_bridge.ProxyTest

/** The proxy screen's calls into the engine. */
class BridgeProxy(private val backend: AndroidBackend) : ProxyAccess {
    override fun load() = backend.proxy().let {
        Proxy(it.enabled, it.host, it.port.toInt(), it.user, it.password)
    }

    override fun save(proxy: Proxy) = backend.setProxy(proxy.config())

    override suspend fun check(proxy: Proxy) = when (backend.testProxy(proxy.config())) {
        ProxyTest.WORKS -> ProxyCheck.Works
        ProxyTest.LOGIN -> ProxyCheck.Login
        ProxyTest.UNREACHABLE -> ProxyCheck.Unreachable
        ProxyTest.REFUSED -> ProxyCheck.Refused
        ProxyTest.NO_ANSWER -> ProxyCheck.NoAnswer
        ProxyTest.NO_LOOPBACK -> ProxyCheck.NoLoopback
    }

    private fun Proxy.config() = ProxyConfig(enabled, host, port.toUShort(), user, password)
}
