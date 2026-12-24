package com.follow.clash.models

import com.follow.clash.common.AccessControlMode
import com.follow.clash.PlatformSecrets
import com.follow.clash.platformSecretsFrom
import com.follow.clash.replayOf
import com.follow.clash.storedStateFrom
import com.follow.clash.usageRecordingFrom
import com.google.gson.Gson
import com.google.gson.JsonParser
import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Test

/**
 * `SharedState` is written by Flutter into `FlutterSharedPreferences` and read back here, so the
 * JSON spelling of every field is a cross-language contract rather than an implementation detail.
 */
class SharedStateTest {
    private val gson = Gson()

    @Test
    fun `only an old empty list on disk means both default routes`() {
        fun routes(fields: String) = storedStateFrom("""{"vpnOptions":{$fields}}""").shared.vpnOptions?.routeAddress

        assertEquals(listOf("0.0.0.0/0", "::/0"), routes(""""routeAddress":[]"""))
        assertEquals(listOf("10.0.0.0/8"), routes(""""routeAddress":["10.0.0.0/8"]"""))
        assertEquals(emptyList<String>(), routes(""""routes":[]"""))
        assertEquals(emptyList<String>(), routes(""""routes":[],"routeAddress":["::/0"]"""))
        assertNull(storedStateFrom(null).shared.vpnOptions)
        assertNull(storedStateFrom("""{"vpnOptions":null}""").shared.vpnOptions)
    }

    @Test
    fun `the adopted run reports the routes restored from disk`() {
        val sent = JsonParser.parseString(File("../../test/fixtures/vpn_routes.json").readText()).asJsonObject
        val options = sent["excluded"].asJsonObject
        options.add("routeAddress", options.remove("routes"))
        val restored = storedStateFrom("""{"vpnOptions":$options}""").shared.vpnOptions!!
        val reply = gson.toJsonTree(RunObservation(restored, 1234L))
        assertEquals(JsonParser.parseString(File("../../test/fixtures/vpn_run.json").readText()), reply)
    }

    @Test
    fun `a full payload round-trips including nested vpn options`() {
        val json = """
            {
              "startTip": "Starting",
              "stopTip": "Stopping",
              "currentProfileName": "Work",
              "stopText": "Halt",
              "onlyStatisticsProxy": true,
              "showStopAction": false,
              "vpnOptions": {
                "enable": true,
                "port": 7890,
                "ipv6": false,
                "dnsHijacking": true,
                "accessControlProps": {
                  "enable": true,
                  "mode": "rejectSelected",
                  "acceptList": ["a.b"],
                  "rejectList": ["c.d"]
                },
                "allowBypass": false,
                "systemProxy": true,
                "bypassDomain": ["example.test"],
                "stack": "gvisor",
                "routes": ["0.0.0.0/0"]
              }
            }
        """.trimIndent()

        val state = gson.fromJson(json, SharedState::class.java)

        assertEquals("Starting", state.startTip)
        assertEquals("Work", state.currentProfileName)
        assertEquals(true, state.onlyStatisticsProxy)
        assertEquals(false, state.showStopAction)
        assertEquals(7890, state.vpnOptions?.port)
        assertEquals(
            AccessControlMode.REJECT_SELECTED,
            state.vpnOptions?.accessControlProps?.mode,
        )
        assertEquals(listOf("0.0.0.0/0"), state.vpnOptions?.routeAddress)
    }

    @Test
    fun `the constructed default keeps every fallback Flutter relies on`() {
        val defaults = SharedState()

        assertEquals("FlClash", defaults.currentProfileName)
        assertEquals("Stop", defaults.stopText)
        assertEquals(false, defaults.onlyStatisticsProxy)
        assertEquals(true, defaults.showStopAction)
        assertNull(defaults.vpnOptions)
    }

    @Test
    fun `an empty document still yields the declared defaults`() {
        // Every SharedState parameter has a default, so Kotlin emits a no-arg constructor
        // that Gson uses instead of its Unsafe fallback. Losing a default on any one
        // parameter would silently turn the absent fields below into nulls.
        val state = gson.fromJson("{}", SharedState::class.java)

        assertNotNull(state)
        assertEquals("Starting VPN...", state.startTip)
        assertEquals("FlClash", state.currentProfileName)
        assertNull(state.vpnOptions)
    }

    @Test
    fun `the recording switch is the user's choice as Flutter saved it, on unless turned off`() {
        fun config(value: String) = """{"appSettingProps":{"trafficStatistics":$value}}"""

        assertEquals(true, usageRecordingFrom(config("true")))
        assertEquals(false, usageRecordingFrom(config("false")))
        assertEquals(true, usageRecordingFrom("""{"appSettingProps":{}}"""))
        assertEquals(true, usageRecordingFrom(null))
        assertEquals(true, usageRecordingFrom("{"))
    }

