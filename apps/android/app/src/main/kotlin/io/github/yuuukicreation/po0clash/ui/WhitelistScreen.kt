package io.github.yuuukicreation.po0clash.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import io.github.yuuukicreation.po0clash.R
import io.github.yuuukicreation.po0clash.core.WhitelistEntry
import io.github.yuuukicreation.po0clash.core.WhitelistKind
import io.github.yuuukicreation.po0clash.core.WhitelistOutcome

private enum class IntervalUnit { SEC, MIN, HOUR }

private const val SLOT_EMPTY = -1
private const val SLOT_INVALID = -2

@Composable
fun WhitelistScreen(vm: AppViewModel) {
    val whitelist by vm.engine.whitelist.collectAsStateWithLifecycle()
    val busy by vm.busy.collectAsStateWithLifecycle()
    val sheets = LocalSheets.current
    val addTitle = stringResource(R.string.whitelist_add)
    val checking = AppViewModel.BUSY_WHITELIST_NOW in busy
    val actions = listOf(
        PageAction(
            LineIcons.Refresh,
            stringResource(R.string.whitelist_now),
            enabled = whitelist.enabled && whitelist.entries.isNotEmpty(),
            busy = checking,
            onClick = vm::whitelistNow,
        ),
    )
    val fab = FabAction(LineIcons.Plus, addTitle, busy = AppViewModel.BUSY_WHITELIST in busy) {
        sheets.show { EntryEditor(null, vm) }
    }
    val list = rememberLazyListState()
    PageScaffold(stringResource(R.string.whitelist), list, actions, fab = fab) { padding ->
        LazyColumn(
            state = list,
            modifier = Modifier.fillMaxSize(),
            contentPadding = padding,
        ) {
            item(key = "switch") {
                GroupRow {
                    Text(stringResource(R.string.whitelist_enabled), style = MaterialTheme.typography.bodyLarge, modifier = Modifier.weight(1f))
                    Po0Switch(whitelist.enabled, vm::setWhitelistEnabled, enabled = AppViewModel.BUSY_WHITELIST !in busy)
                }
            }
            item(key = "title") { SectionHeader(stringResource(R.string.whitelist_entries)) }
            if (whitelist.entries.isEmpty()) {
                item(key = "empty") { EmptyState(stringResource(R.string.whitelist_none), LineIcons.ShieldCheck) }
            }
            items(whitelist.entries, key = { entry -> entry.id }) { entry ->
                Box(itemMotion()) {
                    EntryRow(entry, whitelist.enabled, checking, vm)
                }
            }
        }
    }
}

private fun WhitelistEntry.kindLabel() = if (kind == WhitelistKind.PO0) "po0" else "ggy"

