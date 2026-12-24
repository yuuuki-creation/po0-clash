package com.follow.clash.common

import java.util.concurrent.atomic.AtomicReference

class RunIntentArbiter {
    class Token internal constructor(
        val running: Boolean,
    )

    private val latest = AtomicReference(Token(running = false))

    val isRunningRequested: Boolean
        get() = latest.get().running

    fun current(): Token = latest.get()

    fun request(running: Boolean): Token = Token(running).also(latest::set)

    fun isCurrent(token: Token): Boolean = latest.get() === token
}