    @Test
    fun `a snapshot that still carries the switch reads as one without it`() {
        val state = gson.fromJson("""{"currentProfileName":"Work","trafficStatistics":false}""", SharedState::class.java)

        assertEquals(SharedState(currentProfileName = "Work"), state)
    }

    @Test
    fun `a partial document keeps defaults for the fields it omits`() {
        val state = gson.fromJson("""{"currentProfileName":"Work"}""", SharedState::class.java)

        assertEquals("Work", state.currentProfileName)
        assertEquals("Stop", state.stopText)
        assertEquals("Stopping VPN...", state.stopTip)
    }

    @Test
    fun `a null json document decodes to null so the caller can fall back`() {
        assertNull(gson.fromJson("null", SharedState::class.java))
        assertNull(gson.fromJson(null as String?, SharedState::class.java))
    }

    @Test
    fun `an access control payload without a matching mode decodes to null`() {
        val json = """
            {"vpnOptions":{"accessControlProps":{"mode":"unknownMode"}}}
        """.trimIndent()

        val state = gson.fromJson(json, SharedState::class.java)

        assertNull(state.vpnOptions?.accessControlProps?.mode)
    }

    @Test
    fun `the controller Flutter left in force is replayed, with its secret only while it is open`() {
        val state = storedStateFrom("""{"externalController":"127.0.0.1:9090","externalControllerCors":true}""")
        val secrets = PlatformSecrets(secret = "s", hostCredential = "u:p")

        val open = replayOf(state, secrets).getAsJsonObject("platform")
        assertEquals("127.0.0.1:9090", open.get("externalController").asString)
        assertEquals("s", open.get("secret").asString)
        assertEquals("u:p", open.get("hostCredential").asString)
        val cors = open.getAsJsonObject("externalControllerCors")
        assertEquals("[\"*\"]", cors.getAsJsonArray("allowOrigins").toString())
        assertEquals(true, cors.get("allowPrivateNetwork").asBoolean)

        val closed = replayOf(StoredState(), secrets).getAsJsonObject("platform")
        assertEquals("", closed.get("externalController").asString)
        assertNull(closed.get("secret"))
        assertEquals("[]", closed.getAsJsonObject("externalControllerCors").getAsJsonArray("allowOrigins").toString())
    }

    @Test
    fun `the first start after an upgrade replays what the old app left, controller included`() {
        val stored = storedStateFrom(File("../../test/fixtures/shared_state_before_replay.json").readText())

        val replay = replayOf(stored, PlatformSecrets(secret = "s", hostCredential = "u:p"))

        val platform = replay.getAsJsonObject("platform")
        assertEquals("127.0.0.1:9090", platform.get("externalController").asString)
        assertEquals("s", platform.get("secret").asString)
        assertEquals("u:p", platform.get("hostCredential").asString)
        assertEquals(true, platform.getAsJsonObject("externalControllerCors").get("allowPrivateNetwork").asBoolean)
        val legacy = replay.getAsJsonObject("legacy")
        assertEquals(setOf("selection", "options", "tailscaleInbound"), legacy.keySet())
        assertEquals("HK", legacy.getAsJsonObject("selection").get("Proxy").asString)
        assertEquals(true, stored.shared.vpnOptions?.enable)
    }

    @Test
    fun `a controller the new app saved closed stays closed beside the old app's setup`() {
        val stored = storedStateFrom(
            """{"externalController":"","externalControllerCors":false,
               "setupParams":{"selection":{},"host":{"externalController":"127.0.0.1:9090",
               "externalControllerCors":{"allowOrigins":["*"],"allowPrivateNetwork":true}}}}""",
        )

        val platform = replayOf(stored, PlatformSecrets(secret = "s", hostCredential = "")).getAsJsonObject("platform")

        assertEquals("", platform.get("externalController").asString)
        assertNull(platform.get("secret"))
        assertEquals(false, platform.getAsJsonObject("externalControllerCors").get("allowPrivateNetwork").asBoolean)
        assertNotNull(replayOf(stored, PlatformSecrets("", "")).get("legacy"))
        assertNull(replayOf(StoredState(), PlatformSecrets("", "")).get("legacy"))
    }

    @Test
    fun `the secret is read from the app's config and the login as it is stored`() {
        val secrets = platformSecretsFrom("""{"patchClashConfig":{"secret":"s"}}""", "u:p")

        assertEquals(PlatformSecrets(secret = "s", hostCredential = "u:p"), secrets)
        assertEquals(PlatformSecrets(secret = "", hostCredential = ""), platformSecretsFrom("{", null))
    }
}
