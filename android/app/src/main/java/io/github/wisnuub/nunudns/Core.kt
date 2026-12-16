package io.github.wisnuub.nunudns

import org.json.JSONArray
import org.json.JSONObject
import java.io.IOException

/** The Rust core (android/native). Calls that reach the network block, so keep them off the main thread. */
object Core {
    init {
        System.loadLibrary("nunudns")
    }

    /** Starts the engine and returns the server's latency in ms. With [require] false it starts even if the server is silent. */
    @Throws(IOException::class)
    @JvmStatic external fun connect(provider: Int, mode: Int, require: Boolean): Int

    /** Hands over the VPN tunnel. The core owns [fd] from here on and closes it in [stop]. */
    @Throws(IOException::class)
    @JvmStatic external fun attach(fd: Int, mtu: Int)

    @Throws(IOException::class)
    @JvmStatic external fun switchTo(provider: Int, mode: Int): Int

    @Throws(IOException::class)
    @JvmStatic external fun probe(provider: Int, mode: Int): Int

    @JvmStatic external fun stop()
    @JvmStatic external fun networkChanged()
    @JvmStatic external fun clearCache()
    @JvmStatic external fun clearLog()
    @JvmStatic private external fun providersJson(): String
    @JvmStatic private external fun statsJson(): String
    @JvmStatic private external fun logJson(): String

    val providers: List<Provider> by lazy {
        JSONArray(providersJson()).map { Provider(it.getString("name"), it.getString("description"), it.getBoolean("dnscrypt")) }
    }

    fun stats(): Stats = JSONObject(statsJson()).run { Stats(getLong("queries"), getLong("cached"), getLong("errors"), getLong("avgMs")) }

    fun log(): List<Lookup> = JSONArray(logJson()).map {
        Lookup(it.getString("time"), it.getString("name"), it.getString("type"), it.getString("kind"), it.getInt("ms"), it.getInt("rcode"), it.getString("error"))
    }

    private fun <T> JSONArray.map(f: (JSONObject) -> T) = List(length()) { f(getJSONObject(it)) }
}

data class Provider(val name: String, val description: String, val dnscrypt: Boolean) {
    fun supports(mode: Mode) = mode != Mode.DNSCRYPT || dnscrypt
}

/** Same order as `Mode::ALL` in the core. */
enum class Mode(val label: String, val short: String, val hint: String) {
    DOH("DNS-over-HTTPS", "DoH", "Encrypted over HTTPS, so your internet provider can't read, block or tamper with lookups."),
    DNSCRYPT("DNSCrypt", "DNSCrypt", "Encrypted and signed by the DNS server. Offered by AdGuard and Quad9."),
    PLAIN("Plain DNS", "Plain DNS", "Not encrypted. Only changes which server answers, and some providers intercept it."),
}

data class Stats(val queries: Long, val cached: Long, val errors: Long, val avgMs: Long)

data class Lookup(val time: String, val name: String, val type: String, val kind: String, val ms: Int, val rcode: Int, val error: String)
