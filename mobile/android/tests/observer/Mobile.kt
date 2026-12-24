package com.follow.clash.core.mobile

import android.os.Looper
import com.follow.clash.core.FrameReceiver
import com.follow.clash.core.PlatformHost
import com.google.gson.JsonObject
import com.google.gson.JsonParser

object Mobile {
    data class Sent(val at: Long, val params: JsonObject, val accepted: Boolean)

    private lateinit var receiver: FrameReceiver
    val updates = mutableListOf<Sent>()
    var sessions = 0L
    var refuseNextReset = false

    fun openSession(receiver: FrameReceiver): Long {
        this.receiver = receiver
        return ++sessions
    }

    fun sendFrame(session: Long, frame: ByteArray): Boolean {
        val request = JsonParser.parseString(frame.decodeToString()).asJsonObject
        val result = when (val method = request["method"].asString) {
            "core.hello" -> """{"limits":{"maxMessage":65536}}"""
            "network.update" -> {
                val params = request.getAsJsonObject("params")
                val refuse = refuseNextReset && params["interfaceChanged"]?.asBoolean == true
                updates += Sent(Looper.currentTimeMillis(), params, !refuse)
                if (refuse) {
                    refuseNextReset = false
                    return false
                }
                "{}"
            }
            else -> error("Unexpected method $method")
        }
        val id = request["id"].asLong
        return receiver.onFrame("""{"jsonrpc":"2.0","id":$id,"result":$result}""".toByteArray())
    }

    fun closeSession(session: Long) {}
    fun touch(): Unit = error("Unexpected native load")
    fun adoptFd(fd: Int): Long = error("Unexpected fd")
    fun setPlatformHost(host: PlatformHost?): Unit = error("Unexpected platform host")
}
