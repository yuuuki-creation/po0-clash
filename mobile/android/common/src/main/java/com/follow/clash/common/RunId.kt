package com.follow.clash.common

/**
 * One run of a managed service. Each process draws its own [generation], so a broadcast the
 * previous process queued cannot name a run of this one even though both count from one.
 */
data class RunId(val generation: Long, val serial: Long)
