# Architecture

## Core Integration

The Core is Concord, the Rust core in the `concord/` submodule (see Concord Core below). It runs inside the app
process on Android and as a separate process on the desktop.

Android:

- The JNI surface is the five entries of `Mobile` (`openSession`, `sendFrame`, `closeSession`, `setPlatformHost`,
  `adoptFd`) over Concord's C ABI, and `NativeCore` is its only caller. Lifecycle commands cross the
  `${packageName}/service` MethodChannel to `ServicePlugin`; Dart reaches the Core session through `FfiFrameChannel`.
- Flutter runs the UI isolate on Android's main thread (3.47 merges the two and ignores the opt-out in release), so
  main-thread work anywhere in the process, the Core's included, costs frames. Only sending to Dart needs that thread;
  a `MethodChannel.Result` may be answered from any thread. `Core.forceGC` (called from
  `onLowMemory`/`onTrimMemory`) sends `core.releaseMemory` on its own call, and `NetworkObserver` refreshes DNS on its
  own looper.
- `CoreLib` closes its Core session exactly once. A session that ends under a connected Core reaches `CoreManager`
  through `crashes`, as a desktop disconnect does.
- Because the Core is in the application process, application RSS already includes Core memory.

Desktop:

- `native`'s `ipc` module is only a byte pipe (a Unix domain socket on macOS and Linux, a named pipe on Windows). Dart
  owns the transport state, RPC correlation, process ownership and lifecycle convergence above it, and the mutual HMAC
  that proves both ends hold the session token (`IpcHandshake`) runs in Dart before `TransportConnected`; the Core side
  is `concord_ipc::initiate`.
