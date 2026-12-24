package android.os

object Build {
    object VERSION {
        val SDK_INT = Integer.getInteger("observer.sdk", 35)
    }

    object VERSION_CODES {
        const val O = 26
        const val P = 28
        const val S = 31
        const val VANILLA_ICE_CREAM = 35
    }
}

object Looper {
    private var now = 0L
    private val pending = sortedMapOf<Long, MutableList<Runnable>>()

    fun getMainLooper() = this
    fun currentTimeMillis() = now

    fun advanceBy(millis: Long) {
        val until = now + millis
        while (pending.isNotEmpty() && pending.firstKey() <= until) {
            now = pending.firstKey()
            pending.remove(now)!!.forEach { it.run() }
        }
        now = until
    }

    fun schedule(block: Runnable, delay: Long) {
        pending.getOrPut(now + delay) { mutableListOf() }.add(block)
    }

    fun remove(block: Runnable) {
        pending.values.forEach { tasks -> tasks.removeAll { it === block } }
    }
}

class HandlerThread(name: String) {
    val looper = Looper
    fun start() {}
}

class Handler(private val looper: Looper) {
    fun post(block: Runnable) = postDelayed(block, 0)
    fun postDelayed(block: Runnable, delay: Long) = looper.schedule(block, delay)
    fun removeCallbacks(block: Runnable) = looper.remove(block)
}
