package io.github.yuuukicreation.po0clash.vpn

object VpnRoutes {
    const val MTU = 9000
    const val ADDRESS4 = "172.19.0.1"
    const val PREFIX4 = 30
    const val ADDRESS6 = "fdfe:dcba:9876::1"
    const val PREFIX6 = 126
    const val DNS = "172.19.0.2"
    const val PO0_API = "43.142.1.200"
    val PO0_APIS = listOf("43.142.1.200", "124.221.69.228")

    data class Route(val address: String, val prefix: Int)

    /** Prefixes covering 0.0.0.0/0 except [excluded]/32, for systems without excludeRoute. */
    fun ipv4Excluding(excluded: String): List<Route> = ipv4Excluding(listOf(excluded))

    fun ipv4Excluding(excluded: Collection<String>): List<Route> {
        val targets = excluded.map(::parse).toSet()
        val out = mutableListOf<Route>()
        fun split(base: Int, prefix: Int) {
            val mask = if (prefix == 0) 0 else -1 shl (32 - prefix)
            val hits = targets.any { (it and mask) == (base and mask) }
            if (!hits) {
                out.add(Route(format(base), prefix))
                return
            }
            if (prefix == 32) return
            val nextPrefix = prefix + 1
            val bit = 1 shl (32 - nextPrefix)
            split(base, nextPrefix)
            split(base or bit, nextPrefix)
        }
        split(0, 0)
        return out
    }

    fun contains(route: Route, address: String): Boolean {
        val mask = if (route.prefix == 0) 0 else -1 shl (32 - route.prefix)
        return parse(route.address) and mask == parse(address) and mask
    }

    private fun parse(address: String): Int =
        address.split('.').fold(0) { acc, part -> (acc shl 8) or part.toInt() }

    private fun format(address: Int): String =
        (3 downTo 0).joinToString(".") { ((address ushr (it * 8)) and 0xff).toString() }
}