@Composable
private fun EntryRow(entry: WhitelistEntry, enabled: Boolean, checking: Boolean, vm: AppViewModel) {
    val colors = palette
    val sheets = LocalSheets.current
    val delete = stringResource(R.string.delete)
    val name = entry.name.ifBlank { entry.label }
    val confirm = stringResource(R.string.delete_title, name)
    val outcome = entry.result?.outcome
    val failed = outcome == WhitelistOutcome.REJECTED || outcome == WhitelistOutcome.ERROR
    val (dot, text) = when {
        !enabled -> colors.ink3 to stringResource(R.string.outcome_disabled)
        checking -> colors.warn to stringResource(R.string.whitelist_checking)
        outcome == null -> colors.ink3 to stringResource(R.string.whitelist_pending)
        else -> dotColor(outcome, colors) to stringResource(outcomeLabel(outcome))
    }
    val schedule = if (entry.kind == WhitelistKind.PO0) {
        listOfNotNull(
            entry.slot?.let { stringResource(R.string.whitelist_slot_badge, it.toInt()) },
            intervalText(entry.intervalSecs.toInt()),
        ).joinToString(" · ")
    } else {
        null
    }
    GroupRow(endPadding = 4.dp, onClick = { sheets.show { EntryEditor(entry, vm) } }) {
        Text(entry.kindLabel(), style = MaterialTheme.typography.bodyMedium, color = colors.ink2, modifier = Modifier.width(34.dp))
        Column(Modifier.weight(1f)) {
            Text(name, style = MaterialTheme.typography.bodyLarge, maxLines = 1, overflow = TextOverflow.Ellipsis)
            if (schedule != null) {
                Text(schedule, style = MaterialTheme.typography.bodyMedium, color = colors.ink2, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
            if (failed && enabled) {
                entry.result?.message?.let { Text(it, style = MaterialTheme.typography.bodyMedium, color = colors.bad, maxLines = 2, overflow = TextOverflow.Ellipsis) }
            }
        }
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            StatusDot(dot, pulsing = checking && enabled, size = 8.dp)
            Text(text, style = MaterialTheme.typography.bodyMedium, color = colors.ink2, maxLines = 1)
        }
        AppIconButton(LineIcons.Trash, delete) {
            sheets.confirm(confirm, delete) { vm.removeWhitelist(entry.id) }
        }
    }
}

@Composable
private fun EntryEditor(entry: WhitelistEntry?, vm: AppViewModel) {
    val sheets = LocalSheets.current
    val colors = palette
    val adding = entry == null
    var text by rememberSaveable { mutableStateOf("") }
    var name by rememberSaveable { mutableStateOf(entry?.name.orEmpty()) }
    val initial = splitInterval(entry?.intervalSecs?.toInt() ?: 5)
    var amount by rememberSaveable { mutableStateOf(initial.first) }
    var unitName by rememberSaveable { mutableStateOf(initial.second.name) }
    var slotText by rememberSaveable { mutableStateOf(entry?.slot?.toInt()?.toString().orEmpty()) }
    val unit = IntervalUnit.entries.firstOrNull { it.name == unitName } ?: IntervalUnit.SEC
    val slot = parseSlot(slotText)
    val seconds = toSeconds(amount, unit)
    val pasteLooksPo0 = text.contains("pgnfw_", ignoreCase = false) || text.contains("/api/firewall/", ignoreCase = true)
    val showSchedule = when {
        entry != null && text.isBlank() -> entry.kind == WhitelistKind.PO0
        text.isBlank() -> true
        else -> pasteLooksPo0
    }
    val valid = (!adding || text.isNotBlank()) && (!showSchedule || (slot != SLOT_INVALID && seconds != null))
    val confirm = stringResource(if (adding) R.string.add else R.string.save)
    SheetTitle(stringResource(if (adding) R.string.whitelist_add else R.string.edit))
    Column(
        Modifier.fillMaxWidth().heightIn(max = 420.dp).verticalScroll(rememberScrollState()),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        if (entry != null) {
            Text("${entry.kindLabel()} · ${entry.label}", style = MaterialTheme.typography.bodyLarge)
            val result = entry.result
            Text(
                if (result == null) {
                    stringResource(R.string.whitelist_pending)
                } else {
                    listOfNotNull(stringResource(outcomeLabel(result.outcome)), result.ip, relativeTime(result.at)).joinToString(" · ")
                },
                style = MaterialTheme.typography.bodyMedium,
                color = colors.ink2,
            )
            val message = result?.message
            val outcome = result?.outcome
            if (message != null && outcome != null) {
                Text(
                    message,
                    style = MaterialTheme.typography.bodyMedium,
                    color = if (outcome == WhitelistOutcome.APPLIED) colors.warn else colors.bad,
                )
            }
        }
        SheetField(
            text,
            { text = it },
            stringResource(if (adding) R.string.whitelist_text else R.string.whitelist_secret),
            multiline = true,
        )
        SheetField(name, { name = it }, stringResource(R.string.whitelist_name), multiline = false, keyboardType = KeyboardType.Text)
        if (showSchedule) {
            SheetField(slotText, { slotText = it }, stringResource(R.string.whitelist_slot_hint), multiline = false, keyboardType = KeyboardType.Number)
            Text(stringResource(R.string.whitelist_interval), style = MaterialTheme.typography.bodyLarge)
            SheetField(amount, { amount = it }, stringResource(R.string.whitelist_interval_range), multiline = false, keyboardType = KeyboardType.Number)
            SegmentedPicker(
                IntervalUnit.entries.map { value ->
                    value to stringResource(
                        when (value) {
                            IntervalUnit.SEC -> R.string.whitelist_unit_sec
                            IntervalUnit.MIN -> R.string.whitelist_unit_min
                            IntervalUnit.HOUR -> R.string.whitelist_unit_hour
                        },
                    )
                },
                unit,
            ) { unitName = it.name }
            Text(stringResource(R.string.whitelist_slot_note), style = MaterialTheme.typography.bodyMedium, color = colors.ink2)
            if (slot in 0..4) {
                Text(stringResource(R.string.whitelist_slot_warning), style = MaterialTheme.typography.bodyMedium, color = colors.warn)
            }
        } else {
            Text(stringResource(R.string.whitelist_ggy_fixed), style = MaterialTheme.typography.bodyMedium, color = colors.ink2)
        }
    }
    SheetButtons(confirm, enabled = valid, onCancel = sheets::dismiss) {
        val chosen = slot.takeIf { it in 0..4 }
        val secs = seconds ?: 5
        sheets.dismiss()
        if (entry == null) vm.addWhitelist(text, name, chosen, secs)
        else vm.updateWhitelist(entry.id, name, text.ifBlank { null }, if (showSchedule) chosen else null, if (showSchedule) secs else 5)
    }
}

@Composable
private fun intervalText(secs: Int): String {
    val (amount, unit) = splitInterval(secs)
    val label = stringResource(
        when (unit) {
            IntervalUnit.SEC -> R.string.whitelist_unit_sec
            IntervalUnit.MIN -> R.string.whitelist_unit_min
            IntervalUnit.HOUR -> R.string.whitelist_unit_hour
        },
    )
    return "$amount $label"
}

private fun splitInterval(secs: Int): Pair<String, IntervalUnit> {
    val value = secs.coerceAtLeast(1)
    if (value % 3600 == 0) return (value / 3600).toString() to IntervalUnit.HOUR
    if (value % 60 == 0) return (value / 60).toString() to IntervalUnit.MIN
    return value.toString() to IntervalUnit.SEC
}

private fun toSeconds(amount: String, unit: IntervalUnit): Int? {
    val count = amount.toIntOrNull() ?: return null
    if (count < 1) return null
    val factor = when (unit) {
        IntervalUnit.SEC -> 1
        IntervalUnit.MIN -> 60
        IntervalUnit.HOUR -> 3600
    }
    val secs = count * factor
    return secs.takeIf { it in 1..3600 }
}

private fun parseSlot(text: String): Int {
    val trimmed = text.trim()
    if (trimmed.isEmpty()) return SLOT_EMPTY
    val slot = trimmed.toIntOrNull() ?: return SLOT_INVALID
    return if (slot in 0..4) slot else SLOT_INVALID
}

private fun dotColor(outcome: WhitelistOutcome, colors: Po0Colors): Color = when (outcome) {
    WhitelistOutcome.APPLIED -> colors.accent
    WhitelistOutcome.REJECTED, WhitelistOutcome.ERROR -> colors.bad
    else -> colors.ink3
}

private fun outcomeLabel(outcome: WhitelistOutcome) = when (outcome) {
    WhitelistOutcome.APPLIED -> R.string.outcome_applied
    WhitelistOutcome.NOT_APPLIED -> R.string.outcome_not_applied
    WhitelistOutcome.DISABLED -> R.string.outcome_disabled
    WhitelistOutcome.REJECTED -> R.string.outcome_rejected
    WhitelistOutcome.ERROR -> R.string.outcome_error
}
