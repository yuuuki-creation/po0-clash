package io.github.yuuukicreation.po0clash.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import io.github.yuuukicreation.po0clash.R
import io.github.yuuukicreation.po0clash.core.RuleMatch
import io.github.yuuukicreation.po0clash.userMessage
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

@Composable
fun RuleMatchScreen(vm: AppViewModel, onBack: () -> Unit) {
    var input by rememberSaveable { mutableStateOf("") }
    var result by remember { mutableStateOf<RuleMatch?>(null) }
    var error by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    val run = {
        val query = input.trim()
        if (query.isNotEmpty() && !busy) {
            scope.launch {
                busy = true
                error = null
                val found = withContext(Dispatchers.IO) { runCatching { vm.engine.core.matchRule(query) } }
                busy = false
                found.fold(
                    onSuccess = { result = it },
                    onFailure = {
                        result = null
                        error = it.userMessage()
                    },
                )
            }
        }
    }
    ToolPage(stringResource(R.string.rule_match), onBack) {
        item {
            Column(Modifier.padding(top = 8.dp)) {
                OutlinedTextField(
                    value = input,
                    onValueChange = { input = it },
                    modifier = Modifier.fillMaxWidth(),
                    singleLine = true,
                    placeholder = { Text(stringResource(R.string.rule_match_hint)) },
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri, autoCorrectEnabled = false),
                )
            }
        }
        item { ActionRow(stringResource(R.string.rule_match_action), busy = busy, onClick = run) }
        error?.let { message ->
            item {
                Text(
                    message,
                    color = MaterialTheme.colorScheme.error,
                    style = MaterialTheme.typography.bodyMedium,
                    modifier = Modifier.padding(vertical = 8.dp),
                )
            }
        }
        result?.let { found -> item { RuleMatchResult(found) } }
    }
}

@Composable
private fun RuleMatchResult(match: RuleMatch) {
    val raw = if (match.rulePayload.isBlank()) match.ruleType else "${match.ruleType}(${match.rulePayload})"
    Column {
        if (match.host.isNotBlank()) {
            Text(match.host, style = MaterialTheme.typography.titleMedium, modifier = Modifier.padding(top = 12.dp))
        }
        if (raw.isNotBlank()) {
            Text(raw, style = MaterialTheme.typography.bodyLarge, modifier = Modifier.padding(top = 8.dp))
        }
        if (match.ruleIndex >= 0) ValueRow(stringResource(R.string.rule), stringResource(R.string.rule_match_index, match.ruleIndex + 1))
        ValueRow(stringResource(R.string.rule_match_proxy), match.proxy)
        ValueRow(stringResource(R.string.rule_match_mode), match.mode)
        ValueRow(
            stringResource(R.string.rule_match_ip),
            if (match.resolved && match.destinationIp.isNotBlank()) match.destinationIp else stringResource(R.string.rule_match_unresolved),
        )
        if (match.matchFallback) {
            Text(
                stringResource(R.string.rule_match_fallback),
                style = MaterialTheme.typography.bodyMedium,
                color = palette.ink2,
                modifier = Modifier.padding(vertical = 8.dp),
            )
        }
        if (match.chains.isNotEmpty()) {
            SectionHeader(stringResource(R.string.rule_match_chain))
            Text(match.chains.asReversed().joinToString(" → "), style = MaterialTheme.typography.bodyLarge, color = palette.accent)
        }
        val answers = match.dnsAnswers
        if (answers != null) {
            val fakeIp = stringResource(R.string.rule_match_fake_ip)
            SectionHeader(stringResource(R.string.rule_match_dns))
            if (answers.isEmpty()) {
                Text("-", style = MaterialTheme.typography.bodyLarge, color = palette.ink2)
            }
            for (answer in answers) {
                val mark = if (answer.fakeIp) " ($fakeIp)" else ""
                Text("${answer.recordType} ${answer.data}$mark", style = MaterialTheme.typography.bodyLarge)
            }
        }
    }
}