- Unix sockets live in `<base>/FlClash/<128-bit hex>.sock`, where `<base>` is `$XDG_RUNTIME_DIR` on Linux only if it
  is `/run/user/<uid>` (otherwise `/tmp`, which the Helper's strict namespace requires) and `$XDG_RUNTIME_DIR` or the
  system temp directory on macOS; `ipc/access.rs` creates that directory `0700` and refuses one that is not the app
  user's alone.
- `CoreService` only wires the transport, launcher, lifecycle, RPC client and crash bridge together; lifecycle logic
  belongs in `lib/core/desktop/`.
- One `IpcCoreTransport` lives as long as the lifecycle: `open()` after a failure binds a new server, and `reset()`
  drops the server and with it the connected peer, which the server cannot drop on its own. Subscribers therefore never
  resubscribe, and a connection generation is never reused. A connection that ends on an I/O error is a disconnect
  carrying that error; failed means the server itself is gone. `connection` is the single answer to "which peer is
  connected now". A write for a given generation (`sendTo`) carries the native id its connected event named, and the
  server refuses it unsent once another peer has taken the outbox, though Dart has not yet seen that peer's events.

## DNS, NTP and Sniffer Overrides

A URL or file profile brings its own sections; a custom profile brings none. The app's DNS page
(`PatchClashConfig.dns` with `dnsOverrideKeys`) is written over the DNS of every URL and file profile, and offers only
`DnsOverrideKey.normalProfileKeys`: keys that name nothing of a profile's own, because a subscription's groups and rule
sets change with every update. A custom profile keeps all three sections in `Profile.overrides`, a `ProfileOverrides`
stored as JSON in the `profiles.overrides` column, with every key available, and NTP and sniffer exist nowhere else.
`setupState` resolves `SetupState.overrides` by profile type, intersecting the app-wide keys with the normal set, and
`recipePatchOf` in `lib/common/recipe.dart` turns whatever it is handed into patch entries; there is no on/off toggle, a
picked key is the override.

Each `*OverrideKey` names one Clash key, with `parent.field` paths for nested maps, and covers every yaml key of the
matching Concord section; `test/models/{dns,ntp,sniffer}_override_test.dart` read `concord/schema/config-schema.json`
and fail when a core bump adds or drops one. `overrideJson` builds the fragment in model order and writes every picked
key as it is, empty included, for every profile type: an emptied entry clears the profile's value, and a key the core
refuses empty, such as `nameserver`, or `proxy-server-nameserver` under `respect-rules`, fails the config in the core.
Only removing an entry, or dropping its line in quick edit, takes a key off.
Each picked key replaces its value whole, a policy map included; only the fields of `fallback-filter` and of the sniffer's
`sniff` are picked one by one, so a partial fallback filter keeps the profile's other filter keys. For a profile whose
`dns.enable` is not true, a conditional entry first replaces the whole section with `defaultDnsSection`, the DNS
ClashMetaForAndroid gives such a profile (fake-ip, its filter list, plain nameservers and the system's): with DNS off,
mihomo answers every TUN-hijacked query with an error. The default stays apart from the model defaults, which carry no
preset of the app.

An added key starts from the spec's `defaults` through its `OverrideField.reset`, and those defaults are mihomo's: a key
starts at the value mihomo parses without it, presets included, such as the nameservers, fake-IP range and filter, and
NTP server of `DefaultRawConfig`. A key mihomo leaves unset, such as `listen` or a sniff protocol's ports, starts empty,
which the core reads the same as the key being absent. The fallback filter's GeoIP code also starts empty, for the user
to choose, but there an empty value replaces mihomo's `CN`. mihomo sniffs a protocol listed without ports on that protocol's standard port, which the page shows as
the default. The tests above pin the defaults against `DefaultRawConfig`. A spec that mixes in `OverrideQuickEdit` gets
quick edit, which opens `overrideYaml` in an `EditorPage` and rebuilds the key set from the document through
`applyOverrideYaml`, rejecting keys outside the section and values the model cannot hold.

Sniffer and NTP overrides exist only for a custom profile, whose source the app writes without either section, so
the patch has no profile value to merge with. The patch writes a sniff protocol at its upper-case key and does not
fold a deprecated `sniffing` list, which is sound only while no source it patches has a sniffer section: offering
sniffer overrides to a URL or file profile first needs the Core to normalize the sniffer keys a recipe patches, or
a lower-case `tls` stays beside the override and a `sniffing` list loses its other protocols. A `rule-set:` key of a custom profile's DNS policy counts as a use of that rule provider, so
`_resolveInjectedProviders` injects it like one a rule names. A Developer build forces `write-to-system` off on whatever `ntp`
section reaches the core, because setting the system clock is a host change; the Concord engine also drops
it on Android, where the seccomp policy kills the process for `settimeofday`.

TUN is the exception to covering the raw struct. The network settings own only `Tun.coreJson` (`enable`, `device`
and `auto-route` always on), spread last over the profile's section and patched again on every
`updateConfig`, so `TunOverrideKey` offers only keys outside it that work in FlClash's TUN. Its keys exist app-wide
(`PatchClashConfig.tunOverride` with `tunOverrideKeys`, listed in the network page's TUN section as `OverrideEntry`
rows and added from its last row, as a custom group's options are) for every profile, and per custom profile, whose own keys `ProfileOverrides.overAppTun` lays over the app-wide ones. MTU,
congestion control, strict route and the route lists are such keys on desktop, so a profile's own values apply unless
picked; Android's TUN rows keep them in `Tun`, which its VPN service starts from, and a config saved before the move
carries values changed from their defaults into picked keys. `bypassPrivateRoute` stays a network setting: the patch
appends the private ranges to whatever `route-exclude-address` results. `dns-hijack` is a key too: the patch writes
`any:53` beneath the overrides, so a profile's own value never applies, a picked key replaces it, and the key starts at
that value. A key sing-tun reads on some platforms only is listed only there
(`_isRead` in `lib/views/config/tun.dart`): strict route on Linux and Windows, the interface, user ID and port filters
on Linux. Concord runs one userspace stack, takes Linux offload whenever it can and loads no geodata files, so
FlClash offers no TUN stack, GSO or `geodata-loader` and drops them from a saved config. Route address sets are left out: sing-tun applies them only through `auto-redirect`.
`test/models/tun_override_test.dart` fails if a key comes to overlap `Tun.coreJson`. Android starts its VPN without
the section, so TUN is listed on desktop only. Being a part of the section, the page has no quick
edit; see Quick Edit.

A custom profile's overview keeps rows for rules, providers and DNS, which every custom profile runs on, and puts the
dialer proxies, NTP, sniffer and TUN behind a single "more" row, which opens a page listing them with their states.
Both lists are the same grouped rows, glyph, title and state, ending in a chevron. Another rarely changed section joins
the "more" list rather than taking a row of its own.

Every page is an `OverrideView` over an `OverrideSpec` from `lib/views/config/override.dart`. The spec supplies the
section's keys, labels and fields; its `OverrideTarget` is where the model and keys live, `PatchOverrideTarget` for the
app-wide DNS and `ProfileOverrideTarget` for a profile. Another overridable section is a spec, not a copy of a page.

A config from a release that still had the `overrideDns` toggle keeps, through `Config.fromJson`, the normal keys of
an on toggle and none of an off one. That release had no custom profiles, so its app-wide NTP override is dropped.

## Listener Exposure

The Core makes every profile from a recipe (Concord's `compose`, `docs/usage.md` in the submodule): the source file,
what the source may set, its script and the patch `recipePatchOf` writes over the result. The patch writes `mixed-port`,
`allow-lan` and the other ports into every profile. With `allow-lan` off, mihomo's `genAddr` binds each listener to
`127.0.0.1`. The external controller is the host's alone: a host-driven Core takes it from `HostSettings` and never opens
one a profile names, `external-controller-tls`, `-unix` and `-pipe` included.
A URL subscription's recipe holds the source to what it may set (`sourceRecipeOf`): `system: false` drops `iptables`,
its NTP system time write and `tls.custom-certificates`, and `inbounds: false` closes the extra inbounds `listeners`,
`tunnels`, `ss-config`, `vmess-config` and `tuic-server`, `dns.listen` and the source's own ports. The user can trust
one subscription (`Profile.trustInbounds`, off for new and existing profiles), which sends `inbounds: true`. When an
apply drops inbounds, the Core counts them in its compose report and `ignoredInboundsProvider` carries the count to a
banner that opens the profile's settings.

A local file or custom profile is trusted: outside a Developer build it keeps those inbound keys, `iptables`,
`dns.listen` and `ntp.write-to-system`. Extra inbounds can bypass the app's LAN and authentication settings, and a TUN
listener can change routing independently of the app's TUN toggle. These network and clock effects are an accepted
boundary for a config the user wrote or trusted; they are not treated as arbitrary filesystem modification. A custom
profile, and the empty one an app without a profile runs, is a source the app writes to `profiles/sources`. A Developer
build sends every recipe with `host-effects: false`, which turns off the extra inbounds, iptables, DNS listening, NTP
system time writes, TUN and the controller of every profile, trusted or not.

The editor completes a key, proxy type, group type or rule type only where Concord applies it (T0 or
T1): `lib/features/editor/generated/concord_tiers.dart` carries the tiers of `concord/schema/config-schema.json`, and
after a Concord bump `dart run tool/generate_concord_tiers.dart` rewrites it, which `test/features/clash_schema_test.dart`
checks. Fields the schema has no tiers for, inside proxies and listeners, are listed by hand.

An open external controller always has a secret, because mihomo serves a controller with an empty one to every local
user and, through CORS, to any page the user visits. `PatchClashConfig.secret` is that secret and it belongs to FlClash,
as the address does: every apply carries it as `HostSettings`, which a hosted Core takes over any a profile names, and
`ConfigPatch.host` hands the same value
to a running Core, which restarts the controller when it changes. `ensureControllerSecret` keeps the pair consistent
(an open controller gets a generated secret, a closed one drops it, so every opening rotates it) and runs where a
config enters the app: the settings toggle, startup, and `writeConfig` for a restored backup. `effectiveConfigOf`
reports a controller without a secret as closed, and `hostSettingsOf` independently closes it without a secret
or in a Developer build, so a writer that skips `ensureControllerSecret` opens nothing. The settings page shows the secret in
an editable row, which refuses an empty value.

The loopback listener takes local connections without authentication by default: mandatory credentials would lock out
every external local consumer a proxy client exists for. The binding only guarantees traffic originates on the device;
it does not isolate programs already running there, so on Android any app holding `INTERNET` can use the proxy and learn
the outbound IP. The opt-in answer is the local authentication setting (`NetworkProps.authentication`), which spans
four paths that must stay in sync: the recipe's patch writes the credentials into `authentication` and force-clears
`skip-auth-prefixes` so a profile cannot silently exempt loopback; `ConfigPatch.authentication` applies the same list
to a running core; `FlClashHttpOverrides` sends the credentials with the app's own proxied requests; and `sharedState`
withholds the Android VPN system proxy declaration because `ProxyInfo` cannot carry credentials (TUN still captures that
traffic). Desktop system proxy is deliberately not gated — dropping it would leak traffic direct, so the setting's
description tells users to supply credentials manually instead.

### Local Trust Boundary

The Windows Helper answers only a connection whose client process runs under the owner SID it was installed for;
the Linux Helper only the owner uid. A setuid Core is executable by `root:admin` (macOS) or the installing user's primary
group, so its boundary also includes every member of that group, not just the installing account. Profiles cannot choose
a controller address, a secret or alternate controllers. Another account outside those permissions, a subscription,
or a remote party reaching the privileged Core's control or filesystem APIs is a vulnerability.

A process running as the same account is not stopped. It can ask the Helper to start the Core
against a socket or pipe it owns, or run a setuid Core against a port it listens on, and so become the host that drives
a privileged Core: `core.init` chooses the home directory every path check anchors on, and `profile.preview` and the
source and script of a recipe read any path.
The Core connects to whatever address it is given and cannot tell that host from FlClash. An account check cannot
distinguish it from a same-account process that can already read FlClash's memory and files. This remains a user-to-root
or user-to-SYSTEM privilege escalation, not a complete security fix. An open external
controller is inside the same boundary: its secret is stored under the account.

Closing the same-account case requires limiting what a hijacked Core can do. Keeping the main Core unprivileged and
moving host changes into narrow platform helpers requires architectural work, but need not introduce repeated prompts
or remove ordinary proxy functionality. Features that require additional privileges, such as identifying other users'
processes, need platform-specific handling. Descriptor-based filesystem confinement can preserve ordinary managed
paths; intentional external symlink targets need explicit allowed roots. These changes have not been implemented.
Account authentication, a private socket directory or a symlink check at configuration time does not remove the
privileged filesystem operations available to the host. Changes must not widen access to those operations.

One platform surface is deliberately left as a documented exception rather than gated out:

- Android's `QuickActionActivity` (`${applicationId}.action.{START,STOP,TOGGLE}`) stays exported without a caller
  permission or per-install secret so third-party automation tools (Tasker, MacroDroid, external shortcut launchers) can
  start, stop or toggle the tunnel. Its reach is bounded to toggling the user's own configured profile through
  `ServiceState`; it carries no configuration input and exposes no app data.

### Interface Name Modes

The same task also writes `interface-name` per `PatchClashConfig.interfaceNameMode`: `clear` (default) forces it empty so a
subscription's value cannot survive into the generated profile, `follow` leaves whatever the profile YAML already has, and
`custom` writes the user's `interfaceName`. The Core ignores `interface-name` on Android, so `NetworkListView` in `lib/views/config/network.dart`
shows the mode picker and text field only on desktop.

### Network Settings

`Tun` holds what Android's VPN service starts from: the switch, device, `mtu`, the `congestion-controller` of
Concord's userspace stack and the route lists. The desktop TUN takes only `Tun.coreJson` from it, written over the
profile's `tun` section; MTU, congestion control, strict route and the
route lists reach it as TUN override keys (see DNS, NTP and Sniffer Overrides). `test/models/tun_test.dart` keeps every
`Tun` key a key of the Core's `tun` section (`concordKeys('tun')`) and pins what `coreJson` sends.

`NetworkProps.bypassPrivateRoute` adds `privateRouteAddress` to the excluded routes, through `TunExt.excludedRoutes` on
Android and the recipe's patch on desktop. VpnService can only add routes before Android 13, so
`Tun.vpnRouteAddress` cuts the exclusions out of the routes with `subtractCidrs` and lists every family it routes;
`VpnOptions.addRoutes` installs the final prefixes, so an empty list adds no routes and two /0s route both
families. A config saved with the old `routeMode` keeps its
choice: `bypassPrivate`, which ignored the route list, loads with the flag on and the list cleared, and `config` with
the flag off. No stack in the vendored sing-tun reads `endpoint-independent-nat`, so it is not offered. Android builds
its TUN from the VpnService descriptor, so only MTU and the congestion controller reach it,
through `VpnOptions` and the `mtu` and `congestionController` of `tun.start`; the VpnService builder takes the same MTU.

The TUN fields start at mihomo's own defaults, and a saved zero MTU or empty congestion controller, which mihomo reads
as those defaults, decodes to them. The outbound rows are plain settings written over every profile, and changing one
re-applies the profile; keep-alive is forced off on Android, and only Linux honours `routing-mark`.

## HTTPS Decryption

MITM is implemented in `concord/crates/mitm`, a config section like `sniffer`, so every inbound is decrypted. It decrypts what its hostname list names: the domain of the connection, or the one fake-ip or redir-host
gave its address out for, or for an address alone on 443, the server name in the ClientHello. Its upstream
connections are matched by the rules and tracked like any other. It reaches the server before it answers the client's
handshake: a server the rules reject, or one that cannot be reached or verified, leaves the connection to the tunnel as
if its host were not listed. Servers are offered HTTP/2 on every connection but one an upgrade needs, which the
transport learns from the request context it dials with; clients are offered it only with `h2` on, as in Surge, and a
client that offers nothing the engine speaks is relayed as is. gRPC bodies are never rewritten, so their framing and
trailers pass through.

Turning a module on asks first when it declares scripts or when the Core's read of it sets `asksConsent`: it changes
network settings, skips certificate verification for some hosts, or sets client source addresses
(`answerMitmModule` in `lib/features/mitm/module_editor.dart`). A module that cannot be read asks too. The answer is
kept in `MitmModule.accepted`: an update that makes a module start asking turns it off unless the user accepted it, and
moving a module to another URL forgets the answer.

## Lifecycle Ownership And Convergence

### Shared Flutter Layer

`CoreController.start()`, `restart()`, and `close()` are the only shared lifecycle facade. `close()` is terminal;
callers must not try to reuse a closed platform implementation.

`CoreAction` in `lib/providers/actions/core.dart` owns the user-facing Core status, and `SetupAction` in
`lib/providers/actions/setup.dart` owns what runs on the Core, restarts (`setup_restart.dart`) included:

- `startCore()` publishes `connecting`, starts the platform Core, publishes `connected`, then initializes Core state. A
  startup error publishes `disconnected` and displays the error.
- A TUN failure changes only this run's effective value, never the saved setting. `tunAuthorizationStateProvider`
  holds where the run stands (`TunUnasked`, `TunAsking`, `TunGrant`, `TunDisabled`); it is kept alive, not persisted,
  and only `SetupAction` writes it. A refused authorization (`AuthorizeCode.error`) and a TUN fault from the Core
  (`CoreManager._onEngineStatus`, desktop only) both end in `disableTunThisRun`. The TUN value sent to the Core is
  the saved setting and `SetupAction._admitsTun(session)` together: a grant, a session the
  grant holds for (a grant that needed a restart holds only for Cores launched after it, by `launchEpoch`), and, where
  the Helper grants TUN, a session the Helper runs. Full applies and patches both take the session first and write to
  that connection only (`generation`, which the native outbox checks as it queues the frame; a replaced one fails
  `session_superseded` unsent). On desktop, with no session committed, nothing is written:
  the config waits for a restart in progress, or fails when there is none. Once disabled,
  `requestAdmin` passes without asking again, and the failure banner shows when it flips. Only one request is out at a
  time: TUN turned on again while one is out, even after a fault disabled it, waits on that request, whose answer or
  exception is settled once, by its own caller. The dashboard, settings and tray switches show the saved
  `tun.enable` option. The tray and hotkey toggle that option, and the mesh page uses it for the TUN off note.
  The color tray icon follows the TUN value in `updateParamsProvider` for this run.
  Disabling TUN for this run stays internal. Only the banner reports the failure. All switches write through
  `SetupAction.setTun`. Turning TUN off and back on retries authorization, as does restarting the app.
- `SetupAction.restartCore()`, which `CoreAction.restartCore()` forwards to, coalesces overlapping callers behind one
  worker and one `CoreRestart`; every caller waits for its final result. `CoreAction` takes part only to replace the
  Core (`_relaunch`) and to show a restart that threw as stopped (`_markStopped`). What is pending is one step:
  nothing, a reapply, or a fresh session; a fresh session outranks a reapply. The lifecycle revision a grant's session
  must have been launched after is kept in `TunGrant.freshAfter`, not in the step. A close issued while the
  lifecycle restart runs supersedes it, which ends the worker. Each fresh desktop session restores listeners for
  the latest running request at preload. A reapply on that session does not open them again.
- A desktop Core being replaced or initialized can refuse listener commands. `_acrossRestart` retries a refused
  command once after the restart ends, provided the request is still current. Commands the restart itself awaits
  bypass this retry. Android resumes by revision and consumes an explicit VPN restart at dispatch.
- A grant is claimed in the step that publishes it (`requestAdmin`'s `onGrant`). One the committed session cannot use
  asks the running restart, or a new one, for a fresh session there and then, and the apply or patch returns
  `SetupNeedsFreshSession`, which a caller out of the setup queue waits on and the restart's own apply leaves to the
  worker. One the restart's own apply makes for a session that can use it is that restart's too. A restart that
  does not succeed takes back the grants it holds before it reports, and no later one.
- An initializing run lives until the one that began it ends it (`_endStart`, rollback included), and bootstrap's
  `initStatus` waits for that. A restart applies the run under way or begins its own, which it ends before it
  reports.
- When the TUN is on and the Helper grants it (authorized this run, or its service registered: the unit file on
  Linux, the service key on Windows unless it is disabled, marked for deletion, or not the command line `install`
  writes: the Program Files copy with `--owner-sid`, which an older Helper registered from the app folder lacks; an
  ImagePath or Program Files it cannot read keeps the key counted), a
  launch waits for the Helper within `waitForHelperService`'s deadline, which also bounds each probe's read of the
  Core manifest. The
  launch asks `SetupAction.helperDemand` once and its session keeps the answer: the grant, or the installed Helper. A
  session that needed the Helper and runs direct fails the TUN authorization the usual way and runs on without it,
  unless what it needed the Helper for has changed since.
- The provider is an orchestration and presentation layer, not a process owner. Platform lifecycle code remains responsible
  for determining whether a Core process/service is actually running.

Application exit is centralized in `SystemAction` and `SystemExitCoordinator`:

1. Optionally save config and clean up DNS, system proxy, and tray resources in parallel.
2. Close the desktop window.
3. Call terminal `CoreController.close()`.
4. Exit the application exactly once.

The coordinator is idempotent, continues later cleanup steps after an earlier error, preserves the first error for the
caller, and uses a three-second watchdog as an emergency application-exit path. `Application.dispose()` and
`CoreManager._onCrash()` do not independently destroy Core; this avoids competing shutdown owners.

### Applying Setting Changes

A changed setting is patched live through `ConfigPatch`, re-applied with the profile, or, for the Android VPN, left
to a restart the user confirms. [setting-changes.md](setting-changes.md) says which path each setting takes and how to
choose one for a new setting.

### Desktop Lifecycle

`DesktopCoreLifecycle` is a latest-desired-intent reconciler, not a queue that blindly executes every request:

- Public intents receive monotonically increasing revisions and want the Core running, stopped, or closed. A restart
  is a running intent that only a session newer than itself satisfies.
- The lifecycle owns at most one Core, in one of three forms: none, a live session, or a leftover lease, which is a
  process still to be stopped. One worker reads the latest intent, takes one step toward it, and repeats until the
  owned Core matches; every lease is stopped through the same release step. A crash only marks the session as a
  leftover, and the worker cleans it up.
- A `DesktopCoreFailure` names the phase it arose in: `idle`, `starting`, `running`, `stopping`, or `closed`.
- A completed command reports `applied`, `coalesced`, or `superseded`, allowing callers and tests to distinguish a command
  that won from one satisfied or replaced by a newer compatible intent.
- Startup generates a 128-bit lowercase hexadecimal session ID and resolves a launcher, which may wait on the Helper's
  readiness probe; only then does it reset a transport that still holds a peer nobody owns and open it, so a peer that
  connects while the launcher is resolved is never taken for the Core. It then hands the session ID to the transport
  (`expectSession`, one use), launches Core with it on the child's standard input, and accepts the authenticated peer
  the transport holds once the launcher has returned. The connection timeout starts there, so a slow launch does not
  use it up, and a Core that connected and died during the launch is never accepted. Windows additionally verifies that
  the named-pipe peer PID equals the process PID returned by the Helper lease. The session becomes `running` only once
  the Core answers hello (`greet`), and is committed in one step only if the intent still keeps it and the transport
  still holds the same connection.
- Each running session retains its process owner, lease, PID, session ID, and transport connection generation. Stop
  needs the process exit confirmed; if the transport still holds a peer one event-loop turn later, the lifecycle resets
  the transport rather than wait for a disconnect that may never come.
- A lease whose exit is unconfirmed stays the leftover Core. Every later intent releases it first and fails until that
  succeeds, preventing two Core instances from being treated as the active session. Terminal close may continue on a
  best-effort basis because the application is exiting, but only after a forced stop: `stop(closing)` that does not
  confirm the exit, or throws, is followed by `stop(kill, force: true)`, which a direct lease turns into SIGKILL by the
  recorded `Process`. The two budgets (`DesktopCoreTimeouts.closing`, `kill`) add to 2.5 s from the start of the Core
  step; `SystemAction.exitWatchdogDuration` counts 3 s from the start of the whole exit and ends the application
  regardless, so the steps before the Core's decide how much of the second stop it leaves. A Helper-owned Core is not killed from
  the UI; it ends with its IPC host, its Job Object or cgroup, or the Helper's next `/start`.
- An unexpected disconnect or transport failure while running is converted to `DesktopCoreFailure`, the owned process is
  cleaned up, and `CoreService` emits a Core crash event for the normal UI recovery path.

Direct launch is used on macOS, inside an AppImage, and as the Windows/Linux fallback when the privileged Helper is not
ready. When the Helper is ready, it owns the Core child and Dart owns it through a session-scoped lease.

### Android Service Lifecycle

Android publishes the service state to Flutter on the service observation EventChannel.

- `ServiceStateMachine.publish` samples intent, policy pause, current controller, transition, held run and failure
  under the intent lock. The tile takes the phase from that publication. The platform thread rechecks the attachment,
  listener, publication and service ownership before sending. A replaced handler rejects commands, including syncs.
  Submitted jobs stay with the host. A stop report carries only the operation and controller numbers to their
  original live attachment. Failures travel with the observation.
- `SetupAction` accepts increasing snapshots for the current listener after the host has seen the issued commands.
  The switch anticipates a tap visually and merges further start taps until confirmation. A confirmed intent allows
  an immediate stop. Only a held run supplies the clock, start time and actual options. A policy pause keeps the
  switch on. Unknown observations retain the last display and HTTP routing choice while Flutter resubscribes.
  SSID changes still submit conditional pause and resume requests for the host to check.
- A disconnected Dart session leaves a live service running. The main action stops it. The error card reconnects
  Dart and a same-mode adoption keeps the run clock. App HTTP keeps the local proxy through disconnection and
  listener startup, with the usual direct path before startup and while paused.
- A stop can withdraw consent before configuration returns. Idle edits need a settled observation and no pending
  stop receipt. The binding stays visible through listener release. Each submitted job also counts until it
  finishes, including a failed setup that never bound. Stopping an unbound offer or claim also counts through
  service and listener cleanup. Only a submitted successor can take over that work. Stops never wait for setup.
- Flutter sends `claim` before reading options or building a profile. The service channel takes intent changes
  immediately. A conditional rollback checks the current controller. Once the host has taken a start,
  `restore` waits for that job across setup, consent and establishment. Only the observing channel still attached to the
  same request may take over its committed run. Flutter waits outside the listener queue.
- `ServiceState` owns the latest `RunRequest` and the shared configuration. Identity checks discard obsolete work.
  `startPreparationLock` serializes permission/setup preparation and `transitionLock` serializes actual service
  transitions.
- `RunState` is derived, never assigned by a step: `ServiceStateMachine.publish` computes it from the transition in
  flight, the latest intent, and `runtime`. A service that is up under a stop intent reads `STOPPING`, a start still
  waiting on a permission reads `STARTING`, and `STARTED` needs both a running intent and a runtime. The same `publish`
  projects `TileState` for the tile from the same inputs, and `restore` reads the same `runtime`. The two projections
  are separate flows delivered on their own, so a collector of one can briefly see a newer value than the other.
- Each fact about a run has one owner. `ServiceStateMachine` holds the newest intent, the committed `runtime` (which
  run, the options it runs on, since when, and the request it `satisfiedBy`) and the published state; `ManagedRuns`
  holds what a service took for a run and whether it has ended it; `ServiceRunner`'s binding holds whether it was ever
  lost, which a reconnection does not undo.
- `ServiceRunner` (plain Kotlin; `ServiceController` only supplies the Android binding, `stopService` and the Core's
  listener through `ServiceSystem`) owns exactly one binding, selects `VpnService` or `ProxyService` from the run's
  `ServiceMode`, binds with a five-second connection timeout, and starts each run as a `RunId`: a per-process random
  generation and a serial. Everything that changes the binding runs inside the machine's transition lock. A binding
  being replaced loses its say before it is torn down, so its loss during the teardown cannot refuse the new start.
- The machine's one short lock covers taking an intent, committing a run, adopting it, dropping it and publishing, so
  none of them can land between another's check and write; nothing long runs inside it. A start asks whether it is
  still wanted before it starts the service, again before the Core is handed the tunnel, and a last time when it is
  committed, so a start superseded on the way hands over nothing and commits nothing: a newer start brings up its own
  run and only adopts one already committed. A run counts only while the service still holds it on a binding never
  lost, and replies, `restore` and the published state all read it that way. A revoke or a lost binding drops
  `runtime`, settles the request it satisfied and publishes before it returns; releasing what the run held waits for
  the transition in flight. The tile collects the state on
  `Dispatchers.Main`, never inline, so its `updateTile` call runs after the lock is left.
- While a VPN run is published, `ServiceState` watches `engine.state` through the service's Core session. The
  snapshot covers a TUN stack that failed before subscription. A lost session reopens the watch. Only a TUN
  fault for the still-held run takes the revoke path, which withdraws the run and lets the normal stop release
  the service and its notification. Flutter displays the reason from the matching service observation. A raw
  engine event has no Android run ID and cannot decide which service to stop.
- Both services keep their run in `ManagedRuns`. `end()` (a stop, a revoke, `onDestroy`) ends the run at once,
  without waiting for a start in flight, and then releases only what that run took: its modules and the tunnel the
  Core holds. A tunnel opened for a run ended or no longer wanted meanwhile is discarded, never handed to the Core.
  Closing `CoreLib` only ends Dart's own Core session: Android keeps an
  established `VpnService` alive through its own connection, so a binding dropped on exit left a tunnel that was
  reported as running but that neither a stop nor a revoke could reach.
- `quickSetup` applies the config. Only `ServiceRunner` explicitly opens the Core's listeners, after the service
  accepts the run and before commit. A failed commit releases the binding and closes the listeners. Stopping
  also closes them for proxy-only runs, which have no tunnel to close. A failed start reconciles the service even
  if no runtime was committed. Flutter may already be gone when that happens.
- `publish` reports `STARTED` only while the run still counts and `runtime.satisfiedBy` is the newest request,
  so a run the service has already ended is never announced; a run that an older request
  brought up reads as `STARTING` until the newest one adopts or replaces it. A run request reads as `STARTING` until it
  is settled, even with nothing running, so the tile never offers a stopped toggle while a start is on its way. A
  restart (`StartKind.RESTART`) is one request: it stops and starts inside a single transition.
- `VpnOptions` reach the service through `SharedState` only. Flutter syncs before its `start` or `restart` command, and
  a new run is established with the options last synced when that command arrives. A start on a run of
  the same mode reuses it without restarting, through the one test (`ServiceStateMachine.adopt`) both the repeat and the
  adoption take. A VPN banner restart names the expected RunId and controller. Only a live match exchanges
  the native intent at delivery. The command gets its own operation number and retains the controller so that
  a pause or conditional rollback can still reach the run after a lost reply.
- Every `SharedState` sync is the whole state, applied on the platform thread as it arrives or rejected when it fails
  to parse. A start from preferences takes the last sync, and the stored preferences only when there was none.
- The service channel keeps state snapshots apart from commands. `SharedState` carries only fields where the newest
  value is all that counts and a replay changes nothing, and `syncState` answers once the sync is applied. A switch
  with a side effect the caller must know took effect is its own command, answered once carried out and sent only
  after the one before was answered, as `setUsageRecording` is for traffic statistics.
- Each explicit start gets a new request. A stable run keeps its previous owner until adoption, so its revoke
  cannot cancel the new preparation. A read failure can adopt that run with its actual options. A stop clears
  `satisfiedBy` immediately. That run awaits teardown and cannot be adopted, even if superseded before teardown.
- Generic service creation/destruction is lifecycle evidence, not user intent. New commands must flow through
  `ServiceStateMachine`'s named entries (`claimStart`, `take`, `pause`, `resume`, `restore`, `restart`, `requestStop`) or the
  explicit system-action handlers instead of inferring intent from a callback.

Quick Settings, notification, revoke, and Always-on VPN paths converge on the same owner:

- The shortcut and broadcast callbacks submit the intent before queuing work. With an engine attached, the
  service channel wakes `AndroidManager`. Its `take` consumes the current offer once. Rejection only releases the
  original unanswered offer. Detaching releases that channel's pending work. Submitted starts belong to the host.
  Without Flutter the machine takes one shared state snapshot and prepares the Core itself.
- Boot restoration uses the final options to check VPN permission silently before native setup. That operation
  follows the offer through its first policy pause. An ordinary start can replace it and ask for permission.
  A boot broadcast never replaces an existing request. Committing the first run ends boot preparation.
  Such a start only runs the takeover on the config last applied, host settings included, and checks the MITM CA
  against the device's stores itself (`withTrustedCa`), so a CA the user removed is not decrypted under; what
  needs the app, such as pausing on an excluded Wi-Fi or updating subscriptions, rule sets and modules, waits until
  it opens.
- An engine that attaches to a run the service already has, started that way or outliving the last engine, adopts it:
  `SetupAction.initStatus` restores the md5 of the config.yaml the Core last accepted and pushes the profile only when it
  now builds differently. Every apply, the same config included, builds new proxies and groups with no test results,
  so a url-test group restarts on its first member, or its pinned one, and moves to the fastest once a health result
  lands (`url_test_pick`); that move advances the route, and the dashboard's exit and service checks run again.
- A stop never needs Flutter. `handleStopAction()` stops the service natively whether or not an engine is attached, so
  the tile, the notification action and a revoke work even when Flutter's own idea of the state is wrong.
- The machine associates the current request with its service channel and Flutter revision. A native stop,
  failure, revoke or binding loss reports `stopped` only while its stop still holds. `AndroidManager` forwards
  the report to `SetupAction.resetTrafficOnServiceStop` for a single statistics reset. A successful restart reply
  can separately reset counters before a terminal report. Neither path waits for the Core to write counters.
  Failure banners come from matching current observations. Resuming requires the accepted predecessor, so a
  native stop wins even before Flutter sees it.
- Bootstrap and Core restart retain the config task through apply. Another start can take over its target up to
  preload. Once preload takes that target, a later start proceeds independently. A failed apply rolls back only
  its own target, following accepted policy changes. The listener queue orders the short receipts and this
  handoff. Android reads options and awaits the run outside the queue. Desktop sends settle inside the queue
  and can retry across Core restart.
- Android may create an Always-on `VpnService` through `onStartCommand()` without FlClash's bound-service path. The service
  sends the explicit, permission-protected `VPN_START_REQUESTED` broadcast to `ServiceBroadcastReceiver`, which routes it
  through `ServiceStateMachine.handleBroadcast` to `handleStartAction()` so Core/configuration and the normal binding
  are restored before TUN is treated as ready.
- `VpnService.onRevoke()` ends its run in `ManagedRuns`, then sends `VPN_REVOKED` with the `RunId` it ended, encoded by
  `RunId.extras()` and read back by `runIdOf`. `handleRevoke` takes back only the committed run it names: it clears
  `runtime` and drops the intent only when that run's own request is still the newest, so a late broadcast, one
  queued by an earlier process, or one that lands while a newer request waits for consent never cancels the newer
  request. A revoke during establishment ends the run in the service, so nothing is handed over or committed.
- Every new request withdraws the VPN consent an older start waits for in the same locked section that mints it, so
  a later start never waits on an earlier dialog and an older request never takes a newer one's wait. A start
  registers its wait only while its request is current.
  The main thread shows nothing for a request already withdrawn, and asks `VpnService.prepare` once: granted, shown,
  or no activity to show it. `VpnConsent` keeps one system dialog at a time and finishes it when its request ends
  or its activity detaches; each dialog has its own request code, since a finished dialog's result can arrive after
  the next one opened. An unavailable tile takes no taps, so `TileState` is `UNAVAILABLE` only while a service start
  or stop is under way, which includes a stop intent published while a run still exists. A start still waiting on
  setup or a permission dialog reads as whether a run exists.
  A proxy run asks for no consent.
- `ServiceBroadcastReceiver` uses `goAsync()` and an atomic one-shot completion. Normal completion or a nine-second
  watchdog calls `PendingResult.finish()` exactly once; the watchdog releases Android's broadcast lease and does not
  cancel or redefine the underlying lifecycle intent.

### Concord Core

`concord/` is the Rust core: its own git repository (remote `concord-net/concord`), checked out in the FlClash root and not
tracked by it. It reads Clash YAML and speaks JSON-RPC 2.0 on every platform. `concord_dir` in `build_config.yaml` names
the workspace (default `concord`). Both platforms build the Core with Concord's `cargo run -p xtask -- dist`: on desktop
`plugins/setup/setup_hooks/lib/src/dist.dart` runs it and the hook publishes the `concord` it builds as `FlClashCore`; on Android the `:core` module's `cargoCore` task runs it per ABI for `libconcord.so` and builds the JNI
glue in `android/core/jni` over its C ABI. Both builds set `CONCORD_PRODUCT_NAME` from `product_name`, the name Concord gives the MITM CA and the
Android TUN device. `concord-api` (`concord/crates/api`) is the typed service crate over `concord-rpc`.

The Dart side speaks one protocol, JSON-RPC 2.0 with subscriptions, described by `concord/schema/api.json`
(`cargo run -p xtask -- schema` regenerates it, `schema --check` fails when it is stale). `test/core/api/contract_test.dart`
checks every `CoreApi` call's parameters and every DTO's reads against that file, so a method added on the Rust side must be
called there or listed as not called by Dart.

The behaviors Dart depends on without the method signatures showing them are listed with their tests in
`concord/.agents/behaviour-checklist.md`. Concord's internals (crate layers, data path, performance standard, benchmarks,
known gaps against Go) are documented in the Concord repository itself, from `concord/AGENTS.md`; this file keeps only
how FlClash builds, hosts and talks to it.

## Core Protocol And Event Delivery

A method's wire name is `area.verb`, declared once in the `concord-api` method table; arguments are a JSON object in
camelCase. `CoreApi` returns the decoded result or throws a `CoreMethodException` (`lib/core/api/errors.dart`): `code` is
the error's `kind`, or its `reason` when the Core gives one (`rule_set_*` arrive as `rejected` with a `reason`). A Core out of
reach is `core_unavailable` or `transport_*`, and `isUnansweredCoreError` tells a Core that never answered from one that
refused. A response over 50 KB is decoded in an isolate, as is an event over 1 MiB, with the frame subscription paused
so what follows is taken in the order sent. A batch closes at 50 KB, so only one large event gets that big.
The answer that opens `proxy.watch` is not decoded there at all: the UI isolate reads its subscription id off the
head and hands the bytes to the proxy worker, ahead of the deltas on the same port. A listing the worker cannot
decode fails the worker, which reopens the watch.
Streams (`traffic`, `connection`, `log`, `dns`, `route`, `events`, `proxy`) replace polling;
`CoreManager` opens them when the Core is connected, `ConnectionBook` folds `connection.watch` into the open set and
`ProxyBook` folds `proxy.watch` into the proxy listing. `ProxiesAction` owns that last watch, and the groups shown are
built from its listing alone. The watch reports a change only after the Core's 250 ms of batching, so an apply reopens
it once `config.apply` has answered and ends when the new snapshot is in; an apply that pushed nothing waits for the
open watch's first one. `initProvider` turns true after that, and until it does the screens treat the groups as not yet
known rather than absent: the dock goes by the saved profiles, the group cards draw skeletons and the proxies page
loads. A Core with no config lists nothing, which leaves the groups already shown.
Keep arguments, results and event data as structured JSON values rather than pre-encoded JSON strings; plain domain
strings, such as country codes or provider contents, remain strings.

A profile file's proxies, groups and rules cross the bridge only inside the whole `document` a preview asks for. The app
sends a recipe (`ComposeProfile`) and the Core reads the source, runs its script, lays the patch over it, resolves the
outbound references, writes `config.yaml` for the Android service and the controller's reload, and parses it.
`profile.preview` makes the same profile without applying it and returns the names and types of its outbounds, its MATCH
rules, its rule count and the digest an apply of it would return; `SetupAction.getProfile` previews the recipe it
builds, the extend page and the tailnet targets preview the source recipe alone, script included, and the preview page
and the check of an imported file ask for the whole `document`, which the Core refuses as `rejected` when the profile
does not load. An apply is left out only by `canSkipApply` in `lib/state.dart`: the same digest, the same recipe and the
same settings beside them as the config the Core runs. A result above the message limit is `payload_too_large`.

Event delivery is intentionally non-blocking. Each stream declares one policy (`latest`, `drop_oldest` or `resync`),
the consumer grants credit, and a batch closes at `maxBatchMs` or `maxBatchBytes`:

- `events` is a `resync` stream: an overflow ends it with a resync and never drops an event silently. Desktop process
  crashes are generated locally by `CoreService` from lifecycle failures rather than sent by the Core. The rules for it
  are under Core API Safety in `.agents/rules.md`.
- A slow consumer of `drop_oldest` streams (log, connection, DNS) loses its oldest events and is told how many; a
  `latest` stream keeps only the newest value. Core work never blocks on event delivery.
- A stream with no credit is not polled at all, so after the Flutter engine detaches on Android while the service keeps
  the Core running, nothing is produced for the closed streams.

DNS query events (`concord/crates/dns/src/record.rs`) are one record per resolution that reaches the resolver, cache hits
included (`cached`), carrying the upstream that answered and the `initiator` (`app`, `rule`, `direct`, `proxy` or
`other`). Fake-IP and hosts answers never reach a resolver and are not recorded.

A dial that asks for the same `dialer-proxy` it is already dialing through would loop, so the resolver's tunnel refuses
it with `DialerLoop` and the Core raises a `dialerLoop` event, which the app shows as an error notice whether or not logs
are captured. The custom profile pages flag only the loops FlClash can follow on its own, through a group's own list or
an `include-all-proxies` that no filter, exclude filter or exclude type narrows; what filters and providers pick,
including provider proxies that carry their own `dialer-proxy`, is left to this guard.

`ProxyGroup.fromJson` reads `include-all` as both `include-all-proxies` and `include-all-providers`, as the core does, so
import and quick edit keep it. They take in only what the config declares, which is what some group of the profile
names: its local proxies and the file or url profiles in a `use`. Setting one declares nothing more, so the app's other
proxies and subscriptions stay out, and the core picks from the declared ones by the group's filters. Groups saved by
v0.9.0 kept `include-all-proxies` in their stored `definition`, and it takes effect again.

Desktop RPC accepts both a single event object and batched event lists. Android and desktop listener dispatch isolate
listener exceptions so one faulty observer does not prevent the remaining events/listeners from running.

## User-Facing Core And Delay Feedback

`LiveStatusButton` in `lib/views/dashboard/widgets/live_status.dart` is the dashboard's one status surface, shown
outside edit mode. It wears the most important live status (the Core's phase, services that did not start, an app
update, a MITM module waiting for consent, config warnings; `liveStatusSources` in `live_status.dart` lists them) and
opens the deck of them in `live_status_deck.dart`. The deck takes an alert's scrim and motion through
`AlertMotionRouteMixin.scaleOrigin`; its front card sits where a phone's alert sits, or under the bar at the right edge
on a desktop, and a card with a list opens it in place while the rest of the deck steps away. A Core in its own process
(`separateCoreProvider`) adds its starting and running phases; an in-app Core only ever shows having stopped:

- `coreStatusProvider` remains authoritative. `heldCoreStatusProvider` (`HeldCoreStatus` in
  `lib/providers/state/system.dart`) wraps it in a shared display-only hold so a fast `connecting -> connected` transition
  still shows at least `HeldCoreStatus.minimumStart` (1,500 milliseconds) of progress on both the button and an open deck
  instead of flashing.
- The hold arms only after an observed transition to `connecting`; watching while already connecting does not invent a
  new delay. A real `disconnected` transition cancels the hold immediately so failure is never hidden, while a
  long-running connecting state remains visible after the timer expires.
- A tap always opens the deck. The Core's card restarts a stopped Core at once and asks before force restarting a
  running one, delegating both to `CoreAction`; a starting Core's card has no action. The widgets never start Core
  directly.

Proxy delay testing follows the same failure-safe UI rule. `ProxiesAction._runDelayTests` marks its keys in
`pendingDelayTestsProvider` and releases each as its call settles, and a test the Core does not answer leaves the last
measurement in place; the delay-test bullets under Core API Safety in `.agents/rules.md` give the reasons. A key stays
`queued` until the window actually runs it, so node cards animate a loader for at most `maxConcurrentDelayTests` nodes
(more only for single nodes tapped meanwhile) and show a static glyph for the rest; a loader on every queued node made
fast scrolling drop frames. Results and phases reach the providers as they arrive and the framework folds what lands
within a frame into one rebuild; only `trayDelaysProvider`, which walks every listed proxy and rebuilds the native menu,
takes them once per `renderThrottleDuration`. A group's delay
test button, the tab page's action and the list page's group header alike, spins while `delayTestingGroupsProvider`
holds the group; `delayTestPageGroup` marks it, ignores a second request for the same group, and clears it in `finally`,
so an RPC failure cannot leave the button spinning and remounting a header does not lose the state.

The deck ranks its statuses in the order of `liveStatusSources`: a stopped or starting Core, services that did not
start, an app update, a MITM module waiting for consent, config warnings, a tailnet, then a running Core. The bar
button wears the first one's glyph and, with more than one, the total count. An action that needs confirming, such as a
force restart, does not open an alert over the deck: its card swaps its foot in place, with a cross-fade, for the
question and a Cancel and confirm pair of equal width, at the same size.

The dashboard's probe cards, `ServiceStatusCard` and the status card's `ExitStatusContent`, hold nothing back
themselves: a card shows its cache entry as it is. What keeps one from flashing a failure through a start and taking
it back is in the cache (Route Consistency): no probe leaves on the tap, since `proxied` turns with the Core's epoch
once the listeners are up, and a failure that came back before its deadline stays checking until a second attempt
agrees.

The status card, `StatusCard`, takes two settings that combine freely. `AppSettingProps.statusCardStyle` is how it
looks: its backdrop and start button. `statusCardExitAddress` is what it says: `ExitStatusContent` with the exit
address, or `RunTimeStatusContent` with the run time over the profile and the outbound mode. The second is for a user
who wants no exit address looked up: it never reads `outboundIpProbeProvider`, so nothing it shows may come to depend
on a probe, and the previews in the settings sheet draw `ExitStatusPreview` for the same reason. Both contents lay out
by `statusMetricsOf` and stand equally tall. The card holds the start button and is never removed, so in the
dashboard's edit mode it wears `StatusSettingsBadge` where another card wears its remove badge.

An edit badge hangs `DashboardEditBadge.overhang` past its card's corner, and a tap outside a render box reaches
nothing. So each box in `DashboardFlow` is `DashboardEditBadge.room` larger than its card, editing or not, which keeps
the cards from moving as an edit begins; the gap between boxes and the page's padding are that much smaller.

## Route Consistency

A probe result on the dashboard — the exit IP, a node's exit IP, a service check — either describes the route in
force or is being asked again. The mechanism has three parts.

- The Core is the source of truth for the route. `RouteCounters` (`concord/crates/engine/src/route.rs`) keeps two
  counters. The epoch is a reset, which no answer outlives: a config apply, an IPv6 switch, a start and a stop (the
  listeners, and on Android the TUN with them), and a network change the host reports with `interfaceChanged`, which
  closes every connection. The epoch moves once that work is done, so a probe that left while the listeners or the
  TUN were changing, or over the network just left, carries the older epoch and its failure goes with it. The route
  version is a move, which may send a host to another exit: a Selector, URLTest or Fallback pick changing, a proxy
  provider that updated, a rule set that loaded new content, a GeoIP or GeoSite update, and a mode switch. The groups
  move the version themselves, a health check's pick included, so nothing is polled. `proxy.select` answers `changed`,
  so the connection reset only runs when the pick moved. `route.watch` returns the current counters and, while the
  host holds the watch, every later advance arrives as a `routeChanged` event; both carry `running`, whether the
  listeners were up as of the last reset. It is read only as the epoch moves, so the host never pairs it with an
  epoch from before a start or a stop finished. Every probe answer carries the counters it started under. Outbound
  IP lookups are cancelled
  by the first lookup under a newer epoch, which frees their probe slots; lookups under one epoch are left alone,
  since the routed target while stopped and a pinned `DIRECT` send the same request.
- `routeTrackerProvider` in `lib/providers/route_state.dart` merges that with the host's side: a host epoch that a
  connectivity event moves, and `synced`, which is false until `route.watch` has returned a snapshot and again after
  a Core disconnect. `proxied`, which decides whether the routed target is asked through the rules or pinned to
  `DIRECT`, follows the Core's `running`. Android can accept a start intent before the VPN exists.
  Probes sent at that point can leave ahead of the route they describe. Only a Developer build, which never starts the listeners, follows the run the app shows. Nothing is fresh while
  unsynced, so a cache never judges
  answers against counters it made up. The tracker subscribes when the first target is watched and releases the Core
  when the last one goes; an answer newer than the state means an event was evicted, and the cache asks for a resync.
  It also releases the Core while the app is hidden and reads it again on return, keeping `synced`: the Core and its
  counters are the same ones, so the fresh snapshot invalidates only what moved. On Android the Core drops the watch
  itself when the event listener is cleared, because an engine that goes away never releases the watch.
- `RoutedProbe` in `lib/providers/routed_probe.dart` is the one cache both `OutboundIpProbe` and `ServiceStatus` mix
  in. A widget `watch`es the target it shows and `unwatch`es on the way out; only watched targets are probed, one
  request in flight per target. An answer is stamped with the Core's counters and the host state at launch. A reset (`RouteState.hasMovedSince`: the Core epoch, the host epoch or `proxied`) invalidates everything:
  every watched target, whatever it holds or waits for, shows as checking at once and is asked again after
  `probeMoveSettleDuration`, overtaking a probe still out and the throttle, since resets
  come in bursts: a network switch reports more than once, and a launch applies the config and starts the
  listeners back to back. A new route version may have moved any exit, so every watched answer made under an
  earlier one shows as checking and is asked again, and an answer that lands under another version than the state
  is not shown but asked again. An outbound IP asked for that reason alone sends back the `route` its accepted answer
  came with, held on that entry, and the Core decides whether the answer still stands (`reused`); the app never infers
  it from groups or chains, and only a full measurement fills another target's entry. These asks wait out the same `probeMoveSettleDuration`, a fixed window the first
  change opens and later ones join, so a burst of moves is asked once at the version it ends on. An ask
  that is not the user's or a reset's waits out `probeThrottleDuration` since the target's last probe, so a config
  load whose providers, rule sets and url-test picks land over a few seconds costs a target one probe per
  throttle. A `refresh` waits for neither, and an unwatched entry is dropped by a new route version. A target
  waits under one reason at a time (`_Ask`, lowest first), and a waiting one gives way only to a higher: a move
  takes over what a resume or a watcher asked and makes it settle, a reset takes over a move, and neither takes
  the user's switch or `refresh` off the target, so a refresh asked before the first snapshot still runs at once
  and for a target since unwatched. A proxy the
  user switched is
  no churn either: `ProxiesAction.changeProxy` marks it (`RouteTracker.markPicked`) after the connection reset that
  follows, which closes the routed probes too, and the cache then ends the wait for the route to settle, asks again at once for
  every watched target with no answer on show (a probe still out, which may hang on the node just left, or a
  failure), and lets one probe per target past the throttle. Nothing launches
  while the app is hidden: what falls due waits for it to be shown.
  A failure is a verdict only when the route held still for it. One that came back before its deadline — a refused
  or closed connection, a failed lookup, a Core that gave no answer — may be the route still settling or a
  connection something else closed (`closeConnections` after a proxy switch closes the routed probes too), so a watched
  target stays checking and is asked once more after `probeConfirmDelay`, an ask the throttle does not hold back
  and no watcher's or resume's ask replaces; it shows as failed when the
  second attempt agrees under the same route version, and a failure that spent its whole deadline (`ProbeAnswer.timedOut`) shows at once.
  A watched service can recover on the same route. After a failure is displayed, the first automatic recheck
  runs one minute later. Continued failures wait two minutes, then five minutes after each result. The previous
  status stays visible during these checks. Hiding or locking the app cancels service retry timers, and a result
  arriving while hidden starts none. Showing the app rearms watched failures. On resume, `markResumed` can ask
  sooner, once the normal five-second `probeThrottleDuration` since the last check expires. Success, route invalidation
  and releasing the last watcher clear the backoff. Outbound IP failures keep their existing event-driven retries.
  A reset or a new route version makes the next early failure one to confirm again. `refresh` is the user's own request and
  runs for unwatched targets too: the service sheet reads the cache and never watches its rows, because one service
  check is one to four full HTTPS fetches where a delay test is a single empty request.

`ipQuality(ip)` in `lib/providers/ip_quality.dart` is keyed by the outbound IP found, so a route change reaches it as
a new IP and an unchanged IP reuses the result. A lookup asks every source that reports VPN, proxy and Tor and waits
for all of them, so an address scores the same whichever answers first; the other sources are asked only while the
type is still unknown, and cannot give a score unless they report those three. The score (`IpQualityExt` in
`lib/models/ip_quality.dart`) is the app's own: 100, less points for the address type and each flag, VPN and proxy in
proportion to the sources reporting them, Tor and abuse in full for any one. No third-party score is read:
Scamalytics' terms forbid scraping its pages, and its API quota cannot serve every install from one key. A success is
saved to the `IpQualities` table and answers for that IP, across restarts, until `ipQualityMaxAge` (three days) has
passed; a shown result is asked again when it expires, and invalidating the provider (the sheet's check again) skips
the saved record. A record an older build saved fails to decode and is asked again. A failure is not saved, and
Riverpod's automatic retry is off because a retry after an HTTP 429 spends the same per-outbound-IP quota again.

## UI Layer

The UI comes in two layers, plus the app's own widgets:

- `prism_ui`, a path dependency on the submodule `plugins/prism_ui` (repository `chen08209/prism_ui`), is the UI library: the components and design tokens that know nothing of FlClash. Shapes,
  surfaces, motion, colors, the scaffold's layout (`PrismScaffold`, `ScaffoldBar`, `AppBar`), sheets, popups, list rows and groups, buttons, glass, and the glyph engine with the few
  glyphs the components draw themselves (`Glyphs`). It ships no app assets and names nothing from the app; its own
  shader, `plugins/prism_ui/shaders/liquid_glass.frag`, ships with it as a package asset. A change to it lands and publishes there
  first, then this app moves its version constraint. Its `pubspec.yaml`
  is the boundary: it cannot import `package:fl_clash`, Riverpod, or
  anything else it does not declare.
- `lib/ui/` is what FlClash adds on top: the app's glyphs (`AppGlyphs`), the fonts it bundles (`FontFamily`,
  `toJetBrainsMono`), the illustrations of its empty pages (`NullStatusIllustration`), the delay colors,
  `ProfileIdProvider`, and the page chrome built on the package's slots: `Scaffold` in `ui/scaffold/` (search, sort
  mode, keywords, action folding, form sheet foot) and `ListItem` (rows that open a page, menu or dialog). Its barrel `ui/ui.dart` re-exports `prism_ui`, and `ui/icons/icons.dart` re-exports the
  package's icons, so app code imports one barrel for both layers.
- Code ported from other packages keeps only what the app uses, under its upstream license header:
  `plugins/prism_ui/lib/hct/` (material_color_utilities, the three scheme variants at standard contrast),
  `lib/shapes/` (material_new_shapes) and `lib/sliver_list/` (super_sliver_list) in the package, and the QR encoder
  `lib/ui/qr_matrix.dart` in the app. What belongs to the app's own content stays out of the package: QR codes
  and the emoji pattern live in `lib/ui/`, and `PrismApp.emojiFont` hands the pattern down. The package has no native code: the app reads the
  system's colors through `plugins/dynamic_color` and hands them down as seeds.
- `lib/widgets/` holds the components built from them that read a provider or a model: settings rows, subscription
  and profile pieces. `widgets/widgets.dart` re-exports `ui/ui.dart`.

A component that decides what a page does rather than how it lays out belongs in `lib/ui/`, on the slots the package
exposes: `PrismScaffold` takes a bar, header, foot and foot actions and knows nothing of what fills them.

Where the package needs something only the app knows, it takes it from above instead of naming it: `EmojiFont`
gives `EmojiText` the emoji font, which the app passes `PrismApp` as the bundled Twemoji, and `NullStatus` draws any
`Illustration`, which `NullStatusIllustration` implements.

`test/lint/ui_layering_test.dart` walks the imports of every file under `lib/ui`. Nothing they reach may leave
`lib/ui` and `prism_ui`, except `lib/common` files whose own imports stay out of the app, never the `common.dart`
barrel, and none may import Riverpod. A component that needs app state reads what the app provides above its
navigator:

- `ViewScope` (`plugins/prism_ui/lib/view_scope.dart`): the window size, whether the layout is mobile, and the window controls
  over a page. `AppViewScope` in `lib/manager/theme_manager.dart` fills it from `viewSizeProvider`,
  `isMobileViewProvider` and `versionProvider`. It is an `InheritedModel`, so a reader of one value does not rebuild
  when another changes; `context.isMobileView` reads it without listening.
- `MeasureScope` (`plugins/prism_ui/lib/measure.dart`): the `Measure` `PrismApp` builds at the app text scale, which
  `ThemeManager` also assigns to `globalState.measure`.
- The `MediaQuery` text scaler that `PrismApp` sets from its `textScale`: the app text scale behind `.ap(context)`, `.mAp(context)` and
  the `...Of(context)` paddings in `plugins/prism_ui/lib/metrics.dart`. Reading it there makes a widget sized by them rebuild when the
  scale changes; a global copy or a top-level final would keep the scale it was first read at.
- `UiLocalizations` (`plugins/prism_ui/lib/l10n.dart`): the strings the components show themselves. `AppUiLocalizations.delegate`
  in `lib/common/app_localizations.dart` serves them from the ARB strings; a new one needs a getter on both.

A test that builds its own app registers `appLocalizationsDelegate` and `AppUiLocalizations.delegate` and returns `wrapAppScopes` from
`test/helpers/test_app.dart` in its builder, as `TestApp` does.

## Icons

`plugins/prism_ui/lib/icons/` holds the glyph engine and `lib/ui/icons/` the app's glyphs; between them they hold
every icon the app shows. Nothing in `lib/` uses the Material icon font, and
`test/lint/material_icons_test.dart` fails on any `Icons.*` or `AnimatedIcons.*`, so every icon shares one stroke and
can animate its shape.
A `Glyph` is a list of shapes on a 24-unit grid, stroked at `Glyph.strokeWidth` with round caps and joins and
superellipse corners; a curve the primitive shapes cannot draw is a `GlyphPath`, SVG path data traced along the
stroke's center. Each shape has a role that decides its filled form, the way SF Symbols and Fluent pair an
outlined icon with its filled variant:

- `body` fills;
- `detail` is cut out of the fill, and a `solid` detail such as a dot is cut as an area;
- `line` stays a stroke, for parts that belong to no body, like a handle or a link between nodes; it thickens from
  `Glyph.strokeWidth` toward 2.2 as the glyph fills, so a glyph of lines alone still carries weight in a filled button.
  A `solid` line, such as the dots of `AppGlyphs.more`, scales by the same ratio.

`GlyphPainter` paints any point between the two forms. Each body fills inward from its outline, reaching half its
shorter side, which no point of the body lies beyond, as `fill` reaches 1. Details thin away over the first half and
return as cutouts over the second, so a detail is never a stroke and a cutout at once. The glyph is painted opaque into
one layer that carries the color's alpha: a translucent color, such as a disabled one, then stays even where strokes
cross the fill, and a cutout clears only the glyph's own pixels. `GlyphIcon` shows a glyph at a fixed `fill`, taking
its size, color, and fill from `IconTheme` unless it is given its own, as `Icon` does, and mirroring it in right-to-left
text when `Glyph.matchTextDirection` is set.
`AnimatedGlyph` drives a `GlyphIcon` from its `filled` flag and pops briefly when it fills. A glyph whose shape follows
some other state, like the sidebar toggle that tracks the pane's width, is a builder such as
`Glyphs.sidebar(progress)`. A glyph a `prism_ui` component draws goes in `Glyphs`, which `AppGlyphs` forwards under
the same name; any other glyph goes in `AppGlyphs`. Either way it goes in the list `test/icons/glyph_painter_test.dart` runs
through its checks; it is named for what it means in the app, one glyph per meaning, with SF Symbols and Fluent as the
reference for the metaphor. Tests find one with `find.byGlyph` from `test/helpers/glyph_finders.dart`.

Icons are outlined by default and filled inside a filled button: `IconButton.filled` and
`FilledButton.icon` draw their glyph with `fill: 1`, because an outline on a tinted container reads weaker than
the container it sits in. A glyph with no body only thickens its lines and still takes
`fill: 1`, so the rule holds if the glyph later gains one. `test/lint/filled_button_glyphs_test.dart` checks every
`GlyphIcon` written inside such a button; an icon that reaches the button from elsewhere, as through a helper that picks
the button variant, gets its fill by hand or from `IconThemeData.fill`. Everywhere else fill marks state only: the
selected destination, a pinned window, a lit torch. The phone's floating navigation bar is the one exception: like an iOS
tab bar it fills every destination and marks the selected one by colour alone.

The theme's "filled prefix icons" switch (`ThemeProps.filledPrefixIcons`, off by default, read only by Flutter so it
takes no path and applies live) puts the row prefix glyphs on colored plates: `AppViewScope` gives `ListLeadingStyle`
the table `glyphToneOf` when it is on, and `ListRow` does the swap. Keep the glyph-to-function mapping in
`lib/ui/icons/glyph_tones.dart`, with connections and routing as the fallback. `seededColorScheme` builds the
four plate and ink pairs once per scheme. `GlyphBadge` reads the pair for its group. See Filled prefix icons in
`surfaces.md` for the section rules. Rows with an existing badge or well keep it.

Framework widgets that draw their own icon take it from the theme: a `DropdownMenu` is given its chevrons. The bar's
back and close buttons are the scaffold's own, with `Glyphs.backFor` picking the platform's back glyph. A framework widget added later that paints a Material icon needs the same treatment.

Empty states draw no image assets either. `NullStatus` in `plugins/prism_ui/lib/null_status.dart` shows the glyph of
its `Illustration` (for the app's pages, a `NullStatusIllustration` in `lib/ui/null_status_illustration.dart`) filled
on a shape and among accent marks, each picked at random when it mounts: a circle, a scallop (`cookie9Sided`,
`cookie12Sided`) or a rounded square, as a freer shape cuts in too close to the glyph, and one of
eight arrangements of marks. It enters with one of three choreographies, also picked at random: the shape spins in,
morphs out of a circle, or springs in while the accents orbit into place. It takes one color, `primary` or `error`:
the shape is that color at 15%, the glyph and strong marks the color itself.

`CaptionIcon` is the one icon that does not follow the glyph grid: the window caption buttons keep the one pixel,
pixel-aligned stroke of Windows' 10-pixel caption glyphs on every platform.

## App Bar Actions

`Scaffold` (`lib/ui/scaffold/`) shows at most three bar buttons in the mobile view and four in other views,
including the overflow menu button. `ViewScope.isMobileOf` follows the view width, so a narrow desktop window
also uses the mobile limit. A page supplies foldable actions through `primaryAction`, `iconActions`, `menuItems`
and, while searching, `searchActions`. Custom widgets in `actions` never fold. When actions overflow, reserve one
button for the menu and keep search first, then the primary action, then as many other actions as fit. A folded
action that is loading appears disabled. Group the first two buttons when possible and keep the menu separate.
When three actions precede the menu and search leads, search stands alone and the next two form a group.
On the proxies tab the mobile view shows search, locate and the menu, with a pull to test delays. Other views
show search, a group with the filled delay bolt and locate, and the menu. The dashboard tab picker keeps
the delay bolt at every width and omits locate.
The bar holds `primaryAction` everywhere, a phone's home page above the fixed navigation bar included, and nothing in
the app floats an action button: a secondary action such as selecting every app goes into `menuItems`. Saving or
confirming, in a page, a side sheet or a form, is a check in `confirmationAction`, never among `iconActions`: it ends
the bar and never folds, and only a form sheet moves it to its foot (Forms). Bar buttons are glyphs with tooltips,
select all included. Two text buttons are filled buttons in `actions`: the custom profile's Import, whose
`PopupAnchor` opens the import menu, and the extension page's Apply now, which is not a save. Actions on a
multi-selection, such as delete and select all, go into `selectionActions` instead: the bar keeps them in sight as
one button group that takes a single slot beside the search button, so they never fold. A sheet's close button
always leads its bar, whatever actions follow, as SwiftUI places a close in `.cancellationAction`; a pushed page puts
its back button there instead. A report of the page's state, such as the dashboard's config warnings count, goes in
`statusActions`, which stand before every button and never fold, so an action such as edit keeps the bar's end.

The search button opens its field in place, as iOS 27 does on a page above a tab bar (Search in
`ios-measurements.md`): the button's group grows into the field on one spring while what it covers fades out, and
the selection and `searchActions` buttons lead the field. A compact bar, a phone's or a side sheet's, gives the field its whole width,
title and back or close button included, and ends it with a cancel button that clears the query and closes it; a
regular bar keeps its title and opens a 280 dp field at its end, as iPadOS does, which folds back once it is left empty
and loses focus. Closing, the field settles on the button group before it fades, so the group's glyphs come up inside
one pill. A bottom sheet, and a phone page pushed over the one with the tab bar, keep their field docked over their foot
instead, as iOS 27 docks the search of a page with no tab bar under it: in sight at rest, with a cancel button beside
it while the field has focus or a query, under a bar that keeps its own buttons. The buttons beside a field share its
`TextFieldTapRegion`, since a mouse press anywhere else takes the field's focus before the button sees a tap.

Every search field is a `SearchField`: iOS 27's glyph and filled clear button, and a focus ring only where a key or a
remote moved focus. The bar's field, the docked one and the editor's find bar stand with the buttons beside them on one
`GooSurface` (`plugins/prism_ui/lib/goo.dart`), which draws its `GooPane`s, pills in rows, as one fill or one pane of glass. A field
swells and stretches under a finger as a button does, and a pressed pane flows into its neighbors in the row, as iOS
merges glass that shares a container; at rest the blend reaches no further than buttons stand apart, so nothing bulges.
The buttons beside a bar's or a sheet's field grow out of its ends as it opens and sink back as it closes. Under a
`GooSurface`, `TonalButtonTheme` puts each icon button on a pane and `TonalButtonGroup` its group on one; every button
beside a search field is a bar button that way, the docked field's cancel in `TonalButtonSize.docked`, as tall as the
field, never a bare Material one. The outline is a path built from the same smooth minimum the glass shader blends with
(`gooGeometry`), so the clip and the bevel agree.

Actions on what the page edits as a whole, such as renaming the custom profile or viewing its final config, go into
`titleMenuItems` rather than the bar: the title shows a chevron and opens them, as an iOS document's title menu does.
The menu opens from the title's start edge (`PopupPlacement.overAnchorStart`), since the bar's own menus, which open
from their end edge, would cover the back button there. The title has no glass at rest (`PopupAnchor.bare`), so its
drop of glass stands 12 by 6 dp clear of the text and fades in over 100 ms and out as the return is absorbed.

A bar under a sheet drops its actions and keeps its title and back or close button. `Scaffold` fades the actions
out with the entrance of a sheet laid over its page, or over the sheet it is a page of, so none on the layer below
reads as an action of the sheet on top; `sheetCoverOf` in `plugins/prism_ui/lib/sheet_navigator.dart` reads that entrance, which a sheet route hands
down through `SheetCoverRouteMixin`, as `SnapSheetRoute` and `ModalSideSheetRoute` do.

## Tab Switchers

Two controls switch a page between a few views, and each has one place.

- `SegmentedControl` (`plugins/prism_ui/lib/segmented_control.dart`) is iOS 27's UISegmentedControl as measured, at 44 tall
  with 15 pt labels (iOS is 32 and 13; Segmented control in `.agents/ios-measurements.md`), and the theme page's
  switcher: the text scale choice, the palette's pickers, the traffic statistics' day, week and month, the requests
  page's connections, HTTP and DNS, the log level filter on desktop, and the tabs of a record's detail
  (`DetailTabs`, full width on a phone, on desktop `140` a tab at most, narrower in a pane that cannot hold them, where
  a label ellipsizes rather than the control scrolling). A page leaves
  `segmentedControlOverhangY` above and below it for the lens. At rest it is solid, a raised track under a `primary`
  thumb with `onPrimary` labels. A press on the thumb lifts it to a droplet that follows the finger and stretches
  with its speed; letting go chooses the segment under the finger. With Liquid Glass on the lifted droplet is the
  dock's `lens`, its fill fading out as it lifts and the labels in it turning `onSurface`; the track stays a plain
  fill, as iOS's is. It parts no colors, unlike the dock's: over the track's edges that drew blotches at its corners.
  On `ultra` a second pane bends the labels at its rim, through `LensContent` (`plugins/prism_ui/lib/lens_content.dart`)
  as the dock's lens bends its destinations, but shallower and without magnifying them, as iOS magnifies nothing
  here. The lens casts its shadow through `LiquidGlass.shadows`, which keeps it outside the pane: drawn as a
  decoration under the clear pane it showed through, a grey smudge 15 levels darker than the track on a light page.
- `ConnectedButton` and `ConnectedButtonGroup` are M3 Expressive's connected buttons and stay on the home page's
  dashboard cards (outbound mode, the live connections feed), where the switch is the card's content and may carry a
  glyph or a count. No other page uses them. Do not add a fourth look.
- The proxies page's group tabs are none of these: a strip of chips that scrolls and offers a menu of every group once
  they overflow is navigation among dozens of groups, not a switch between a few views, so it stays a run of choice
  chips (Chosen segment in `.agents/surfaces.md`).

A held or sliding `SegmentedControl` lens reaches past the control, 6.3 above and below and 11.4 past its ends where
it stands, and more when dragged and flicked: up to 10 above and below when it squashes on stopping, and up to 36
past an end it is dragged to while it stretches (segments up to 120 wide; wider ones stretch further).
`segmentedControlOverhangY` is the first of those, and the theme page's text scale control leaves it between itself
and the card under it: a clipping ancestor cuts the lens and a later sibling paints over it. A glass lens's shadow
reaches further than that, past the palette's 16 too, so the text scale control is painted after its card and the
palette's after its picker, and the shadow falls on them. Across, a page margin is 16 to 20, so a lens dragged to an
end goes up to 20 past the screen's edge on a phone.

The control itself is sized by its constraints alone and is its own repaint boundary, so a lens's frames lay out and
repaint nothing outside it, and a frame of a drag on glass takes one snapshot, for the lens and on `ultra` the pane
that bends its labels: `segmented_control_test.dart` in `prism_ui` pins both, with the labels' boundary left
unpainted.

On a Mi 11 (Snapdragon 888 at 120 Hz, release), before `ultra` bent the labels, which adds a pane and an offscreen
layer to every frame of the lens and has not been timed: pressing, dragging and tapping across a three segment control,
2.8 to 3.0% of the frames on `ultra` glass took the raster thread past 8.3 ms, against 1.9 to 2.0% for the earlier control
with a glass track and 0 or 1 frame in 3150 with glass off; `standard` had none. With the GPU's lowest clock raised to
540 MHz `ultra` had 0 or 1 late frame against the earlier control's 26 or 27, and at the default clock leaving the
shadow out changed nothing, so the late frames are put down to the GPU idling at a low clock between gestures. The
clock itself was not sampled, so that is an inference. It is accepted: nothing holds the clock up, and `ultra` keeps
its look.

## Popup Motion

`AnchoredPopupRoute` follows WWDC25's account of iOS 26 menus: one that grows out of a control keeps the two continuous,
so closing returns it into the control on the same platter, its content blurring out first. Apple documents only the
opening; one opened at a point (a context menu) has no control to return into and shrinks toward the point to
`_dismissScale` as it fades, as iOS context menus do.

The opening follows iOS 27 as traced from a bar button's menu: one spring swells a round platter out of the control
into the card while the control's glass sinks into it as a droplet, flowing into the platter as goo, and a second,
later spring squares off the corners. The measured springs and timings, and where FlClash deliberately departs from
them, are in Bar button menu open and return in `ios-measurements.md`.

A sub menu is a `PopupMenuCard` laid out once at full size. One spring (`_unfold` in `plugins/prism_ui/lib/popup.dart`) moves
its surface and clip from the item that opened it to its bounds, recedes the parent, and reveals the items, so a fold
caught mid-unfold turns back with the speed it had. The parent's item hides under the sub menu's header, which draws
it again, and the sub menu is removed only once it stands on that item. A popup closed with a sub menu open returns
that sub menu alone, as iOS does: the platter starts from its card (`_PopupSurface`) and the levels below drop out,
since bare glass cards would show the parent's rows through the sub menu.

A `PopupAnchor` opens on its button's pointer down, as an iOS menu that is a button's primary action does, and the
press carries on into the menu. `_PopupPressRecognizer` claims the pointer then, so the button's own tap and its
tooltip's long press stand down. In a scroll view, as the settings rows are, it first waits `kPressTimeout`, as iOS
scroll views hold back a touch, so a drag from the button scrolls and a quicker tap opens the popup on its release. The
pointer's moves and release keep reaching the button, so the box hands them on (`_CarriedPress`) and lets go of the
`ElasticPress` around it. The menu follows them only once they leave the slop, since it covers the button and a press
let go where it went down would pick what now lies under it, and drives its own `ElasticPress` with them through
`ElasticPress.maybeOf`. The box tells a disabled button by the `onTap` of its first `InkResponse`, and holds the popup's
`placement`, since it opens before the button's `onPressed` would run.

The menu stands in an `ElasticPress` of its own with `pullPastEdges`: it swells under a press and stretches only toward
a finger that strays past it, so sliding over the items or scrolling leaves it in place. A press on a row belongs to the
menu rather than the row's `InkWell`, which keeps only hover, focus, and keys: `_RowPressRecognizer` highlights the row
under the finger as it slides, hit testing where the menu paints (`ElasticPress.paintBoundsOf`), with a selection click
on each change, and picks the one it is let go on, or none off the rows. It claims the pointer only on release, so a
menu long enough to scroll takes a drag first and drops the press. A press that rests for `_dwellDuration` on an item
with a sub menu opens it, and one that rests on an open sub menu's header folds it back, each with a click as the
highlight moves; the finger then stands on the header or on the item it folded into, and letting go there changes
nothing. A tap that opens or folds a sub menu clicks no more than a tap on any item does, as iOS menus give selection
feedback only to a sliding press.

## Row Actions And Sort Mode

A list row or card carries no trailing more button. Its secondary actions go into a `ContextMenuRegion`, which opens
them on a right click, a touch long press, the menu key or Shift+F10 of a focused row, and, under an enabled
`RemoteFocusAdapter` (Android TV), a select key held past the long-press timeout; a short select there still presses
the row, on key up rather than key down. A tap keeps the row's main action. A row whose tap does something other than
open its page, as a profile card's tap selects the profile, may carry a trailing button to that page, as iOS's detail
button does, built as a `DetailButton`, whose icon box is fixed at the `DisclosureIndicator`'s size so it stays on the column the
indicator and the handle share; a trailing button that repeats the row's own tap is never added. A row whose tap opens a page shows
a `DisclosureIndicator` there instead, as a script or a rule-set proxy provider does. A provider opens its content on
a tap, read-only unless it is a local text file the app owns, and keeps a second action on its trailing button: editing
for a proxy provider backed by a text file, the options dialog for an app rule provider.

A long press can mean only one thing on a row. Where rows have no context menu, as in a plain list editor, the global or
profile rules, the on-demand SSIDs or the custom proxies, the row drags from itself and there is no sort button.
Where they have one, the list reorders only in a sort mode. When the list is the page, `Scaffold` owns the mode as
it owns search and selection, and the page passes `canSort` for the toggle in its bar. Changes apply as they are made,
so nothing confirms them: while the mode is on, the bar shows only its toggle, selected, and the back or close button
fades in place rather than offer the same way out twice, as iOS hides its back button while editing; a system back still
ends the mode. A list that is one section of its page, as the custom profile's proxy groups are, keeps its own
`SortModeScope` around its rows and its toggle in its header and leaves the page bar alone, back button included; its
header keeps adding while it sorts, and a system back ends its mode before it leaves the page. Each row sits in a
`SortableItem`, which reads the scope: while it sorts `DecorationListItem` drops its tap and context menu, anywhere on
the row drags it, and `SortableTrailing` springs a `SortHandle` in from the row's trailing edge while the
trailing it replaces shrinks away. The motion is painted, not built, and the row relayouts only while the two widths
differ, since every row on screen animates at once. A page that only reorders, such as the profiles sort sheet or a
group's members, shows its `SortHandle`s without a mode. A row lifts through `ReorderDragStartListener`, by the pointer
and not the platform, the dashboard's edit mode included: every pointer but a mouse or trackpad waits for a long press,
so a swipe that starts on a row or its handle scrolls; those two need none, with a wheel to scroll and a right click for
the menu, so a vertical drag from a row reorders where it would scroll, and a click or a sideways drag still reaches what the row
holds. `BaseScrollBehavior` lets a mouse drag scroll at the same 1 dp, and the row wins that tie only because its
recognizer is nearer the pointer, so a larger threshold would hand the drag to the scroll view. The dashboard
places its cards itself, in one column or two, so `DashboardFlow` holds recognizers of its own, which follow a drag
both ways and keep this rule but for the wait: a touch lifts a card after the tenth of a second the iOS home screen
waits in its edit mode (Home screen edit mode in `ios-measurements.md`). A handle only marks the row, which carries the listener itself, so a press anywhere on the row lifts it. With focus a
select key lifts a handle's row for the up and down keys to move through the enclosing `SliverReorderableList`'s own
`onReorderItem`, which is how a remote sorts.

## Quick Edit

Quick edit, the compose button that opens what a page edits as text in an `EditorPage`, appears only where that text is
the whole of it: a full list or section, such as a custom profile's rules, its proxies as share links, or its DNS, NTP
and sniffer sections, or one isolated item, such as the definition of the proxy group or proxy a form edits. A page
that edits only part of something other settings also write offers none, since its document would show a fragment and
reject what it leaves out. The app-wide DNS page is that case, a few keys laid over the DNS of every URL and file
profile, so only the profile's DNS spec mixes in `OverrideQuickEdit`. So is the custom profile's TUN page: it picks a
few keys of a `tun` section the network settings own, so its spec does not mix in `OverrideQuickEdit`.

## Where A Route Opens

On desktop each navigation destination has its own `Navigator` (`_NavigationPage` in `lib/pages/home.dart`). A mobile
destination normally opens everything on the root navigator, `rootNavigatorKey` in `plugins/prism_ui/lib/navigator.dart`.
When a desktop window narrows, a destination with a route above its first page keeps its navigator through the last
route's exit transition. That preserves the page's state, including unsaved input. While that destination is shown,
both kinds of bottom bar give way and the page gets the full safe area. A desktop-only destination with an open
stack stays in `homePagesProvider` but gains no mobile bar item. Back goes through the shown navigator's `maybePop`
so the page can still decline it. A search layer on the first page alone does not keep the navigator.

A route takes the navigator of the context it opens from: `BaseNavigator.push`, `showExtend`, `showSheet`, `showFormSheet` and
`showSnapSheet` all do, so a page or sheet opened from a destination stays beside the navigation rail, leaves the rail usable, and
stays in that destination's stack when the user switches away and back. `sheetNavigatorOf` lifts a sheet out of a
paged sheet's own `SheetPagesNavigator`, never past the destination.

The root navigator is only for what belongs to no single destination:

- dialogs, which `dialogs` in `lib/common/dialog.dart` hosts on the root unless it is given a context, and the notifier;
- a gate in front of the whole app, such as `requestDisclaimerConsent`;
- work that starts with no page behind it: a deep link, the tray, a hotkey, the update check.

Never reach for the root to open a page or sheet from a page, whether through `rootNavigatorKey`,
`globalState.navigatorKey`, `rootNavigator: true` or `useRootNavigator: true`, and never push a page from the context of
something on the root, such as a dialog: the page lands on the root too and covers the rail.

The mistake only shows in the desktop layout, and `TestApp` has nothing but the root navigator. A test that guards
where a route opens hosts the page in a nested `Navigator`, as the desktop case of a new custom profile in
`test/features/profile_views_test.dart` does.

## Settings Rows

`lib/widgets/config_item.dart` holds the shared settings-row vocabulary: `ConfigToggleItem`, `ConfigOptionsItem`,
`ConfigTextItem`, and `ConfigListEditItem`. Each takes a `selector` (a `ProviderListenable`, normally
`someProvider.select(...)`) and an `onChanged(ref, value)` writer, and watches its own selector so changing one setting
rebuilds one row instead of the whole section. Titles and subtitles are `ConfigLabel` callbacks that receive
`AppLocalizations`, which keeps literal labels such as `IPv6` and localized labels in the same shape.

Build settings screens from these directly, or from a file-local helper that binds one provider once — see `_networkToggle`
in `lib/views/config/network.dart` and `_appSettingToggle` in `lib/views/config/general.dart`. Declare a named
`ConsumerWidget` only when a row is genuinely reused across screens. Rows with bespoke behaviour — a custom dialog, a derived value, or a
second provider write — stay hand-written rather than growing extra parameters on the shared items.

In an inset grouped list (`generateSection`, `generateAnimatedSection`), a row's subtitle shows its value or state,
never what the setting does, and holds one piece of information: two facts are never joined into one subtitle with
`·`. Most groups have no `footer`. A footer, when a group has one, is drawn by `ListFooter` and holds only what the
row cannot say and what changes the outcome, one sentence per setting that names it, such as a platform limit; a
note that depends on a state shows only in that state, and steps to install or do something belong in the dialog
that starts them. A list or map edit page is the exception: its description says what to enter and when it takes
effect. A section header carries its title, set as iOS 27 sets a grouped list's header in `headline` and the
footer's `onSurfaceVariant`, and at most a few actions on the group, as `IconButtonData`: `ListHeader` draws them as
36 dp tonal buttons (`TonalButtonSize.section`), the first two grouped,
centered on the title. A header without actions ends its title 6 dp above the group, as iOS does; actions leave the
title where it stands and grow the header so the buttons keep 6 dp clear of the group. No header gains or loses all its
actions while shown. A group with a selection swaps them for delete and select all, never a text button.
`generateSection` is the only section builder. Pages and sheets lay their groups inside `context.listInsets.page()`,
the width rule of the Inset grouped list section in `.agents/ios-measurements.md`, never a literal margin.
A grouped page or sheet starts at `contentTopPadding`. `SectionsView` and `SliverSections` mark the opening
section after any banner. Its title or untitled card starts there without a gap. Subsequent sections get the
usual spacing from `ListHeader` or `ListSectionGap`. Omit empty sections and use `SectionColumn` when a
single child builds several sections. Keep an `ErrorBanner` in the banner slot, pinned for slivers.
`generateGroup` gives the rows alone, for a group under a header its caller lays out, such as an `InfoHeader`.
Such self-drawn sections stand `infoSectionSpacing` apart with their content `infoSectionContentGap` below the header,
never `listSectionGap`. A row's own padding starts at `listInsets.leading` and ends a trailing glyph at
`listInsets.trailing` less what its widget leaves beside the glyph (`Checkbox.edgeInset`, `Switch.edgeInset`,
`IconButton.edgeInsetOf`, `MinIconButtonTheme.edgeInsetOf`, `ListItem.chevronInset`). A grid or card whose height is a
row's takes it from `listRowExtent`, the rule `ListRow` lays out by.

A row that opens a page, `ListItem.open`, ends in `AppGlyphs.chevronForward` unless it passes its own
`trailing`, as iOS settings rows do. A row that opens a dialog in place, `ListItem.input`, has no chevron. A setting
that takes one of a few values is an iOS pop-up row, `ListItem.options` or `ConfigOptionsItem`: it ends in its value and
`AppGlyphs.picker`, and a tap anywhere on it opens a `PopupMenu` out of that value with the current option
checked. Its items are text alone, as an iOS picker's are; glyphs belong to menus of actions. One value is never picked
from a radio dialog or a row of selectable chips; a button that picks one, as the theme's scheme variant does, opens the
same menu through a `PopupAnchor`. A pick from a menu that returns into its control runs only once the popup has
landed, so a setting that rebuilds the app, such as the language, never does so under the returning platter; the
control shows its value with `PopupValueText`, which blurs across to the new value while the control eases to its
width. A menu opened at a point, as a context menu or the editor's is, runs its pick at once. A menu capped by
`maxVisibleItems`, such as the proxy group tabs' more menu with every group in it, builds only the rows in view and
takes its width from its labels measured as `EmojiText` lays them out.

Copy calls a proxy a proxy (`Proxy`, 代理) everywhere except the members of a custom profile's proxy group, the one
place it says node (`Node`, 节点): the member list and the picker its add entry opens. A key names one concept in
every locale, and a key two contexts share is split into two.

## Forms

A form that edits more than one value opens with `showFormSheet` (`plugins/prism_ui/lib/sheet.dart`): a bottom sheet in the mobile
layout, and elsewhere a card `FormSheetRoute` centers over the navigator, as iPad and macOS present a form sheet, moving
as an alert does. An open desktop form keeps its card when the window narrows, even while a new form opens as a
bottom sheet over it. Both give the page `SheetType.bottomSheet` or `SheetType.formSheet`, compact sheets that share
`Scaffold`'s sheet bar, so one page serves both: `FormPage` for a plain form, or the page a `NestedPagedSheet`
pushes for the custom profile editors. Its values sit in `FormRow`s inside `generateSection` groups, each field a
`FormRowTextField`, bare and set against the end in both, so a focused field's only outline is its row's focus ring.
`RenderEditable` ends a field's text short of its end by the caret's margin, so the field ends its hint as short and
reaches as far into the row's padding: the caret follows the hint or the text, and the text ends where another row's
value does. The
save is the scaffold's `confirmationAction`: last in a bottom sheet's bar, and in a form sheet the filled default beside
Cancel, which takes the close's place, in a row of alert buttons at the first page's foot, as SwiftUI places a
confirmation action on macOS; other actions, such as quick edit, stay in the bar. A row cannot hold an error line, so a
save the form refuses marks the row `invalid` and says why in the `ErrorBanner` above the groups, which follows each
edit from then on. A prompt for one value, such as a URL import, a rename or a password, stays an alert (`AlertDialog`,
`InputDialog`), as on every Apple platform; a key with its value, as `MapEditView` adds, is two values and a form.
An alert raised while focus is in a form sheet opens on the sheet's
navigator, centered on the card rather than on the window: `Dialogs` follows the focused route when it is an
`AlertHostRoute`, which the form sheet and every alert are.

## Keyboard Insets

The soft keyboard moves `MediaQuery.viewInsets` on every frame of its animation, so whatever depends on them rebuilds
and relays out at frame rate for a few hundred milliseconds. `ThemeManager` wraps the whole app in a `LayoutBuilder`,
which runs every one of those rebuilds inside the layout phase; in a profile trace they show up there, not under
`BUILD`.

- A page the user is not typing in holds its bottom inset through `KeyboardInsetHold`
  (`plugins/prism_ui/lib/keyboard_inset_hold.dart`). Pages under another route and inactive tabs are still laid out, offstage or
  not, and without it every page the app keeps relaid out, and rebuilt under its `LayoutBuilder`s, with each frame of a
  keyboard raised by a dialog or sheet on top. The home route, each home tab, `CardPageRoute`, `FadePageRoute` and
  the open-container route wrap their page in one; a new page route type does the same.
- A widget high in the tree reads the aspect it needs (`MediaQuery.paddingOf`, `viewInsetsOf`, ...), never
  `MediaQuery.of` or `MediaQuery.removePadding(context: ...)` on its own context, which subscribes it to every inset
  change. Move such a read into a small widget of its own below it, as `_AppMediaQuery` in `ThemeManager`,
  `_BodyPadding` in `lib/pages/home.dart`, `_SidePaddingRemoved` in `AppSidebarContainer`, `_KeyboardViewport` in
  `plugins/prism_ui/lib/snap_sheet.dart` and the `SafeArea` around the docked search field in `Scaffold` do.
- A bottom sheet makes room for the keyboard itself: the keyboard raises the sheet's foot (Bottom Sheet Motion), and
  `_WithoutKeyboard` removes the bottom inset from the content's `MediaQuery`, so nothing inside a sheet,
  `Scaffold` included, adds keyboard space. A nested sheet must not carry the keyboard through its pages:
  `NavigatorResizable` learns a page's new size a frame late, and the sheet would trail the keyboard by a frame.
- The keyboard moves a bottom sheet as it is painted. `_RenderSheetViewport` lays the surface out as tall as the view
  whatever the keyboard, and a fit sheet keeps the limit its short content was laid out within while the keyboard
  changes the room above it, until the content reaches either (`releaseLimit`). A keyboard frame then lays out and
  paints nothing inside the sheet unless what it shows changes.
- Android lowers the inset one to three frames after the focus leaves a field, so a sheet that waits for the inset
  moves after the page it holds. `KeyboardDeparture` (`plugins/prism_ui/lib/keyboard_departure.dart`) starts the
  keyboard's departure on the focus change instead: the focus leaves editable text while the inset is up, and the
  departure ends when the inset is down or rises past where it left; only another focus change starts one again.
  Whether a focus types is `editableTextOf` in `plugins/prism_ui/lib/focus_keyboard.dart`, the one place that
  decides it. What a sheet does meanwhile is in Bottom Sheet Motion.

## Rebuild Scopes

A `LayoutBuilder` runs the rebuilds of everything under it inside its own layout, so a widget rebuilding there marks
the builder for layout, and that climbs to the nearest relayout boundary. Flutter marks every render object it lays
out for paint, so the nearest repaint boundary above that path repaints too. Under the home shell's `LayoutBuilder`
that was the whole home route: a spinner turning in a page, or the dock's lens moving, relaid out and repainted the
page on every frame, and the glass over it captured every band again, the bar's included, though nothing under the
bar had changed. `Scaffold` itself lays out without one: its body takes the bar's height from the bar's preferred
size, not from a layout.

So the body and the dock each take their rebuilds in a scope of their own: a `LayoutBuilder` under a repaint boundary
that is also a relayout boundary. `Scaffold`'s `_BodyScope` sizes itself to the most the scaffold allows, which
the scaffold never reads back, and lays the body out under it as before; `NavigationDock` sizes itself as it always
was, full width and its bar's height, and lays its boundary out tight. A rebuild inside either relays out and
repaints only that layer.

Inside `_BodyScope`, `PrismScaffold` gives `header`, `body` and `foot` their own `RepaintBoundary` layers (and
`FloatingHeaderBody` and `FloatingFootBar` isolate their floating chrome from their scrolling `body` the same way).
`FloatingScrollbar` and other scroll-driven paint invalidations inside `body` then stay on `body`'s layer instead of
repainting `header` or `foot` on every scroll frame, while `_BodyScope` still absorbs rebuilds from both `body` and
`foot`. A `LiquidGlass` pane inside `foot` marks `alwaysNeedsAddToScene`, so `LiquidGlassHost` still recaptures the
scrolling backdrop at compositing time with zero repaints of `foot`. `test/widgets/scaffold_repaint_test.dart` and
`plugins/prism_ui/test/widgets/scaffold_repaint_test.dart` pin this.

`ThemeManager`'s view-size `LayoutBuilder` encloses the whole app, so every rebuild outside a nearer scope runs in its
layout, among them each route's transition builder on every frame of a push or pop. It sits between two repaint
boundaries, so such a frame repaints that one builder rather than the app from the root. A bar item lifted into an
overlay (`BarItemPresence`) and a row a push opens from (`OpenContainer`) each keep a boundary of their own as well:
the one animates over the routes, and the other's ink keeps spreading through the push, which would otherwise repaint
the overlay or the whole section with them on every frame. `test/widgets/route_transition_repaint_test.dart` pins this.

## Bottom Sheet Motion

`SnapSheetRoute` follows the iOS 27 sheet as measured (Sheet in `ios-measurements.md`).

- A sheet rests at 9/16 of the view and drags up to 0.9 (`snapSheetDetents` in `plugins/prism_ui/lib/snap_sheet.dart`), or
  fits content shorter than that. A sheet that needs other heights passes `SheetProps(detents: ...)` where it is
  shown, never a fixed `SizedBox` or `ConstrainedBox` inside its content.
- One spring, UIKit's, moves a sheet: presenting, closing, a detent change and a spring back all trace it within a
  point. A release thrown toward its target keeps its velocity and lands with UIKit's slight overshoot; a release away
  from its target loses its velocity and lands dead.
- A release lands on the detent, or the dismissal, nearest to where `UIScrollView.DecelerationRate.fast` projects it.
  With no velocity a sheet closes once it is let go past half of its shortest detent.
- The sheet follows the finger one to one below its shortest detent and stops at its tallest, with no stretch.
- On the content, a drag up grows the sheet first and scrolls the content with what is left, in one gesture. A drag
  down moves the sheet only when it began with the content at its top; one that scrolls the content back to its top
  stops there, as iOS bounces it rather than handing it to the sheet.
- The keyboard raises the sheet's foot: a detent keeps what it shows above the keyboard, as a custom detent does on
  iOS, up to a peek below the top. iOS lifts a medium sheet to its large detent instead, which a phone's keyboard,
  about as tall as the gap between them, makes nearly the same. Since the sheet's height is a function of the inset,
  it moves with the keyboard on every frame and lands back where it was.
- While the keyboard leaves, a sheet heads for where it rests without the keyboard, from where it stands, along one
  critically damped sheet spring, as iOS 27 runs a content-sized detent re-resolved with the push
  (`.agents/ios-measurements.md`, Sheet). It no longer stands on the inset, and what is still behind the keyboard
  stays there. Before, a push, pop or drag back to a taller page in a nested sheet grew the pages from the
  transition's first frame while the inset started down a few frames later, so the sheet rose toward the taller page
  and then fell with the keyboard.
- The spring's target is where the sheet rests on the page its pages' transition ends on. `NavigatorResizable`,
  which measures the pages and runs their size from one to the next, gives that page's measured height
  (`KeyboardDeparture.destination`); each host fits it to its own geometry, the bottom sheet to its detents and the
  form card to its room. With no transition, or before the page it ends on is measured, the target is where the
  sheet rests now. While the keyboard leaves, the bottom sheet measures its pages within the room it has without the
  keyboard (`beginLayout`), so a page taller than the room above the keyboard reports its full height once it is
  measured, not once the transition has filled the old room. Until the page it ends on is measured, and for pages
  that are not paged, the target is where the sheet rests now, so it can move when the measure comes. The target is read on every frame and moves
  only with that measured height, another transition, a drag back let go short, or the focus coming back to a field;
  the spring then starts again from where the sheet stands and may turn it.
- On a phone the spring is `_SheetModel`'s `_Gliding` activity, so the sheet's height, its placement, its drag and
  its settle read one height; the form card on a tablet runs its top the same way (`_RenderFormSheetLayout`).
  Neither asks for a frame once the spring has arrived; the inset, the focus or the pages wake them. A drag that
  holds the sheet when the keyboard starts to leave keeps it throughout: the sheet stays on the inset and follows
  the finger, back up too, and only the drag's own release or cancel, through `dragEnd`, decides whether a sheet or
  route it pulled down comes back or closes; the spring takes the sheet from there if the keyboard is still leaving.
  Only a drag or a wheel that starts once the spring runs is dropped until the inset is down, as iOS 27 drops a pan
  begun after the keyboard starts down (`.agents/ios-measurements.md`, Sheet). After that a drag by the
  handle or the content takes the sheet from where it stands, past the tallest detent too: the handle moves it 1:1
  down or stretches it up, the content scrolls over a sheet that stands, and the release settles to a detent from
  there.
- `test/widgets/sheet_keyboard_leaving_test.dart` holds these for a phone and a tablet, a 330 keyboard over 16 frames
  and a 200 one, an 8-frame one for the drag, and an inset 1 to 3 frames behind the focus: every sheet moves one way,
  starts within four frames of the focus change, never stands still before it rests, and moves in no frame more than the
  spring would. In every frame the test drives, every sheet pushed, phone or tablet, stacked ones included, must have
  its card and its pages from its push until its exit transition completes, its close included, and must paint them
  unless a form card's alert fade, worked out from its route on the alert spring rather than read from the fade, rounds
  to no alpha; a presented one shows a row of its pages above the keyboard, and one opening or closing shows its pages
  wherever its card shows, as clipped by that sheet's own clip (the phone viewport's superellipse, the form card
  surface's path) and every clip between it and the pages. A drag by the handle or the content held from before the
  keyboard leaves follows the finger back and keeps the sheet; one begun after is dropped until the inset is down, and
  one let go while the keyboard still leaves hands the sheet to the spring where it stands, with no jump. They do not
  show that the card's foot never goes blank.
- Where the keyboard starts or stops carrying the sheet, that function rounds its corner (`_rounded`), so the sheet's
  speed changes smoothly. With a sharp corner a sheet stood still while the keyboard slid over the blank below short
  content and then jumped, and on the way down halted in mid-flight; the tallest detent hit the peek at the keyboard's
  full speed. Short content instead eases into the rise over half its blank, which can leave the sheet up to an eighth of
  the blank higher than its content needs, and the tallest detent slows into the peek over as much keyboard again as
  it takes to get there, up to `_peakEase`.
- Below its tallest detent a sheet floats as a card, as iOS 27's medium sheet does: it shrinks about its top to leave
  `sheetFloatInset` (8 dp) at each side and at its foot and its foot rounds to 38, in step with how far it is from the
  tallest detent (`_SheetModel.float`); the keyboard lifts it to the full width. Its top corners stay 38 at every
  detent, as iOS 27's measure in pixels, or the display's own where those are tighter. Content that fills the sheet
  lays out taller (`slackFor`) so that, shrunk, it still reaches the card's foot. Flutter measures a whole gesture at
  the scale the sheet had when the finger came down, so the model converts drags at that scale (`fingerDown`) and
  hands the content what is left in its pixels now. A bar item lifted out of a floating sheet lays out at its slot's
  size and paints at the slot's scale. A sheet page's bar items ride the page through a push rather than hold still as
  a full screen push's do (`PagedSheetRoute.computeBarItems`): the sheet resizes with the push, and an item held still
  drifted off its slot.

`_SheetModel` keeps the sheet as an activity, resting at a detent, held at a height or settling toward a detent as an
offset from it, and layout resolves the detents again every frame from the view, the keyboard and the content. A
resting or settling sheet therefore follows a page transition's size or the keyboard without being told, where a
stored height would have to be patched after each change. Below the shortest detent a drag moves the route's own
animation, so the barrier, a sheet stepped back behind this one, and the page bar under it follow the finger, and the
close continues from the release on the presentation spring (`createSimulation`).

The page under a sheet is drawn from a snapshot (`SheetCover.snapshotsPage`, with glass off) while the sheet presents or
leaves and while a drag or a settle moves it between detents, which `_SheetModel._activity` tells it through
`SheetCoverRouteMixin`: the presentation animation is complete during a detent change, and the dashboard behind a
sheet, with about 80 more layers and several `saveLayer`s than an empty page, was drawn live and in full on every frame
of it. It is live again once the sheet rests.

## Page Arrival

A pushed page is built, laid out and painted through every frame of its transition. Impeller has no raster cache, and
every offscreen pass is paid again each frame on a phone GPU. Even so, a page loads what it shows as it mounts: content
held back until the route settles slides in as an empty page and pops in once the motion has stopped, which reads worse
than the frames a load costs. What a transition must not carry is work that repeats on every refresh or every frame.

- Loads start as the widget mounts, never behind `whenRouteSettled`. `CommonTargetIcon` and `PackageIcon` show what is
  already in memory at once and load the rest right away; the editor has Rust open its file as it mounts, so the text
  itself never passes through the UI isolate. An icon still loading leaves a blank slot of its size and shows its
  fallback only once the load ends
  without an image, so a grid of placeholders is never painted only to be replaced. `whenRouteSettled`
  (`plugins/prism_ui/lib/navigator.dart`) is left for sequencing navigation, such as opening a page once the sheet above it is gone.
- Three views arrive after the motion. `EditorPage` keeps the document it opened until its route has settled and only
  then mounts CodeForge, sliding in with its spinner until then: the mount lays out, folds and highlights a screen of
  text in one frame, which a phone cannot fit in a transition frame whatever the file's size.
  `AccessView` reads the installed apps only once its route has settled and its bar items have faded in
  (`whenNothingAnimates`, not counting its own spinner), and slides in with that spinner when this run has not read
  them yet: a list of apps landing while its page moves reads as dropped frames. The spinner only repaints its own
  boundary. A list already read shows from the first frame. `MitmOptionsView` asks the platform whether its
  certificate is trusted only once its route has settled and its bar items have faded in: on Android the answer is
  built on the main thread, which the UI isolate shares, and the first ask took 43 ms of the push's first frame on a
  phone.
- A live feed holds its refreshes while its page moves and replays the latest once it is still, so a list does not
  re-rank, reorder or grow under a transition. `RouteMotionHoldMixin` (`plugins/prism_ui/lib/route_motion_hold.dart`) holds them
  while `isRouteMoving`: the page's route or a sheet carrying it is pushed, popped or dragged, a page is pushed over it,
  or a sheet covers it (`sheetCoverOf`), and until what the stop set off, such as the bar items fading in, has finished
  (`whenNothingAnimates`). The connections, requests, logs and DNS pages and the dashboard's live connections table use
  it. A feed's first content is no refresh: `showFirstContent` applies it at once while `ArrivalHold` still holds the
  push, and past `arrivalHoldLimit` keeps it until the route has settled, as `RequestsView` does with its first poll. A
  feed that trims at a cap lists through `RecordFeedList`, whose rows follow their keys and keep their stripes, so a
  refresh builds only what it added. Per-frame work spread over frames pauses the same way: the font family page
  switches one name to its own family per frame and stops while `isRouteMoving`.
- A scroll view of image tiles takes `arrivalCacheExtent` from `ArrivalCacheExtentMixin`: the rows past the viewport
  would otherwise be built in the same frame as the ones on screen, which for a screen of icon cards is most of the
  push. The extent widens at the end of the first frame after the route settles that leaves no ticker running: on a
  phone, the rows built ahead as the route settled overran a frame of the bar items still fading in. The icon grids
  (`IconGridScrollView`) and the access control list do this, and so does `ListEditorPage`, whose rows are heavy
  enough that only its list rebuilds as the extent widens, reusing the rows already built.
- A page whose content waits on what it loads (lists read from the database, file sizes, the installed fonts) shows
  nothing of it until all of it is in, then the finished content in one step: `NullStatusSwitcher.isLoading`. Its push
  never waits for the load: the page slides in with the switcher's `loadingStatus`, a page `ActivityIndicator` unless
  the page passes its `NullStatus` illustration, as the font family sheet does. On a pushed page that stays at least
  `minimumLoadingDuration` (400 ms) once shown, so a load that ends just after it appears never flashes it, and the
  content takes its place once the route has settled and nothing else animates; a home page shows it once loaded. The content comes in under a veil of the surface
  color fading off it rather than through an `Opacity` layer, and a page leaving before then never mounts it. Never a
  skeleton screen of placeholder rows: it has to guess how many rows are coming, fills in piece by piece, and rebuilds
  every row it stood in for. `SkeletonText` is for a single value inside a card that is already on screen, such as the
  dashboard's service status.
- `GlyphPainter` paints a translucent glyph through an offscreen layer. A placeholder repeated in every tile blends its
  color over the surface instead of carrying an alpha.
- `PagedSheetRoute` and `CardPageRoute` share `CardRouteMixin` (`plugins/prism_ui/lib/page_transition.dart`), iOS 27's push as
  measured on the simulator, so a page moves alike in a sheet and on its own: a critically damped 0.3 s spring set off
  at nine times its distance a second, the page below sliding back three tenths and dimming. A run of the route's
  controller that starts between frames is read a frame ahead (`DeferredPushRouteMixin`), since its first tick would
  show again what is on screen; the value it starts from stays put, as the route below links its secondary animation
  only while the two still meet. A settle or a release that pops ends once it reaches its bound
  (`ArrivingSimulation`): the controller holds an overshoot there, and a page gone off the screen would otherwise
  keep the routes below from taking taps for another half second. A spring back from a drag runs on the drag's
  follower instead, which lets it overshoot past rest as iOS's does.
- A card page going out of view, covered by a push or popping or dragged away, is drawn from a snapshot taken as it
  sets off, and live again once it rests: Impeller would draw it again in full every frame. A page coming into view,
  pushed or uncovered, stays live, since a snapshot of it would hold what it showed when last covered, such as a press
  ripple its stopped tickers froze, until it rests; for the same reason a press surface drops its sparkles once its
  tickers stop. The snapshot has no `LiquidGlassHost` over it, so each page holds one of its own: it takes the page's
  panes while the snapshot is taken, so that glass in the snapshot is drawn from a capture of the page alone, and
  leaves them to the host above while the page is live, which it finds among its parent layers. A bar item lifted into
  its overlay retakes the snapshot of its route (`retakeSnapshot`). The card moves on whole physical pixels so the
  snapshot draws as sharp as the page, and its shadow is the falloff past its leading edge, a gradient, not a blurred
  card. A pop starts at once and snapshots the page leaving even though, on a phone, that snapshot costs the raster
  thread 6 to 13 ms for the custom profile page, with or without glass: holding the pop still for one or two frames
  first moved its missed vsyncs a frame later without fewer of them, and drawing the leaving page live dropped more.
  `FadePageRoute` fades in place through a plain 200 ms `FadeTransition`.

## Requests Page View State

- `AppSettingProps.requestsView` holds what the requests page shows and how: its segment and, per segment, the status,
  the connection order, the filter conditions and the values picked from a row. It is read as the page is built and
  written as the user changes it (`views/connection/requests_memory.dart`). The search, the scroll position and the
  selection are not kept.
- A dashboard card opens the page on its own list (`RequestsEntry`): that status, newest first and unfiltered, whatever
  was last picked. Opening writes nothing; a change made there writes only what it changed, the status, the order or the
  filter (conditions and picked values together), so changing the filter on a card's list replaces the remembered
  conditions and picked values.
- The page in the navigation and a sheet over the dashboard each read the setting only as they are built, so where both
  change the same part of a segment, the later change is the one remembered.
- A condition on the text shown for a connection without a rule (global, or no rule) or on a DNS query's initiator holds
  the translated text, so it matches nothing after a language change. The condition block still shows and removes it.
- Conditions hold host names, app names and paths the user picked or typed, and go into backups with the other settings,
  as rules and bypass domains do.

## State Management

### Reaching Singletons

`lib/common/` and `lib/core/` publish process-wide singletons (`coreController`,
`system`, `preferences`, `appPath`, `request`, and others). Code that already has a
`Ref` or a `WidgetRef` reads them through a provider instead, so a test can scope a
fake to one `ProviderContainer` rather than swapping a global and relying on a
tearDown to put it back.

`coreHandlerProvider` is the established case. Every call site under
`lib/providers/`, `lib/manager/` and `lib/views/` goes through it; notifiers and
`ConsumerState` classes that touch Core repeatedly hold it as
`CoreController get _core => ref.read(coreHandlerProvider)`.

Tests override it with `coreHandlerProvider.overrideWithValue(CoreController.scoped(fake))`,
which does not claim the singleton, so each `ProviderContainer` stays isolated and a
leftover global read fails instead of resolving to the same fake.

One deliberate exception: `globalState` owns the `ProviderContainer`, so it cannot
itself live in one. Code without a `Ref` in scope, a singleton or a platform callback,
reaches providers through `globalState.container.read(...)`.

`lib/models/profile.dart` does not reach Core. `Profile.saveFile` and
`Profile.update` take a `ValidateConfig` callback, and every caller passes
`(path) => _core.validateConfig(path)`, keeping the Core handle lazy so a profile
path that never validates never resolves the controller.

The UI layer must not reach a process-wide singleton directly.
`test/lint/ui_layer_singleton_test.dart` scans `lib/ui`, `lib/views`, `lib/widgets`,
`lib/pages` and `lib/features` for `globalState.container`, the bare `coreController`
and `coreLib` globals, and direct imports of `lib/plugins/app.dart`, failing the run
on any match. Widgets reach Core through `coreHandlerProvider` / `separateCoreProvider`
(typically `CoreController get _core => ref.read(coreHandlerProvider)`) and Android
app plugin methods through `systemActionProvider`.

`globalState.measure` and `globalState.theme` stay global on purpose. Both are
context-derived caches assigned by `ThemeManager`, and tests already scope them by
assigning in the app builder (see `wrapAppScopes` in `test/helpers/test_app.dart`);
moving them into providers would touch every layout call site without changing
behaviour. `prism_ui` cannot read `globalState`, so it takes the same `Measure` from
`MeasureScope`; see UI Layer.

Startup orchestration is not on `globalState`: `init` and `attach` live in
`lib/bootstrap.dart`, above `lib/common`, because they drive the window, the
autostart entry, the tray and the permission prompts.

### Platform Layering

`lib/common/common.dart` deliberately does not export `tray.dart`, `window.dart`,
`launch.dart`, or `system_dns.dart`. Two of those modules import
`package:native/tray.dart` and `package:native/window.dart`, and `launch.dart` writes the
autostart entry; exporting them would put those packages in the compile graph of
every file that imports the barrel for a string helper. Import the specific module instead.

`test/lint/platform_layering_test.dart` enforces four rules. Three are local: the
barrel never re-exports one of those four modules, nothing under `lib/common`,
`lib/enum` or `lib/models` other than those four imports a desktop platform
package, and `lib/common` never imports the `lib/manager/manager.dart` barrel
(import the single manager needed, not the barrel). The fourth walks the barrel's whole transitive
closure and fails if *any* file in it imports one of those packages. That one is
the real invariant — the local rules only stop the shortest path, and every leak
found so far arrived through a longer one.

The shapes that keep the closure small:

- `SystemAction` talks to `WindowPort` and `TrayPort` from
  `lib/common/app_ports.dart` instead of importing `common/window.dart` and
  `common/tray.dart`. `lib/bootstrap.dart` binds `windowPort` and `trayPort` to
  the real implementations; both stay null in tests, where every call through
  them is a no-op. A test that needs the real tray assigns `trayPort` itself, as
  `test/common/tray_menu_test.dart` does.
- `lib/providers/providers.dart` re-exports `action.dart`, so `lib/state.dart`
  imports `providers/app.dart` and `providers/config.dart` directly; the barrel
  would reach the whole action layer.
- A data type in a lower layer never holds the widget that renders it, because
  that drags the whole view tree into the barrel's closure. The route table is
  `lib/views/navigation.dart` implementing `NavigationPort`, which
  `providers/state/navigation.dart` reads through and `bootstrap.init` binds;
  unbound it yields no items, so a test that renders navigation assigns
  `navigationPort` itself, as `test/pages/home_test.dart` does. `DashboardWidget`
  is plain data, since it is persisted in the app settings; the card mapping
  lives in `lib/views/dashboard/widget_registry.dart`.

`test/lint/platform_layering_test.dart` also pins that the barrel's closure
contains no `lib/views` file. Data the provider layer needs from the UI layer
goes through a port in `lib/common/app_ports.dart` rather than an import in the
other direction.

`test/lint/layer_direction_test.dart` reads the imports of `lib/common`,
`lib/enum` and `lib/models`: beyond each other they reach only `lib/ui` and
`lib/l10n`. Code there that needs a layer above moves to that layer, as
`lib/providers/http.dart`, `lib/core/error_message.dart` and
`lib/database/backup.dart` did, or that layer binds a port. The imports that still point up are listed in the test, which
fails on a new one and on a listed one that is gone. Inside `lib/common` a file
imports the files it uses, never the barrel.

### High-Frequency Buffers

`logsProvider`, `dnsQueriesProvider` and `trafficsProvider` hold a `FixedList`
(`lib/common/fixed.dart`), which trades a normal copy-on-write for a shared
buffer tagged with a generation counter. `requestsProvider` holds a
`ConnectionLog` (`lib/models/connection_log.dart`), which shares its entries the
same way: `open`, `close`, `poll` and `updateTraffic` change them in place and
return a wrapper one `revision` ahead, and the rules below hold for it too.

- `append` mutates the buffer in place and returns a new wrapper one generation
  ahead. That is what providers publish, so `updateShouldNotify` still fires.
- `list` returns an immutable copy, cached until the next mutation. It must stay
  eager: an older wrapper shares the buffer, so its contents move on. Anything
  that needs a stable view has to read `list` at the moment it is notified, not
  hold the wrapper and read later.
- Consumers that only need to know *that* the buffer changed watch `revision`,
  not `list` — selecting on the list snapshots and deep-compares the whole
  buffer on every arrival, which is what this design exists to avoid. See
  `lib/views/logs.dart` for the pattern: watch the generation, snapshot inside
  the throttled callback.

`add`/`clear` mutate in place without advancing the generation; use them only on
a buffer you own outright (seeding, resets, tests), never on published state.

### Background Work

A proxy client runs for days with nobody looking at it, so work that only feeds the UI stops when the UI cannot be
seen. There are three levels of gating:

- `appVisibleProvider` is false while the desktop window is hidden or the Android activity is in the background
  (`hidden`, `paused`, `detached`). `AppStateManager` writes it. The one-second run-time and traffic ticker in
  `RunClock` follows it. The macOS menu bar title is the exception: it shows the traffic while the window is
  hidden. `RouteTracker` and `RoutedProbe` follow it too, as described under Route Consistency.
- `ActivePollingMixin` is stricter for per-widget polls such as connections and memory. It polls only while the app is
  `resumed`, its home page is the current one, and no opaque route covers its page: the overlay turns tickers off on a
  covered page once the route over it has finished moving in, and the mixin follows `TickerMode`.
- `_NavigationPage` puts every page except the current one under a disabled `TickerMode`. Home pages are kept alive in
  the `PageView`, and Flutter does not mute tickers on a kept-alive page off screen. A spinner left on one would
  otherwise keep scheduling frames.

A provider's own `ref.listen` delivers nothing while no one listens to that provider. That is the usual state of an
action notifier, which is only ever read. A derived provider it listens to is never recomputed, and even a `ref.read`
of it returns a stale value. So an action that has to follow a signal listens to the keep-alive provider that holds
it, as `RunClock` does with `appVisibleProvider`, not to a provider derived from that.

On Android the Core does not react to the screen or to Doze. Doze's firewall keeps apps without an exemption off the
network before their traffic reaches the TUN, so what still arrives is traffic Doze allows, FCM among it; suspending the
tunnel rejects exactly that and stalls push reconnects until their backoff runs out. The VPN service keeps its own
network as a foreground service (`dumpsys netpolicy` shows its `DOZE` block allowed by `FOREGROUND`), so health checks
keep producing real results: holding them blocks the re-check mihomo runs after repeated dial failures, which is how a
`url-test` group leaves a dead node, and hiding their failures hides the truth. Nothing re-probes on resume either:
every proxy group is a provider, `select` groups included, and checking one tests every node in it. Should a ROM be
shown to cut the VPN's own network while the screen is off, holding back failures measured then needs only a screen
on/off signal.

## Database

The app uses Drift/SQLite in `lib/database/`. `schemaVersion` in `lib/database/database.dart` is the migration
counter; a schema change bumps it and goes into the one step the coming release takes, as the Migrations section of
`.agents/rules.md` describes.

Traffic statistics live apart in `usage.sqlite` (`lib/database/usage.dart`, its own `schemaVersion`). It names the apps
and domains visited, so app backups never carry it, system backups leave it and its files out
(`res/xml/backup_rules.xml`, `data_extraction_rules.xml`), the Android spool lives in `noBackupFilesDir`, and clearing
app data deletes it.

The Core counts in memory only, and one side takes batches from it: `UsageAction` on desktop and iOS, `UsageSpool` on
Android. A collection takes one batch, since a busy connection never leaves the Core with nothing to give. `CoreManager`
has `UsageAction` collect on connect, on return to the foreground, every minute on desktop and iOS (on Android the
minutes are the service's), and once more before a Core is restarted or closed; the statistics page collects once each
time it is shown and keeps no timer. The switch is read at every take, so no caller reopens a recording that was
stopped. On desktop and iOS, closing the switch takes the last batch and always sends `usage.stop`. A close made while
disconnected takes none and owes its stop: the first collection after the reconnect delivers it before taking anything,
even when the switch was turned on again meanwhile, and the connect event sends it at once if the switch is still off.
A collection takes only from the session that was ready when it was accepted, so a connection that replaced it is not
taken from past a close accepted after it.

On Android the Core outlives the engine and only the service takes from it. `UsageSpool` (`android/app`) is driven by
`UsageCollector` from the published run state and the screen, and never owns service intent. It takes a batch when a
run is first seen; every minute while the screen is on, and just after each quarter hour, as the Core closes a slot,
while it is off; one at each change of the screen, so going off keeps the last minute; two as the run ends, since the
first may only answer a batch left over; and, once the switch is off, the last two of a recording still open and then
`usage.stop`.

The switch is the `setUsageRecording` command. The service channel hands it to `UsageSpool.accept` on the platform
thread, without I/O, onto an ordered queue, and answers with the outcome of carrying that switch out, so traffic between
two answers is counted exactly when the first opened the recording. A switch that fails, and every switch queued behind
it, is answered as failed, though the next step retries it. Every step first carries the queue out in order, an on
opening the recording with a take and an off closing it, and drops a switch only once it is done.
`Service.setUsageRecording` sends a switch only after the one before was answered, and `AndroidManager` then has
`UsageAction` store what a close kept. At process start `UsageCollector.launch` accepts the choice Flutter last saved,
so a start without the engine records as the user chose.

Each take, the write of its batch to the spool and its ack are one step under one lock. The batches of a quarter hour
share one file, `<id of its first batch>.json`, replaced by one rename as each is added, so a kill leaves it with or
without that batch. A listed file never changes again, so what the app drops is what it read, and a new process starts a
file of its own. A batch the Core gives again because its ack failed is only acked, since the app may have stored and
dropped it by then. With 2000 files in the spool a periodic step takes nothing and the Core keeps counting; the last two
takes of a run or of a recording the switch closed are kept past that limit, since a stop or the end of the process may
follow them.

`UsageAction` never takes on Android: a collection asks the service for a step (`collectUsage`, answered once the step
is done), then stores the kept files, and a batch the service writes is announced (`usageKept`) so an app on screen
stores it without asking, and a minute holds one take. Files are stored oldest first, `usageFilesPerStore` at a time,
each group in one transaction and dropped only after it commits; only the app drops them. The last collection before an
exit or a restart only stores, since an exit leaves the Core running and the service takes at the run's end. The
database marks only the last batch it stored, which is enough with one taker: files stored but not dropped come again
at the head of the list with that one among them, so everything up to it is skipped.

Clearing app data, with the switch on and nothing queued, first queues an on in place of the one carried out, so the
next step, or an on sent again, reopens the recording before it is answered; this comes before the stop, since a stop
that took effect but failed to answer would otherwise leave the switch counted as on. Then it stops the Core's recording
and, only once that succeeded, clears the spool, after `UsageAction.close` has waited for the step in flight. A Core
that did not start holds nothing to stop (the JNI open answers 0 for that alone); a session that failed to open, greet
or send fails the clear and leaves the spool.

`ingest` builds its statements `usageIngestSlice` entries at a time, so a batch of tens of thousands never holds the UI
isolate for a frame. Counts of a process the system kills are lost with the Core's memory: on Android up to a minute of
them with the screen on and a quarter hour with it off. A spool at its limit, about three weeks without opening the app,
keeps its counts in the Core's memory until the app is opened.

`IpQualities` is a cache of IP quality lookups that backups carry and a restore never reads. `MitmModules` holds the
Surge modules and Loon plugins of HTTPS decryption with their argument values; their content and the files they
download live under `mitm/` (HTTPS Decryption).

`Profiles.type` is `file`, `url` or `custom`, fixed when the profile is created. A rule belongs to whoever its
`profile_id` names: no profile makes it global, a file or url profile's rules are what its standard extension adds, and
a custom profile's rules are all the rules it has. `DisabledRules` lets a profile leave out a global rule. Proxy groups
and dialers exist only on custom profiles. Every one of these rows cascades with its profile. Rule and proxy-group
ordering use fractional indexing.

A custom profile has no file and no extension: `SetupAction.getProfile` builds its config from an empty map plus its
groups and rules, and `clashConfigProvider` answers an empty `ClashConfig` for it. Its groups name app-level custom
proxies directly, and the config declares only the ones some group names; they take nodes from every file or url
profile too, each a file proxy provider under its label. A custom profile is never a provider itself. App-level
`ClashProviders` rows are rule providers only, and only custom profiles are offered them.

A custom profile names groups, local proxies, provider profiles and rule sets by name, mihomo's own strings included
(a DNS server's `#proxy`, a `rule-set:` policy key, the sniffer's lists). `lib/models/references.dart` reads and
renames every such place, and renames, delete prompts, provider injection and the profile checks all go through it;
`test/models/references_test.dart` fails when `config.go` reads a name somewhere it does not. A rename is detected
where the row is written, so every path carries it. A local proxy may not share a name with any custom profile's
group, as both live in mihomo's one namespace; where older data has both, the name means the group in that profile
and a proxy rename leaves it alone. `Profiles` writes rows one at a time from the state as it then stands, so a rename
rewriting custom profiles is never written over by a put issued before it landed.

An app-level rule set's behavior and format are what the Core's `inspectRuleSet` found in its source, never a user
choice, and are stored only to show them. The config names the source at `getProviderCachePath(fileName)` and neither
type, so the Core reads both from the content at every load. The Core downloads a remote set too and mihomo sees it as a
`file` provider, so a sync goes through `ClashProvidersAction`, not mihomo's HTTP vehicle.
`ClashProvidersAction.prepare` downloads a missing remote source while the config is built, since backups carry only
local sources.

`IconSets` and `IconRecords` only feed the proxy-group icon picker. A set is an icon gallery in the format Quantumult X
and Loon subscribe to, kept whole as one JSON column; a record is an icon the user saved on a group, written on save and
never by merely displaying it. A group stores the icon string itself, a URL or a data URI, never a reference to a set,
so renaming, syncing or deleting a set leaves every group as it was.

### Unreadable Stored Data

Preferences, database rows and backups can hold values this build cannot read: an enum a newer build wrote before a
downgrade, a fork sharing the data directory, a hand edit. Reading them gives up the smallest unit it can and never
fails startup or a whole restore.

- `Config.fromJson` and every `safeFromJson` decoder go through `decodeSalvaging`, which keeps each value the strict
  decoder accepts, descending into maps and lists, and leaves the rest at their defaults; a list or section none of
  whose entries can be read falls back to its default rather than to empty. Only the migration uses
  `Config.strictFromJson`, since it tells legacy data apart by the failure. A field's own `fromJson` throws on what it
  cannot read instead of restoring a default for the whole field, so the salvage around it drops just that entry.
- DAO entity queries read through `TableInfo.readable`, which skips a row it cannot map and leaves it in the table. A
  profile's JSON columns that hold selection state, subscription info or overrides fall back to empty instead, so the
  profile stays listed.
- Rules, disabled rules and proxy groups are the exception and read strictly, in the app and from a backup alike; a
  damaged row fails loudly (Invalid Configuration in `rules.md`).
- Code that deletes files or rows by comparing against what a query listed must use raw ids (`ProfilesDao.ids`,
  `ScriptsDao.ids`, `ClashProvidersDao.fileNames`), or it deletes what a skipped row owns. Startup reorders profiles
  with `Profiles.reorder`, which writes rows but never deletes them.

## Manager Stack

`buildManagerStack()` in `lib/application.dart` nests the managers of `lib/manager/`, and `test/application_test.dart`
asserts the whole order. The order is an ownership contract, not a layout detail. `ConnectivityManager` sits below
`CoreManager` because its `onConnectivityChanged` callback reads Core-backed state, so Core must already be mounted
when it fires. `ThemeManager` sits above the platform managers so a platform manager can read the theme. The platform
slots are exclusive: no desktop manager appears on mobile and no mobile manager on desktop.

## Core Controller and Actions

Wire types become app models only through the functions of `lib/core/api/mapping.dart` (`ModelApi` and `CoreController`
call them and define none), and app models become wire arguments there too (`configPatchOf`, `coreOptionsArgOf`);
the rest of `lib/core/api` stays free of app models.

The action notifiers live under `lib/providers/actions/` as `part`s of `lib/providers/action.dart`, which consumers
import. A restore is staged by `lib/database/backup.dart` without touching the data directory: files, database rows and
settings are applied only after the whole archive has been read and validated.

`UpdatingKeys` in `lib/providers/app.dart` owns every per-entity updating flag; `isUpdatingProvider(key)` is the
read-only view widgets watch. Callers pair `start(key, scope: ...)` with `stop(key, operation)` using the returned
token, so overlapping operations on one key are reference counted and a late `stop` from a superseded operation
cannot clear a newer one. Keys started with `UpdatingScope.core` depend on the Core to make progress, so
`UpdatingKeys` discards them itself when `coreStatusProvider` leaves `connected` — that is the state's own
invariant, not a policy, and it must stay inside the notifier where no warm-up ordering can miss it.
`UpdatingScope.local` keys (profile updates run entirely in Dart) survive a Core restart. `UpdatingAction` holds
only the policy half: the periodic sweep that discards a key stuck past `updatingStaleTimeout`. Do not move the
timeout back into `UpdatingKeys`, and do not widen the disconnect reset to every scope.

## Developer Build

`--dart-define=DEVELOPER=true` builds a FlClash that never changes the host network, so a development build can run
next to an installed one. It is a compile-time constant with two faces: `developerBuild` in `lib/common/constant.dart`
for the process-wide handles that exist before the provider container, and `isDeveloperBuildProvider` in
`lib/providers/app.dart` for everything reached through Riverpod, which is also what tests override. Settings are never
rewritten; each owner reads the flag where it would otherwise act:

- Core config: `effectiveConfigOf` is the one place the profile path and `updateConfig` derive what
  the Core receives from the user's `PatchClashConfig`. In a Developer build it reports `tun.enable: false` and
  `ExternalControllerStatus.close`, so the generated profile and every `updateConfig` carry no TUN and an empty
  `external-controller`, which binds no controller port, while the settings keep the
  user's values and the installed app keeps `127.0.0.1:9090`. `SetupAction.requestAdmin` skips authorization.
- System clock, profile listeners and firewall rules: every recipe goes with `host-effects: false`, so the Core turns
  off `ntp.write-to-system`, `listeners`, `tunnels`, `ss-config`, `vmess-config`, `tuic-server`, `iptables` and
  `dns.listen` whoever set them, and a later `config.patch` that would turn on TUN or the controller is refused.
- System proxy: `systemProxyQueue` in `lib/common/proxy.dart` is `null`, so `ProxyManager` and exit cleanup never
  write the OS setting, not even the stop that would clear what the installed app configured.
- System DNS: with no TUN in the generated profile the Core registers no resolver, and `restoreLegacySystemDns` does
  not run. The restore matters because a profile or release build shares the preferences of the installed app (only a
  macOS or Android debug build has its own bundle id) and would restore from its record.
- Login item: the `autoLaunch` handle in `lib/common/launch.dart` is `null`, so neither the boot sync nor the setting
  listener registers the build's executable or removes the installed app's entry, which on Windows is the same
  `FlClash` value in the user's Run key.
- Privileged Core: `CoreService` resolves the launcher with `hasHelper: false`, which is the direct child-process path
  on every desktop platform; the Helper keeps managing the installed app's Core.
- Core listeners: `SetupAction` never calls `startEngine` or `stopEngine`, for a run or for an on-demand
  suspension, so the Core's `isRunning` stays false and `updateListeners` binds nothing, while `isStartProvider`
  and `applyProfile` behave as usual. The installed app keeps the mixed, DNS and other loopback ports.
- Android: `sharedStateProvider` hands the service `VpnOptions.enable: false` and `systemProxy: false`, so the
  foreground service runs without a `VpnService`.
- Wi-Fi SSID: `ConnectivityManager` never reads the SSID and `LocationPermissions.refresh` neither checks
  nor requests location authorization, so `currentSSIDProvider` stays `null` and the excluded-network suspend never
  trips. `native`'s macOS `wifi` module builds its `CLLocationManager` on the first call, so a build that never
  asks never reaches locationd or wifid.
- Global hotkeys: `HotKeyManager` neither subscribes to hotkey events nor registers the configured shortcuts with the
  OS; the in-window `Shortcuts` (close window, escape) stay.
- URL schemes and launcher shortcuts: `Window.init` skips the Windows registry and Linux desktop-entry registration
  of the `clash` schemes, and Android never calls `initShortcuts`.
- Trust store: `MitmTrustState` neither installs a CA nor removes the one a new CA replaces, and the HTTPS
  decryption page offers no install row, so no CA reaches or leaves the keychain, the Windows root store, the Linux
  anchors and NSS databases, or Android's installer; the read-only trust check and the export still work.
- Presentation: `AppEnvManager` shows a `DEVELOPER` banner ahead of the channel banner, and `TrayState.developerBuild` gives
  the tray the `status_4` bug icon and a tooltip of `developerAppTitle` over `developerNoSystemChanges`; the menu and the macOS traffic title are the normal ones.

A new host integration, anything that changes the OS's routes, proxy, DNS, login items, privileges or VPN state, or
that asks the OS for a permission, a global shortcut or a registration, must consult the flag at its owner in the same way and get a test that overrides `isDeveloperBuildProvider`.

## Build System

`tool/package.dart` is the release build orchestrator (see Packaging below): it writes `env.json` (`APP_ENV`, and
`RELEASE_TAG` for a tagged build), runs
`flutter build`, and leaves the Core artifacts to the build hook.

The desktop Concord core and the Rust helper are built by a Dart build hook; Android's Core is built by Gradle (see Android
Core Build). `plugins/setup/hook/build.dart` only constructs
`CoreBuilder`, a `package:hooks` `Builder` in `plugins/setup/setup_hooks/`, the same shape `native` uses. Flutter
runs it for every platform build and for `flutter test`, once per target architecture. `CoreBuilder` turns the hook
input into a `BuildRequest` (repository root, `Target`) and hands it to `buildPlatform`. It lives in
`setup_hooks` so `dart test` there can cover it; a test run of `plugins/setup` itself would execute the hook.

What the hook protocol forces:

- `PATH` arrives unextended, so `runCommand` appends the Homebrew and `~/.cargo/bin` locations that Xcode's and Gradle's
  stripped `PATH` hides.
- `SDKROOT` does not arrive either, and inside Xcode's build phases `clang` on `PATH` is the toolchain's own, which
  finds no system header without it. The hook gives the `cargo` that runs dist `SDKROOT` from `xcrun`, and dist hands
  it on to the Core's and the Tailscale library's compiles. A `flutter test` whose `PATH` picks `/usr/bin/clang`, which supplies an SDK itself, can fill the cache and
  hide a missing one, so only a cold build proves it.
- The hook does not know the build mode: the protocol carries none and `linkingEnabled` only says whether link hooks
  run, so nothing in the hook branches on debug versus release. It cannot tell `flutter test` from a build either; the
  `build_assets: false` user-define in the root `pubspec.yaml` is the one switch (see `.agents/commands.md`), and
  `tool/package.dart` refuses to package while it is set.
- The hook declares the files it read, the *directory* it published and the `current` file: `hooks_runner` hashes a
  file by content and a directory by child names, so the set directory catches a removed member without MD5-ing a
  55 MB Core on every build, and `current`, which installers read to choose the set, reruns the hook when it is
  removed or changed. A rebuild touches those directories after the runner's cutoff, so the next build runs the hook once more and
  Cargo answers it; that extra run is expected. It also declares every directory dist lists as read, so a source file
  added to one, such as a new `.go` file in a vendored package, reruns the hook.
- The runner discards hook output on success, even under `-v`, so the hook mirrors it into
  `.dart_tool/setup_build_cache/hook.log` (rotated at 512 KB), one `===` header per invocation.

Platform projects copy the artifacts out of `libclash/`; application code must not import `plugins/setup`. The hook
publishes each target's artifacts as one set: a directory under `libclash/<target>/` named by the files' content and
modes, written in full under `.partial/` and renamed into place, then a one-line `current` naming it, renamed over the
old one. The set's `manifest.json` lists its members; CMake's `install(CODE)` (CMake 3.19 or later, for
`string(JSON)`; it says so and stops on an older one) and Xcode's `Stage Core` read `current` once and copy exactly
those members, failing on a missing one and leaving anything else in the directory behind. An interrupted publish or a
failed Helper build therefore leaves the last whole set installed. The rename is `MoveFileExW` with
`MOVEFILE_REPLACE_EXISTING` on Windows, which fails while an install holds `current` open; the hook then fails and the
build is rerun. The hook never changes or removes a published set, since nothing knows when the last install reading
it is done: it reuses a set whose members still have their bytes and permissions, as Concord's dist reuses its own
output, and fails naming the directory to delete when they do not. Old sets stay until someone deletes
`libclash/<target>/` (`.agents/commands.md`). The file names are fixed: `FlClashCore` (`coreFileName` in
`lib/common/release_asset.dart`) and `FlClashHelperService` (`appHelperService`), which `artifact_set.dart` repeats;
`test/core/desktop/helper_service_key_test.dart` checks them, the layout root, `current` and `manifest.json` against
the fields CMake, Xcode and the installer actually use. Every
desktop platform also gets Concord's Tailscale library (`libconcord_tsnet.dylib`, `libconcord_tsnet.so`,
`concord_tsnet.dll`). dist builds it through the Core's build script, the Core compiles in its SHA-256 and loads it only
when the bytes match, and `dist.json` names both files, their hashes and every file and directory the build read;
packaging checks the bundled Core still names the bundled library's hash:

- Android: nothing. The hook returns without building, because the `:core` Gradle module runs dist for every ABI in
  one `cargoCore` task, builds `libcore_jni.so` against it, and copies exactly the three named files of this run's ABIs
  into its cleared output, failing on a missing one, so an ABI left out of a later build leaves nothing behind. The library is unpinned there: the APK
  signature and the app-private library directory protect it.
- macOS: a standalone `FlClashCore` and the library, both in `Contents/MacOS`, from the set `libclash/macos/current`
  names; its `manifest.json` lists the two and stays out of the bundle. dist signs the
  library ad hoc before the Core hashes it, and `Copy Core` copies it without re-signing, so the bytes the Core pins are the ones it loads
  when TUN mode makes it setuid root. `Release.xcconfig` pins release and profile `ARCHS` to the host because
  flutter_tools otherwise builds a universal binary and every artifact ships one slice. The packager overrides it with
  `FLUTTER_XCODE_ARCHS`, which reaches xcodebuild's command line and so the Swift packages too, and one Mac builds either
  package. It also sets `FLUTTER_MACOS_ARM64_ONLY=false`, because flutter_tools puts its own `ARCHS=arm64` after that one
  when the feature is on; a global `flutter config` outranks the variable, so the packager reads the slice back from the
  app and the Core. The hook builds the Core and library for whichever slice Flutter asks for, into the same
  `libclash/macos/`. The `Stage Core` phase copies the set after the hook may have published a new one and fails when none
  is published or a file lacks a slice for `ARCHS`, so a skipped hook cannot stage a stale Core silently.
- Linux and Windows: `FlClashCore`, the library, the Rust `FlClashHelperService`, and a `manifest.json` holding
  `coreSha256` and listing all four, in one set under `libclash/<Flutter target platform>/` (`libclash/windows-arm64/`), which CMake reads as
  `libclash/${FLUTTER_TARGET_PLATFORM}`, so building one architecture never rewrites another's artifacts and a skipped
  hook still finds its own; the Core builds before the Helper because the Helper embeds its hash, and the set is
  published only after both. The Windows bundle places `manifest.json` beside the executable. A Helper running from a Debug build keeps its exe open and the install
  fails behind an opaque `MSB3073`, so `windows/CMakeLists.txt` stops it from an `install(CODE)` step for the `Debug`
  configuration only, and only when the staged Helper differs from the installed one; that step is where the
  configuration is known, and a Release install never stops a registered service. The step matches the process by
  executable path rather than image name, so a Helper registered from an installed release keeps running.

The Core and the library have no cache of setup's own: Cargo decides what is stale, and the Core's build script reruns
Go when any file Go reads changes, a local `replace` target included. The hook runs dist on every call, under the
target's lock in `.dart_tool/setup_build_cache/v1/`:

- dist publishes into `.dart_tool/setup_build_cache/dist/<target>/`. The set's name hashes each file's SHA-256 and
  permissions, so an unchanged build finds `current` already naming it and writes nothing.
- A failed dist leaves no `dist.json`; the hook fails and the published set stays as it was.
- On Windows and Linux the Helper keeps a fingerprint cache under the same directory. Its fingerprints cover its Rust
  sources and manifests, Cargo/Rust toolchains and flags, and the expected Core SHA256. A hit requires the fingerprint
  and every recorded output's path, size and modification state to match; records are written only after a successful
  build.
- `flutter clean` removes `.dart_tool` and forces one full rebuild.

Build configuration defaults live in `plugins/setup/setup_hooks/lib/src/options.dart` and can be overridden via the root
`build_config.yaml`, which holds `concord_dir`, `core_bundle_id`, `product_name` and `helper_dir`. On macOS the hook hands dist a plist with `core_bundle_id`, which it links into the Core as its
`__info_plist`, so codesign signs the
Core under that identifier instead of `FlClashCore-<hash>`; macOS 27 shows a Core that is not root the sockets of other
processes, which `PROCESS-NAME` rules need, only when its identifier contains a dot.

### Packaging

`tool/package.dart` (sources in `tool/src/package/`) runs one
`flutter build` per platform, then the native tool of each format: Inno Setup's `ISCC` for the installer, `appdmg`,
`dpkg-deb`, `rpmbuild` and `appimagetool`; the portable zip is written in Dart. `--dry-run` prints every artifact name
and step without building, for any platform.

- Inputs stay per format in `<os>/packaging/<format>/make_config.yaml`; the packager reads only the keys it uses. The
  Linux binary name and window class come from `BINARY_NAME` and `APPLICATION_ID` in `linux/CMakeLists.txt`.
  `windows/packaging/exe/inno_setup.iss` takes `{{NAME}}` placeholders, filled by `innoVariables`, and nothing else.
- Names come from `releaseAssetName` in `lib/common/release_asset.dart`, which the in-app updater also uses:
  `FlClash-<version>-<os>-<arch>[-<form>].<ext>`. The version is the `v*` tag on `HEAD` without its `v` and with `+`
  turned into `.` (GitHub rewrites `+` in asset names), else `<pubspec version>-nightly.<commit date>.<sha7>`. The
  packager refuses a tag that is not `vX.Y.Z` or `vX.Y.Z-pre.N[+M]`, such as an old `-rs.N` one. The form is `setup`
  or `portable` on Windows and absent elsewhere.
- Each run writes `dist/manifest.json` and `FlClash-<version>-SHA256SUMS`. The release job merges the per-platform
  runs with `dart run tool/package.dart merge`, checks the result with `check` (Release File Names in the `release` skill),
  and its release notes, Homebrew cask and F-Droid copy read names from the merged manifest.
- Kept from the fork's patches: package trees normalized to 0755/0644 before `dpkg-deb`, `rpmbuild` and
  `appimagetool` (see Linux Helper below); `dpkg-deb -Zxz`, because the dpkg of UOS and other Debian derivatives
  cannot unpack Ubuntu's default zstd; `StartupWMClass` in every desktop entry; an `AppRun` that passes its arguments
  on and appends to `LD_LIBRARY_PATH`; and an AppImage that leaves `libstdc++`, glibc, the GL stack and the other
  libraries in `appImageSystemLibraries` to the host, since a bundled `libstdc++` older than the host's breaks Mesa.

#### Android Core Sessions

`libconcord.so` holds one Core per process, and every client reaches it through a session of its JSON-RPC server, opened in
`concord-ffi` (`crates/ffi`; its C ABI is `concord_open`, `concord_send`, `concord_close`,
`concord_adopt_fd`, `concord_init_dart_api`). A session lives until its owner closes it or its receiver reports the host
gone, and ending one cancels every subscription it started. Two clients hold one each, independently:

- The Flutter engine's. `FfiFrameChannel` opens it on `Dart_PostCObject` to its own `ReceivePort`; a post to a
  port that no longer exists returns false, which ends the session, so an isolate that dies without closing it still
  releases its subscriptions. Dart also reports the session id to `ServicePlugin` (`session`), which closes it when the
  engine detaches. Never reach the Core from Dart through `NativeCallable.listener`: calling it after its isolate is gone is
  undefined behavior, and the VPN service outlives the engine.
- The service's own, `CoreClient` in `:core` over `NativeCore`, opened on first use. The VPN service, `NetworkObserver`,
  the notification (a `traffic.watch`) and the memory callbacks reach the Core through `Core.kt`'s typed calls on it, so none
  needs a Flutter engine. Its callbacks run on the Core's threads and must not block. When the Core releases the receiver,
  JNI notifies that session so pending calls fail and watches can reopen even if no further frame is sent.

`PlatformHost` (`protect`, `resolveUid`, `resolvePackage`) is no session: it is registered through JNI beside `tun.start`,
whose `inherited` source names the descriptor `concord_adopt_fd` took over. `Core.startTun` registers the host before the call
and `stopTun` clears it after; a start that fails clears it too.

Loading follows one rule: Kotlin's `System.loadLibrary("core_jni")` loads `libconcord.so` with it and runs the
glue's `JNI_OnLoad`, which starts the Core with `concord_start` and attaches every Core thread to the JVM, and Dart's
`DynamicLibrary.open('libconcord.so')` then finds the same image. `ServicePlugin`'s `init` therefore answers only after the
load when the frames are FFI, and Dart opens the library only after `init`.

#### Android Core Build

`android/core/build.gradle.kts` registers `cargoCore`, which per ABI runs Concord's `xtask dist` for the Android triple
into the task's temporary directory, then builds `android/core/jni` against the Core dist published there
(`CONCORD_LIB_DIR`) in the same target directory. It then clears `build/cargo/jniLibs` and copies, by name, each ABI's
Core and Tailscale library as `dist.json` names them (`libconcord.so`, `libconcord_tsnet.so`) and its
`libcore_jni.so`; a source missing by then fails the task, and an ABI this run did not build leaves nothing behind.
The directory reaches every variant through `variant.sources.jniLibs.addGeneratedSourceDirectory`. The glue pins its own toolchain and lockfile; only `open.rs`, which says what `openSession` answers from what Concord
answered at load (0 only for a core known not to have started), builds on the host, where `cargo test --lib` runs it; the Kotlin
sources, `Mobile` included, are in `android/core/src/main/java`. Gradle runs the cargo build before any task that needs the
library, in every variant and whether or not Flutter started the build. The task is never up to date
(`outputs.upToDateWhen { false }`): dist and Cargo decide what to rebuild, as they do for the hook.

- `cargo` is found on `PATH` or in `~/.cargo/bin`, `/opt/homebrew/bin` and `/usr/local/bin`, which Android Studio's GUI
  `PATH` leaves out; the build fails with a message when it is missing.
- The ABIs come from the `target-platform` property Flutter passes, and default to all three for a Gradle build Flutter
  did not start. The NDK is AGP's `ndkVersion` NDK, so the Core and the app share one NDK, and the clang API level is the
  app's `minSdk`.
- The task points the C and C++ compilers, `ar`, the linker and a CMake toolchain file at that NDK for `boring-sys`, and
  links libc++ statically because the APK ships no `libc++_shared.so`.
- `android/core/consumer-rules.pro` keeps `com.follow.clash.core.mobile.**`, `FrameReceiver` and `PlatformHost`, the
  classes JNI looks up by name.
- The CI `android` job compiles `:core` without Flutter, so it passes `-Ptarget-platform=android-arm64` to build one ABI.

## code_forge Plugin

`CodeForgeController` is the document; its text lives in the Rust `RopeBridge`.

- A document arrives as a `CodeForgeDocument`, which `load` swaps in as a copy of its rope that costs nothing to make.
  `openFile` reads the file, checks it is UTF-8 and turns CRLF into LF on a Rust worker thread; `fromText` encodes a
  string of 128K UTF-16 code units or more in an isolate first. Bytes past 256 KiB go over in pieces through
  `RopeUpload`, since the Dart side copies all a call carries in one go. `EditorPage` drops a document that a later one
  supersedes while it builds.
- A text that long is never held as a Dart string. `isModified` compares the rope with a copy of the one loaded inside
  Rust; `readBytes` and `readText` copy it out off the UI isolate; find searches, and replace-all rewrites, a byte copy
  in an isolate, keeps the matches packed in an `Int32List`, and records replace-all as one `DocumentOperation` that
  swaps whole ropes. `EditorPage` hands its callbacks an `EditorContent` to read the text from for the same reason.
- Rust counts offsets in Unicode scalars and Flutter in UTF-16 code units. Convert at the boundary with
  `text_offsets.dart`; a mixed-up offset only shows up with astral characters such as emoji, so tests use them.
- The renderer learns what changed from `takeChange()`, whose `lines` (first line, lines removed, lines inserted) let it
  follow edits without reading the whole text; a whole-text `text =` assignment marks the change `replaced` and resets
  the renderer instead.
- The input method is handed a window of the document around the caret, at most 4096 characters, and its deltas are
  mapped through that window, so the platform has to hold the current one: a caret move that shifts the window, the
  input method's own included, sends it again. A selection can reach past the window; when the platform removes the
  selection it sees, the controller removes the rest with it, as one undo step. Gboard does that by collapsing the
  selection and deleting what it saw, then composes the typed letter before a newly sent window reaches it: deltas
  made on a window already replaced are not mapped through the new one, and only what they typed is kept. A line
  longer than the window gets one cut by character count, which stays where it is until the caret nears an end of it,
  or every key would replace it. A caret move can put a window of the very same text further along; an edit the
  platform then makes at the caret it had is mapped through the window it still holds.
- A selection the input method collapsed is still the one to replace only while the caret rests at the end it was
  left at; Gboard's spacebar caret gesture collapses to the middle and moves on, which lets it go. The platform's own
  cut (Gboard's text-editing panel) arrives as a lone deletion of the live selection and copies only the window's
  part, so the controller rewrites the clipboard with the whole selection. That panel's select-all and copy still
  reach only the window. Gboard types over a selection in two batches, the removal and then the letter: the second
  joins the undo step of the first, and undoing it gives the selection back.
- A composition is drawn over the document and written into it only when it ends, so whatever reads or rewrites the
  document from outside the input method commits it first: saving, leaving the page, accepting a suggestion, a
  snippet, find's replace, and `UndoRedoController`'s `undo`/`redo` through the `settleInput` callback the controller
  registers. Losing focus and a closing connection commit it too rather than drop it. Typing that ends a composition,
  Enter or a bracket, goes through the typing path so it still indents and pairs. Android ends one with an empty
  delta batch when the keyboard is hidden.
- A caret the input method moves has to set `selection` on the change record like any other move, or the renderer
  neither repaints nor follows it.
- A line's fold comes from the renderer's `_computeFoldRangeForLine` up to 10000 lines and from `compute_all` in
  `native`'s `editor/folds.rs` past that, and the two must find the same ranges; `folding_test.dart` compares them on
  one document. The per-line pass reads the lines below a line in batches that grow as it goes: one call into the
  rope per line spends a frame on a key heading thousands of lines. A folded range, and the folded ranges inside it
  that it folds again when it opens, outlive an edit
  only while the text still gives that range. An edit reports the lines it changed, not where in them, so a fold
  heading a line inside an edit that changes the line count is opened rather than guessed at; `replaceText`, which
  find's replace-all uses on a shorter text, rewrites only the span that differs to keep that to the lines between its
  matches.
- The caret never rests on a line a fold hides: folding over it moves it to the heading line, the keyboard steps over
  the fold, and a caret put there any other way opens it.
- The controller reaches the mounted editor only through the `CodeForgeView` it attaches, which the editor's state
  implements by forwarding to its renderer.
- FlClash supplies the suggestion popup, context menu and scrollbar; the package has no built-in versions of them.
  It also passes the vertical scroll controller, `sheetScrollController`, so the editor in a sheet grows and closes
  the sheet as a list does.
- `Rope` keeps its length and line count between its own `insert` and `delete`, which every edit goes through, so
  `core` is only for Rust calls that read.
- `isMobile` comes from `Platform`, so host tests never reach the touch branches (selection handles, long press,
  magnifier); check those on an Android emulator.
- A touch drag that moves the selection (a handle, the gutter, a long press that moves on) is won by
  `_SelectionDragHold`: the scroll views stand aside for it, and a sheet or route around the editor would take it.

## Desktop Window

`package:native/window.dart` exposes `desktopWindow` (`DesktopWindow`) over `native`'s `window/` module.
`lib/common/window.dart` and
`lib/manager/window_manager.dart` are the only application callers; tests swap in `FakeDesktopWindow`
(`test/helpers/fake_desktop_window.dart`) through `DesktopWindow.instance`. Coordinates and sizes are logical pixels with
a top-left origin on every platform; Windows converts with `GetDpiForWindow`. The `activate` event (another launch or
a Dock reopen asked for the window) shows nothing natively.

- Threading: every `api/window.rs` function is an ordinary asynchronous bridge call that hands its work to the
  platform's main thread and waits for it there: a job posted to the top-level window (a registered `flclash.window.job`
  message) on Windows, the main dispatch queue on macOS, a GLib idle source on Linux. None is `#[frb(sync)]`, though
  Flutter 3.50 runs the UI isolate on that thread: a resize or a drag runs a nested loop that services engine tasks,
  which must not find Dart in the middle of an FFI call. State lives in a thread-local on the main thread in `Cell`s,
  never borrowed across a platform call, because those calls re-enter the module's own handlers synchronously.
- Finding the window and its messages: Windows' runner loads `native.dll` before the engine (`windows/runner/native.h`)
  and keeps it, so Dart's later load gets the same module. `FlutterWindow::MessageHandler` calls the exported
  `flclash_window_message` after `HandleTopLevelWindowProc`, where a plugin's top-level delegate ran, rather than
  `SetWindowSubclass`, which would run first and consume the minimize `WM_SIZE` before the runner forwards it to the
  engine. The first message records the top-level `HWND`; `ensureInitialized` finds the `FLUTTERVIEW` child. macOS takes
  the `NSApp` window whose content view controller is a `FlutterViewController` and becomes its delegate; the
  `AppDelegate` posts `FlClashApplicationShouldTerminate` and `FlClashApplicationReopen` notifications that the module
  observes. Linux takes the toplevel whose child is the `FlView`, connects GTK signals, and adds an `activate-window`
  action to the `GApplication`, which the runner activates when a relaunch reaches the running instance.
- Messages that need an answer at once (`WM_NCCALCSIZE`, `WM_NCHITTEST`, `WM_GETMINMAXINFO`, `WM_CLOSE`,
  `windowShouldClose:`, `delete-event`) are answered in Rust from state Dart set earlier (`setPreventClose`,
  `setMinimumSize`, the title bar style), never by asking Dart.
- Lifecycle: where the engine's view of the window keeps an unseen window rendering, the module sends a lifecycle
  signal and `DesktopWindow` pushes it on `flutter/lifecycle` through `ServicesBinding.channelBuffers`, as the engine
  would. Linux: Wayland has no minimized state, so a focus loss within 500 ms of `minimize`, seen from a
  `window-state-event` handler connected after the engine's, is reported `hidden`. macOS: after every activation change
  the module reports `hidden` while the window is not visible, and `resumed` or `inactive` once `show` or a
  deminiaturize brings it back, since the occlusion notification may never come. Windows: the runner forwards the
  top-level window's `WM_SHOWWINDOW` and `WM_SIZE` to the engine for the view, which it counts as hidden only once
  sized to zero; the module consumes a minimize's `WM_SIZE` so the view keeps its size.
- Focus: while `Window.shown` is false, `HiddenWindowFocusGuard` excludes focus from the whole app. A focus request
  makes the framework ask the engine to focus its view, and on Windows the engine's `SetFocus` activates the hidden
  window and takes the foreground from the app in front, which drops an exclusive full-screen game out of full screen.
  The guard gives back the focus it took once the window shows: the framework's own restore on resume can arrive
  before the frame that lifts the exclusion and would be refused.
- Each platform keeps one style record (title bar style everywhere, rounded corners on Windows, effect, tint and
  brightness on Windows and macOS) and reapplies it whole from a single `apply` routine, so DWM margins on Windows and
  `isOpaque`/effect views on macOS have one writer. Add a visual setting to that record, never a second code path.
- Position and size changes surface as one `geometryChanged` that each platform coalesces natively (150 ms after the
  last `WM_WINDOWPOSCHANGED`, did-move/did-resize, or configure-event); `WindowManager` only debounces the capture on
  top of it.
- `getDisplays` and `getCursorPosition` give coordinates with a top-left origin at the primary
  display, in the units `getBounds` uses. On Windows that is physical pixels over the window's current scale for the
  displays, the cursor and the window alike, so they compare directly; a display's own `scaleFactor` only tells what
  size the window takes once it lands there, which `calcWindowPosition` centers with. A move onto a monitor with
  another DPI lets the runner apply the `WM_DPICHANGED` rect and then puts the top-left back where `setBounds` was
  asked to. `restoredWindowPosition` keeps a saved position only while half of its title bar lies in some display's
  work area. GDK names no primary monitor on Wayland, so the first one stands in.
- Windows: with `TitleBarStyle.hidden`, `WM_NCCALCSIZE` takes the frame insets from `AdjustWindowRectExForDpi` and
  keeps the client rect at the top edge (plus the frame height when maximized, so the taskbar stays uncovered; plus
  one physical pixel on Windows 11, which draws the top border only into a non-client strip; none on Windows 10,
  where DWM draws the whole caption over any strip shorter than one). Windows 10 gets its top border the Windows
  Terminal way instead: while no accent effect is on, the DWM frame is extended over the caption height, the module
  places the Flutter view one physical pixel lower, paints that row black, which DWM treats as alpha 0, and hit-tests
  it as `HTTOP`. The module therefore owns the view placement on `WM_SIZE`. On both versions the top resize band is as
  tall as the sizing frame of the other edges: the module subclasses the `FLUTTERVIEW` child, which answers
  `HTTRANSPARENT` inside the band so the top-level window takes the hit test, except over the caption buttons, whose
  width `WindowHeaderBar` reports through `setCaptionButtonsWidth`. Until it does, only the one-pixel row above
  resizes, and on Windows 10 under an accent effect, which has no such row, the top edge does not. Mica extends the
  whole frame, under which DWM would draw its own caption buttons, so a hidden title bar under Mica clears `WS_SYSMENU`.
  Fullscreen is emulated: the module raises `enterFullScreen` and `leaveFullScreen` itself and mutes `WM_SIZE` while it
  is on. Single instance: the runner calls the exported `flclash_find_running_window`, `flclash_forward_links` and
  `flclash_activate_window` before any engine exists; the activate message is registered from the executable path and
  allowed through UIPI, with the links' `WM_COPYDATA`, so a non-elevated launcher reaches an elevated instance.
  `flclash_find_running_window` first claims a session-local mutex named from the same path: a launch that finds it
  taken waits up to ten seconds for the other instance's window instead of exiting on the data-directory lock with its
  link, and an elevated owner's mutex, which a non-elevated launch is denied, counts as taken. The runner's window
  exists before its engine, and a message it gets until then is dropped with the default answer 0, so each link and the
  activate message are resent until `native` answers `HANDLED`.
- Links (`package:native/link.dart`) share one buffer in `window/link.rs`: a link that
  arrives while no Dart listener can take it waits for the next listener, so each is delivered once. The first listen
  adds the process's own `://` arguments on Windows and Linux. A relaunch forwards its arguments: on Windows by
  `WM_COPYDATA` from `flclash_forward_links`; on Linux the runner's `command_line` handler activates the `open-link`
  action, or holds them under the `flclash-pending-links` object data until the module adds it. On macOS the app
  delegate installs the `kAEGetURL` handler in `applicationWillFinishLaunching`, holds events until the module calls
  `takePendingLinks`, and posts `FlClashApplicationOpenLink` after. Android links come from `LinkPlugin`, which holds
  the launch intent and any `onNewIntent` link until Dart calls `takeLinks`. Registering the schemes is not part of
  this; `LinkManager` drops any scheme outside `protocolSchemes`.
- Linux: GTK drops the placement of an unmapped window, so `hide` saves the geometry and the `map-event` handler
  applies it, then corrects the placement for 150 ms while the window manager settles (it may place the window
  after the map handler ran). `isPositionSupported` is X11-only; Wayland owns placement and re-shown windows land where
  the compositor puts them. A tray click reaches the app over D-Bus with no input event, so `focus` presents with the X
  server time. `startDragging` uses the press a global `button-press-event` emission hook recorded and sends Flutter
  the release the window manager swallowed. Linux supports no effect: GTK 3 has no desktop-neutral blur protocol.
- macOS: `MainFlutterWindow` hides itself on its first `order` so the window stays hidden until Dart shows it.
  `ensureInitialized` makes an `NSVisualEffectView` the window's content view and the Flutter view its subview, as
  macos_window_utils does for flutter_acrylic: as a sibling beneath the Flutter view it would take the unhandled
  `mouseDown`s first. `none` masks the material out and parks the view. `glass` holds the Flutter view in an
  `NSGlassEffectView` as its `contentView`, with the private variant and adaptive appearance copied off the sidebar of a
  split view laid out offscreen once, so it follows each release's own sidebar; without sidebar glass it is
  unsupported. `ensureInitialized` also installs the back-buffer guard (`.agents/flutter-upgrade.md`).
- Window effects (`blur`, `mica`, `glass`) are capability-gated by `isEffectSupported`; the Flutter content must paint a
  translucent background for them to show. `ThemeProps.sidebarBlur` (off by default) drives them, taking the material
  the same release's system apps give their sidebars: `Window.setBlur` tries `glass` then `blur` on macOS (Liquid Glass
  on 26+, the `.sidebar` vibrancy before) and `mica` then `blur` on Windows (Mica on 11, the accent blur before, since
  Windows 10's acrylic makes the window trail the pointer while dragged), and caches only a successful probe, so a
  platform that answered unsupported is asked again the next time blur is turned on. Linux draws none, as GNOME and KDE
  draw opaque sidebars. `WindowManager` reapplies it whenever the setting or the app brightness changes and records in
  `windowBlurProvider` how opaque the sidebar and caption strip keep their own color over the backdrop, null while
  there is none. Every material keeps that color at 50%, or the rail takes the hue of whatever lies behind the window
  while the content beside it keeps the theme's; the Windows 10 accent blur also takes the same tint natively, as it
  draws nothing without one. Glass, the macOS vibrancy and Mica each go opaque on their own where the system does (an
  inactive window, Reduce Transparency, transparency effects off).
- Releases stored `sidebarBlur: true` while the toggle was hidden, so upgrade 4 in `lib/database/migration.dart` turns it
  off once. With blur off, `WindowManager` still sends its request at startup: the macOS effect view stays active
  from `ensureInitialized` until the first `setEffect`, so the `none` request is what makes the window opaque and
  parks the effect view.

## `native`

`plugins/native` has no platform folders: its Dart build hook (`hook/build.dart`) compiles the crate with Cargo for
every platform build and for `flutter test` and registers the library as a code asset that Flutter bundles and signs.
The build runs `rustup run <channel>`, so `rust/rust-toolchain.toml` must pin an exact channel and list every target
the project ships; the hook refuses `stable` and a target missing from that list.

- The generated bindings (`flutter_rust_bridge_codegen generate`, see `.agents/commands.md`) are never edited by hand.
  `rust/src/api/` is the only input the generator parses; every function there is a thin delegation and compiles on
  every platform, so one set of bindings serves them all.
- What a platform does not use, it does not compile: a dependency is declared under the target that needs it, and a
  module Android lacks (`ipc`, `hotkey`, `tray`, `wifi`) swaps in its `unsupported.rs` there. A new capability takes the
  same shape: its own module, a target-gated dependency, an unconditional `api/` entry.
- `RustLib.init()` runs in `main` on every platform, on the main isolate only, so an isolate hands its result back and
  the main isolate makes the call; `transcodeCharset` returns UTF-8 bytes rather than a `String` so that decoding them
  stays off the UI isolate as well (`mitmBody` in `lib/providers/mitm.dart`). The editor shows its unavailable state
  when `RustLib` is not initialized rather than loading the library itself.
- A bridge function that takes a `StreamSink` must not return an error: the generated Dart code drops that call's
  future, so an `Err` surfaces as an unhandled async error instead of reaching the caller. That is why
  `IpcServer.bind` is its own call and everything after it is reported as an event. `send` and `sendTo` only enqueue
  and are synchronous calls, so frames keep the order they were sent in, and `sendTo` checks the connection under the
  same lock that queues the frame. A server serves one peer at a time on its own thread, and accepted connections are
  numbered from one counter so no id comes back within the process.
- macOS main thread: every entry point that touches AppKit or Carbon is `#[frb(sync)]`, so with Flutter 3.50's merged
  UI and platform threads it already runs on the main thread. `tray/macos` checks `MainThreadMarker` and
  `hotkey/owner` checks `pthread_main_np`, and each refuses an off-thread call instead of dispatching it. Work that has
  to run after the call returns, such as tracking a menu, goes to a main run-loop block, not the main dispatch queue,
  which a nested event loop would hold.
- Global hotkeys register on the thread the platform binds them to. Linux is X11 only; a Wayland session without
  XWayland gets an error rather than a silent no-op.
- The tray's `show` and `hide` call `Shell_NotifyIconW` on the caller's thread on Windows so that a hide before `exit`
  has landed. Linux exports a StatusNotifierItem over D-Bus, so it needs neither GTK nor libappindicator, and GNOME
  shows the item only with the AppIndicator extension.
- Autostart writes the entries the `launch_at_startup` fork wrote, in its value format (the Windows Run value is the
  bare unquoted path), so an entry an older build registered reads as enabled and is removed on disable. The Linux
  URL scheme handler stays in `lib/common/protocol.dart`: it is a desktop file and an `xdg-mime` call.
- The Windows OS major version comes from `RtlGetVersion`, which reports 10 on Windows 11 as well.
- Libraries a host may lack load at run time: `libfontconfig.so.1` for the font list, so a host without it gets an
  empty list and a logged error, and `wlanapi.dll` for the SSID, since an install without the Wireless LAN feature has
  none and a load-time import would stop the app from starting.
- The SSID needs location: macOS keeps a `CLLocationManager` and its delegate on the main thread, because the prompt
  and the callbacks need the main run loop, and reads the SSID from CoreWLAN only once location is authorized (macOS
  14 and later); Windows asks for the `wiFiControl` capability from build 26100. Linux asks NetworkManager, iwd and
  ConnMan over D-Bus and needs no permission; `nmcli` would ask the same NetworkManager.
- The desktop network watch coalesces a burst, reading once 300 ms pass quietly or 1 s after it began, and sends the
  state even when it reads the same, because a new address alone still moves the route tracker's host epoch and the
  Core's network change. `CoreAction.reportNetworkChange` sends `interfaceChanged`, which closes every connection and
  drops pooled sessions, only when the default uplink becomes another interface; another interface coming or going
  only refreshes the Core's interface and DNS readings. The Core's own wintun or TUN never counts as a VPN.
- The system proxy on Linux is only planned in Rust (`plan_start_system_proxy`, `plan_stop_system_proxy`) and run by
  `_LinuxSystemProxy` with `Process.run`: while any `dart:io` child is alive, the Dart VM's exit code thread
  (`process_linux.cc`) reaps every child of the app, so a command `native` started itself lost its exit status to
  `ECHILD`. PAC mode serves the script from a loopback listener and adds a new `?v=` query on each start, so a system
  that caches PAC files by URL fetches the edited script. On Windows a hidden window turns a proxy this run set back
  off at `WM_ENDSESSION`, since shutdown kills the process before the Dart exit path runs.
- The package installer and uninstaller kill the app and then run `FlClash.exe --clear-stale-proxy` (the installer once
  the new files are in place); the runner calls `native`'s `flclash_clear_stale_proxy` before any engine starts, which
  turns off only a proxy or `/flclash.pac` URL still set to FlClash's `127.0.0.1:<port>` with nothing listening on that
  port. In the app `SystemProxyQueue` sets the system proxy when the Core starts with it on, and stops it on a stop or
  exit only when this run set it, since a stop also clears a proxy, PAC or auto-detect setting someone else made.
  Nothing is stored, so a launch leaves alone the proxy a crashed run left.

## Profile Scripts

A profile's script runs in the Core, as a step of its recipe: `main(config)` takes the source and returns the profile,
and the patch goes over what it returns. The app keeps no JavaScript engine; a bound script whose file is gone still
goes in the recipe, so the Core refuses it and the profile falls back with the reason (Invalid Configuration in `rules.md`).

## Rust Helper Service

`services/helper/` is the privileged helper that starts the core elevated so TUN works. It ships on Windows and Linux
and is built by the setup build hook alongside the Core, which always compiles the Helper in Rust release mode
after calculating the SHA256 of the Core produced for the active Flutter configuration.

The helper owns its Windows Service Control Manager lifecycle through two elevated commands:

- `FlClashHelperService.exe install --owner-pid <pid>` reads the account of that process (the app, which Dart names with
  its own PID because the elevated installer may be another administrator), stops and removes any stale registration,
  copies itself, the Core and the Core's library (the names the setup hook gives the Helper build beside the Core
  SHA256, so no manifest on disk is read) to `%ProgramFiles%\<service name>` (the shell's Program Files folder, not
  the environment variable; the Core is hashed against the SHA256 embedded in the Helper before anything is written,
  and a copy already holding the same bytes is left alone), then creates the auto-start service for the copied
  executable with `--owner-sid <SID>` as its launch argument, starts it, and waits for the running state. The folder
  the app was unpacked to is the user's to choose and other accounts may write it, so the SYSTEM service and the Core
  it starts never run from there; `verify_install_dir` checks the copy, which Program Files passes by inheritance,
  and nothing writes a custom ACL. A service started without an owner exits instead of serving anyone.
- `install` also replaces the inbound Windows Firewall rule named after the service with one for the copied Core, and
  `uninstall` deletes it: a Core in session 0 gets no firewall prompt, so LAN clients could not reach its listeners
  otherwise. Both deletions match name, direction and the copied Core's path, so another program's rule of that name
  stays. The Helper is the only owner of that rule; a failure is printed and does not fail the command. The rule
  does not follow allow-LAN, which the Core's listen address already enforces.
- `FlClashHelperService.exe uninstall` stops the service, waits for shutdown, removes its registration and the copy
  under Program Files, and is also used by the Windows package installer and uninstaller. An update therefore
  unregisters the service and deletes the copy, and the next TUN authorization installs a fresh one; a portable copy
  has no such step, so `HelperClient` also compares the installed Helper with the packaged one and treats a
  difference as not ready.

The Dart layer only launches the helper's `install` command through `ShellExecuteW`; it does not compose `sc.exe`,
`taskkill`, or `cmd.exe` command lines.

Linux takes the same shape with systemd in place of the Service Control Manager, and the same install timing: nothing
is registered at package install, and `Linux.registerService` asks for elevation only when TUN authorization needs it.
Elevation goes through `pkexec` so polkit raises the system prompt. When pkexec is missing, or exits 127 because no
polkit agent runs (common under tiling window managers), it falls back to `sudo`: cached credentials first, then a
password the app asks for and hands to `sudo -S` on stdin. A 126 means the user dismissed the polkit dialog and is final.

- `FlClashHelperService install`, run through `LinuxElevation` (`lib/common/linux_elevation.dart`), writes
  `/etc/systemd/system/flclash-helper.service` for the current executable path and enables and restarts it. It reads
  `PKEXEC_UID`/`SUDO_UID` to learn who asked, and refuses to install without one — there would be no account to grant
  the socket to. It also refuses a Helper whose binary or directory is not root-owned and non-writable (a unit runs it
  as root at every boot, so an unpacked bundle would be a standing escalation), and refuses to replace a unit already
  installed for a different UID rather than restart the service out from under that account.
- That ownership check is why `tool/package.dart` normalizes the packaging tree to 0755/0644 before
  `dpkg-deb`, `rpmbuild` and `appimagetool` run: they record modes verbatim, and Ubuntu's per-user default umask
  of 002 would otherwise ship `/opt/FlClash` as 0775, which the installer rejects as group-writable.
- The rpm spec sets `debug_package` and `__os_install_post` to nil for the same reason: rpmbuild's find-debuginfo and
  brp-strip rewrite `FlClashCore`, and a Core whose SHA256 no longer matches the Helper's embedded value is refused at
  `/start`, which silently degrades every launch to the direct Core.
- `FlClashHelperService uninstall` disables the unit, removes it and reloads systemd.
- The unit carries `Group=` (the owner's primary GID), `RuntimeDirectory=flclash`, the owner's UID/GID in
  `FLCLASH_HELPER_OWNER_UID` and `FLCLASH_HELPER_OWNER_GID`, a double-quoted `ExecStart=` with `%` escaped, and `Restart=on-failure` under a
  start limit so a broken unit ends up failed instead of restarting forever. The helper serves
  `/run/flclash/helper.sock` at mode `0660`, additionally drops any connection whose `SO_PEERCRED` UID is not the
  owner's, logs and retries an `accept` failure instead of letting hyper end the server, and handles SIGTERM so
  `systemctl stop` still runs its own Core teardown.
- `/start` additionally requires the Core address to be a socket owned by the owner UID before spawning, since the
  Core connects to it as root.
- The Core is spawned with the owner's real UID and an effective UID of 0, which is what a setuid Core would have had.
  It is the signal the Core uses to hand the files it created back to the user; without it a root
  service would leave a root-owned config tree in the owner's home.
- An AppImage has neither a stable executable path nor a writable Core, and its FUSE mount is `nosuid`, so
  `system.isAppImage` reports TUN authorization as unavailable instead of prompting for a password that cannot help.
- A Linux host without systemd (`/run/systemd/system` absent) has no Helper: `system.hasHelperService` is false there,
  readiness is the `stat` check, and the same elevation sets the setuid bit on the bundled Core as before.

A setuid Core is a root process for whoever gives it an address to dial (`argv[1]`) and a token to prove it with, so its mode never lets others
execute it: macOS runs `chown root:admin` and `chmod 4750` (and refuses an account outside the `admin` group, which
could not run the result), and a Linux host without systemd hands it to the primary group of the user that
`PKEXEC_UID` or `SUDO_UID` names. `CorePrivilege.isPrivilegedStatOutput` reads a Core that others can execute as unauthorized, so one that an earlier
version marked `+sx` is re-authorized on the next TUN enable. Such a Core also loads Concord's Tailscale library
from beside it, a file the installing user can replace, so it loads the library only when the bytes match the SHA-256
it was built with, and from a copy staged in its effective user's own temporary directory, not the caller's `TMPDIR`.

In every Flutter build mode `/start` opens the fixed Core executable beside the Helper without write/delete sharing,
validates it against the SHA256 embedded only in the Helper, and keeps that handle open through process creation.
`/ping` only compares the requested `coreSha256` with the Helper's embedded value and checks the fixed Core path exists;
it never hashes the Core. Protocol version 7 (9 on Windows; the session ID doubles as the Core's IPC token, so an
older Helper must be reinstalled) uses 32-character lowercase-hex session ownership:

- `GET /ping?coreSha256=...` returns the current Helper executable path with `x-flclash-helper-protocol` when the
  requested SHA matches.
- `POST /start` rejects unknown JSON fields and validates `{address, sessionId}` and, on Linux, the socket owner, which
  leaves a running Core alone. Each independent launch attempt uses a fresh `sessionId`. Under the one manager lock it
  releases any previously managed Core, verifies the Core binary and spawns it. If the Helper cannot confine the new
  Core or hand it its session, that `/start` answers HTTP 500 `internalError`, even when retiring the child fails too. A
  Core whose exit cannot be confirmed stays the managed Core: a later `/start` releases it first and, while its exit
  stays unconfirmed, answers HTTP 500 `coreStopFailed` without verifying or spawning. Once the Core is confined, the
  Helper passes `sessionId` to it as one line on its standard input, then closes it; it is the Core's IPC token and
  appears in no argument list, environment, or log. On Windows, `/start` also sets `CONCORD_HOME_OWNER_SID` in the
  Core's environment to the service's registered owner SID so the elevated Core can verify home-directory ownership.
- `POST /stop` validates `{sessionId}` and only acts on the matching session; another one is HTTP 409
  `sessionMismatch`, and an empty slot is `notRunning`. When `/start` fails for any reason, `HelperLauncher` sends one
  best-effort `/stop` and rethrows the failure. The app keeps no record of that session, so only the Helper's slot keeps
  the next launch from running a second Core there. A direct launch made then is not covered by it: a Core the Helper
  may still hold was given no configuration, and exits when the app's listener drops it.
- `GET /logs` exposes the bounded recent Helper/Core stderr buffer with `no-store` caching.

Flutter reads the Core SHA256 for `/ping` from the bundled `manifest.json`, and checks the Helper path and protocol the
answer names against the current installation (on Windows the copy under Program Files, whose bytes must equal the
packaged Helper's). Every Flutter build mode uses the same protocol and may use TUN.

- The launcher picks the Helper only when `/ping` reports ready; any other readiness (missing manifest, unavailable
  Helper, a Helper built for a different Core) falls back to the direct Core without asking for elevation. A pre-spawn
  `/start` failure, `coreVerificationFailed` or `processLaunchFailed`, also degrades to the direct Core; `/start`
  released the previous Core before verifying, so the direct retry cannot race a Helper-managed one. A mismatched
  Helper is reinstalled through the explicit TUN authorization flow, never at startup.
- TUN is not a required run condition. A direct Core runs unelevated and cannot bring up TUN, so any degrade silently
  drops TUN and keeps the Core running: an unverified Core carries no privilege the direct launch path did not already
  have. `manifestMissing` is the one readiness surfaced to the user, because the installation itself is incomplete.
- The Core must not outlive the Helper. On Linux the systemd unit's cgroup and `Restart=on-failure` cover that. On
  Windows the Helper creates the Core suspended and resumes its main thread only after assigning it to a Job Object
  with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`. The kernel then kills the Core when the Helper process ends for any reason.
  The `install` subcommand configures SCM failure actions (three restarts, 5 s apart,
  reset after 24 h). Stopping a Core sends SIGTERM first on Linux, because only a shutdown removes the policy routes
  sing-tun installed; the Core runs the same teardown itself when its IPC host disconnects or it receives a termination
  signal. `HelperClient.stopTimeout` must stay above the Helper's graceful-plus-kill budget.
- Never take `MANAGED_CORE` or `LOGS` with `lock().unwrap()`. The Helper is a long-lived service running as SYSTEM, so a
  single panic while a lock is held would poison it and turn every later request into another panic — the service stays
  dead until Windows restarts it. `lock_surviving_poison` recovers the guard through `PoisonError::into_inner` instead.
  `hub.rs` uses it at every lock site, tests included, and two tests in that file pin the behaviour.

`/start` and `/stop` take at most 4096 bytes and need a `Content-Length` (HTTP 413 and 411 otherwise); `HelperClient`
always sends one. All endpoints reject `Origin` headers and non-local `Host` values, preventing browser requests and DNS
rebinding through an owner-account browser, which would otherwise pass the Windows account check. The accepted
authorities are `127.0.0.1`, `localhost` and the Linux Unix-socket placeholder `FlClashHelperService`. The Helper grants
no CORS access.

Endpoints bind only to `127.0.0.1` on Windows and to `/run/flclash/helper.sock` on Linux, and do not use
request-token authentication. The Windows port is picked by the system, because Hyper-V and WinNAT reserve ranges that
can cover any fixed one, and published as the `Port` DWORD of a volatile `Runtime` key under the service's own registry
key, which only administrators can write; `HelperClient` reads it per request and falls back to 47890, where a Helper
from before listens. Who may call them is decided per connection, before any request is read: the Linux
socket drops a peer whose `SO_PEERCRED` UID is not the owner's, and the Windows listener (`service/peer.rs`) traces the
connection through the TCP table to the process holding its client end and drops it unless that process runs as the
owner SID the service was registered with. The Windows Core runs as SYSTEM and dials whatever pipe `/start` names, so
without that check any local account would host a SYSTEM Core. What no per-connection check closes is a process that
runs as the owner itself, on either platform. Lifecycle safety also comes from the fixed executable/hash, the strict
address namespace (`\\.\pipe\FlClashCore_<32 hex>` on Windows, `/run/user/<uid>/FlClash/<32 hex>.sock` or
`/tmp/FlClash/<32 hex>.sock` on Linux, the directory owned by the Helper owner and closed to others), the session-scoped
stop contract, Dart-side peer-PID verification on Windows and, on Unix, the Core socket that `plugins/native` sets to
mode `0600` in a `0700` directory so only the owning user (and the root-effective Core) can connect, and the transport
handshake that a listener without the token cannot complete. When the Helper service itself shuts down, it marks shutdown monotonically so no new `/start` can commit, clears any
`Verifying` slot, marks any `Spawning` slot cancelled (preserving ownership so a returning child is bound and retired),
and stops any running Core without dropping an unconfirmed child before unpublishing its Windows runtime port registry
entry; under systemd the unit's control group does the same.
