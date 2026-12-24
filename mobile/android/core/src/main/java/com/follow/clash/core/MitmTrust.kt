package com.follow.clash.core

import com.google.gson.JsonElement
import com.google.gson.JsonObject

internal fun withTrustedCa(
    replay: JsonElement,
    answer: JsonElement?,
    trusts: (String) -> Boolean,
): JsonElement {
    val certificate = (answer as? JsonObject)?.get("certificate") as? JsonObject ?: return replay
    val pem = certificate.get("pem")?.asString ?: return replay
    val trusted = runCatching { trusts(pem) }.getOrDefault(false)
    val next = replay.deepCopy().asJsonObject
    val named = if (trusted) certificate.get("fingerprint")?.asString.orEmpty() else ""
    next.getAsJsonObject("platform").addProperty("mitmTrustedCa", named)
    return next
}
