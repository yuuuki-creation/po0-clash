package com.follow.clash.plugins

import android.content.pm.PackageManager
import com.follow.clash.common.QuickAction
import com.follow.clash.common.shortcutId
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class AppPluginHelpersTest {
    @Test
    fun parseShortcutLabelsMapsEveryQuickAction() {
        val raw = mapOf(
            QuickAction.START.shortcutId to "Start",
            QuickAction.STOP.shortcutId to "Stop",
            QuickAction.TOGGLE.shortcutId to "Toggle",
        )
        assertEquals(
            mapOf(
                QuickAction.START to "Start",
                QuickAction.STOP to "Stop",
                QuickAction.TOGGLE to "Toggle",
            ),
            parseShortcutLabels(raw),
        )
    }

    @Test
    fun parseShortcutLabelsRejectsIncompleteOrMalformedInput() {
        assertNull(parseShortcutLabels(null))
        assertNull(parseShortcutLabels("not a map"))
        assertNull(parseShortcutLabels(mapOf(QuickAction.START.shortcutId to "Start")))
        assertNull(
            parseShortcutLabels(
                mapOf(
                    QuickAction.START.shortcutId to "Start",
                    QuickAction.STOP.shortcutId to 123,
                    QuickAction.TOGGLE.shortcutId to "Toggle",
                ),
            ),
        )
    }

    @Test
    fun isPermissionGrantedChecksFirstResultOnly() {
        assertTrue(AppPermissionBridge.isPermissionGranted(intArrayOf(PackageManager.PERMISSION_GRANTED)))
        assertFalse(AppPermissionBridge.isPermissionGranted(intArrayOf(PackageManager.PERMISSION_DENIED)))
        assertFalse(AppPermissionBridge.isPermissionGranted(intArrayOf()))
    }
}
