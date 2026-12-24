package com.follow.clash.plugins

import com.follow.clash.VpnConsentRequest

internal sealed interface VpnPreparation {
    data object Granted : VpnPreparation

    /** [dismiss] is bound to the activity that opened the dialog. */
    class Shown(val dismiss: () -> Unit) : VpnPreparation

    data object Unavailable : VpnPreparation
}

internal class VpnConsent(
    private val onMainThread: (() -> Unit) -> Unit,
    private val show: (requestCode: Int) -> VpnPreparation,
) {
    private class Dialog(val request: VpnConsentRequest, val dismiss: () -> Unit)

    private var open: Dialog? = null

    // A dismissed dialog's result waits for the activity to resume, past the next dialog's start.
    private var code = REQUEST_CODES.last

    fun request(request: VpnConsentRequest) {
        if (!request.isLive) return
        close()
        code = if (code == REQUEST_CODES.last) REQUEST_CODES.first else code + 1
        when (val preparation = show(code)) {
            VpnPreparation.Granted -> request.settle(true)
            is VpnPreparation.Shown -> {
                open = Dialog(request, preparation.dismiss)
                request.whenOver { onMainThread { if (open?.request === request) close() } }
            }

            VpnPreparation.Unavailable -> request.settle(false)
        }
    }

    fun onResult(requestCode: Int, granted: Boolean): Boolean {
        if (requestCode !in REQUEST_CODES) return false
        if (requestCode == code) open?.also { open = null }?.request?.settle(granted)
        return true
    }

    fun close() {
        val dialog = open ?: return
        open = null
        dialog.dismiss()
        dialog.request.settle(false)
    }

    companion object {
        val REQUEST_CODES = 0x7C00..0x7CFF
    }
}
