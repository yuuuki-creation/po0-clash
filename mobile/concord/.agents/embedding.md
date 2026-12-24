# Embedding

How a host runs Concord and talks to it. The methods and types are in `schema/api.json`; the behaviour a host relies on
beyond the signatures, and the test that holds each item, is in `behaviour-checklist.md`.

## As A Process (Desktop)

1. The host listens on a local endpoint: a Unix socket path, a Windows named pipe, or a loopback TCP port.
2. It starts `concord` with that endpoint as the only argument; an all-digit argument is a TCP port. No
   argument prints an error and exits 1.
3. It writes a 32-digit lowercase hex session token to the core's standard input. The token reaches the core only
   that way, never on the command line.
4. The core dials the host, and both ends prove they hold the token (`concord_ipc::initiate` on the core's
   side, `respond` on the host's).
5. They exchange length-prefixed JSON-RPC frames (little-endian length; up to 64 MiB from the host and 1 GiB from the
   core, `limits.maxMessage` and `limits.maxReply` in `schema/api.json`) until the connection closes.
   Closing it stops the core.

## In-Process (Android)

`libconcord.so` holds one core per process and speaks only C; a host binds it to its own runtime, so the JNI
glue, its class names and attaching core threads to the JVM are the host's. `bins/android` exports:

| Function | Purpose |
|---|---|
| `concord_start(on_thread_start, context)` | Build the core, once per process; the hook runs on every runtime thread first (a JVM host attaches it there). Also ignores SIGPIPE, which a `cdylib` does not get from a Rust runtime |
| `concord_set_platform_host(host)` | Register the `ConcordPlatformHost` callbacks the core calls: `protect` for every outbound socket, and the uid and package behind a connection; null clears it. Android routes every socket of the VPN app into its VPN once it is established, sockets opened before then included, so a socket whose `protect` returns `false`, or that is opened while no host is set, is protected again when `tun.start` adopts the next VPN: set the host before it |

`concord-ffi` adds the sessions of the same JSON-RPC server:

| Function | Purpose |
|---|---|
| `concord_init_dart_api` | Initialise Dart's native API before the first Dart session |
| `concord_open(port)` | Open a session whose messages are posted to a Dart `ReceivePort` |
| `concord_open_callback(deliver, context, release)` | Open a session whose messages go to a C callback |
| `concord_send(session, data, len)` | Send one message |
| `concord_close(session)` | Close a session |
| `concord_adopt_fd(fd)` | Hand the core a TUN descriptor; returns the handle `tun.start` names as an `inherited` source |

Callbacks may run on any core thread; a `release` callback runs once the core lets go of its context. The doc comments
on the exported functions are the contract.

## In-Process (HarmonyOS)

`bins/ohos` builds the same kind of library for a VPN extension's process; the NAPI glue is the host's. Cargo names the
file `libconcord_ohos.so`, its soname is `libconcord.so`, and a host packages it under that name. It exports the
`concord-ffi` functions above, those of its `listen` feature (In Another Process Of The App) and:

| Function | Purpose |
|---|---|
| `concord_start()` | Build the core, once per process. Its own log lines go to hilog |
| `concord_set_platform_host(host)` | Register the `ConcordOhosHost`, before listeners or TUN start; null clears it. With `protect` null the VPN itself must exclude the app's sockets (`blockedApplications`). With `protect` set the core calls it for every outbound socket and waits for the answer: it cannot interrupt the call, so a host that answers from its JS thread bounds its own wait and returns `false` past it. While no host is registered, and for a socket whose `protect` returns `false`, the core does not use the socket and the dial or listen fails |

The core does not create the interface, change routes, bind to interfaces, look up the process behind a connection or
load the Tailscale library here.

## In-Process (iOS)

`libconcord_ios.a` links into a Packet Tunnel extension and holds one core per process. It exports the session
functions above, those of its `listen` feature (In Another Process Of The App) and:

| Function | Purpose |
|---|---|
| `concord_start(options)` | Build the core, once per process. `ConcordIosOptions` sets the runtime's worker threads (2 by default) and the memory watchdog's limit and safety margin (44 MiB and 6 MiB by default, under the 50 MiB at which iOS kills the extension); a zero field or a null pointer keeps the default |
| `concord_memory_pressure(level)` | Pass on the extension's memory pressure source, as `core.setPressure` takes it: 0 none, 2 warning, 3 critical |

There is no `protect` callback: an extension's own sockets never enter its tunnel. The system resolver is the tunnel's
while it is up, so the host sends the network's DNS servers with `network.update`. Lines that cannot reach a session's
`log.watch` go to unified logging.

The library is built without the script engine (`concord-engine`'s `script` feature), so the scripts of a profile do
not run, and the iOS host profile applies a profile's `mitm` section as off. Build it on its own, `cargo build --release --target aarch64-apple-ios -p concord-ios`: Cargo
unifies the features of one build, and another binary in the same build turns the engine back on.

## In Another Process Of The App (VPN Extension)

Where the system runs the tunnel in an extension, which can start with no UI alive, the core runs in the extension and
listens, and the app dials it: the reverse of the desktop. `concord-ffi` adds two functions under its `listen` feature,
which the desktop and Android binaries leave off:

| Function | Purpose |
|---|---|
| `concord_listen(path, token)` | Serve sessions on a Unix socket at `path` (mode 0600, replacing a socket left there) to clients that complete the handshake with `token` |
| `concord_listen_stop()` | Stop accepting, end the sessions accepted and remove the socket, without waiting for requests already running |

The extension generates nothing: the host makes a new token for every tunnel it starts and hands it over with the
start options. The app is the initiator (`concord_ipc::initiate`), the core the responder, and the frames are the
desktop's. Any number of sessions run at once, so an app that reconnects does not wait for its old connection to die,
and a session ending does not stop the core. A connection that has not finished the handshake within
`concord_ipc::HANDSHAKE_TIMEOUT` is closed. A core listens on one socket, once: stopping is part of ending the core,
the next tunnel is a new extension process, and a `concord_listen` after `concord_listen_stop` is refused.

## Session

A host sends `core.hello` (version and capabilities) and `core.init` (its home directory, and the SDK level on Android),
applies a profile with `config.apply`, and opens listeners and TUN with `engine.start`. Streams (`traffic`,
`connection`, `log`, `dns`, `route`, `events`, `proxy`) are opened with a `*.watch` call and paced by the host's credit;
each declares one policy (`latest`, `drop_oldest`, `resync`) and never blocks core work. The `log` stream's lowest level
is `debug`: release builds of `concord`, `libconcord.so` and `libconcord_ios.a` compile out `trace` records, Concord's and its dependencies'
(`tracing` and `log` with `release_max_level_debug`), and other builds send them as `debug`. A `log.watch` stops at
the higher of its `level` and the profile's `log-level`, unless it sets `ignoreLogLevel`, as the controller's
`/logs` does to match mihomo, whose subscribers get every entry. Engine state and the route
counters are the Core's; the host keeps no shadow copy.

A session admits at most `rpc::session::MAX_INFLIGHT` requests at a time, each from its arrival until its final
answer is queued or its stream ends, and the parameters its admitted requests still hold may add up to one message
(`limits.maxMessage` in the `core.hello` answer). A request past either is answered at once with `unavailable`
(target `session`) under its own id and never runs; `$/cancel` and `$/credit` are never refused. A message reusing
the id of an admitted request still in flight (string ids compare by decoded value, numeric ids as written, so
`7` and `7.0` are two ids), whether it names a known method, an unknown one or none, is refused
with `invalid_request` and a null id, leaving the first untouched. A message above `limits.maxMessage` is answered `payload_too_large` with a null id and the session goes on, over IPC and through
`concord_send` alike, which does not copy it. What the core sends is held to the larger reply limit: an answer or an
event above it is answered or counted as dropped, and a sized method (`usage.take`) keeps its batches within
`limits.maxMessage`. These refusals do not wait for the host to read: when its answers are
backed up, the refusal is dropped and the request times out on the host's side.

## Saved Apply

Every `config.apply` names its `source`: `whole` (a file that is the whole config), `compose` (a recipe, as
`docs/usage.md` describes it), `fallback` (the built-in empty config, with the `reason` the host had for it) or
`replay`. The first three carry, beside their own fields, the `selection`, `options`, `host` and
`tailscaleInbound` of the apply; `replay` carries only `platform` and `legacy`, and any other field there, even an
empty one, makes the request invalid. While a host drives the core, an apply that is accepted, or rejected and
replaced by the fallback, is saved before it takes effect: `<home>/accepted.json` names a body under
`<home>/accepted/` that holds the profile as the core parsed it, the text of each module it loads by path and the
local MITM resources those name, together with the `selection`, the `options` (not `mitmTrustedCa`), the
`tailscaleInbound` table, the controller address and CORS, and every later `config.patch` and pick. The body keeps
what the profile itself holds, proxy passwords, `authentication`, provider credentials and the tailnet auth key among
it, and leaves out the keys a host owns (`external-controller`, `secret`, `external-controller-cors`, `external-ui`,
`external-ui-name`). Nothing under `host` that grants access (`secret`, `hostCredential`) and no platform trust is
written. A pick or patch that cannot be saved, or that would put one of the core's own listeners on a port
`tailscaleInbound` opens, is refused and changes nothing. A fallback is saved with the patches made over it and
replays with them. What is saved goes with the config in force: after `core.init` moves the core to another home, a
patch or pick is checked against the running config and saved with it in the home it was saved in, until an apply or
replay installs a config of the new home. `config.yaml` is neither written nor removed.

`replay` installs what was saved and writes nothing; `platform` holds what the host knows now and the saved state
never carries (`secret`, `hostCredential`, `mitmTrustedCa`, and the controller address and CORS for `legacy`). The
controller opens at its saved address only with a `secret` given there; a replayed fallback leaves it closed until a
patch gives a `secret`. By the time an apply, replay or patch is
announced, a login or port it drops admits no one: the proxy ports it closes are closed, a login begun on one of them
fails, and a proxy client is checked against what its port takes when it logs in, the global logins or a listener's
own `users`, with the policy of the same config; a controller request is checked against the settings in force when it
arrives, and refused on a connection the controller no longer listens for. A client that has logged in over HTTP stays
in, and a session that has already settled on no login keeps it, as in mihomo: an HTTP connection accepted on a port
that asked for none, or a SOCKS5 one that negotiated no authentication. A home with no saved apply answers `conflict`
with state `accepted_absent`, and one whose header or body does not verify `accepted_damaged`, unless `legacy` is
given and `config.yaml` opens: then the working profile runs with the `selection`, `options` and `tailscaleInbound` in
`legacy`, and nothing is saved. `legacy` is part of `source.replay` and is read, and its table checked, only then: a
saved apply that verifies runs whatever `legacy` holds. A host keeps the data it builds `legacy` from until it retires
the old contract.

The exit node is part of the config a host applies: under a host, `mesh.setExitNode` answers `unsupported` with
capability `exit_node_live`.


The recipe a `compose` apply was made from is part of the apply: the saved header holds it, a `replay` puts it back in
force with the profile, and an apply of another source, or a fallback a host sends, clears it. A recipe that makes
nothing still becomes the one in force, under the built-in default, so that `config.compose` can correct it.
`config.compose` sets a recipe in part over that one and applies it with the `selection`, `options`, `host` and
`tailscaleInbound` it carries, and answers `conflict` `no_recipe` while none is in force; each is set over what the
one before it made, in the order they reach the core. The profile keys a
`config.patch` sets (`tun`, `allow-lan`, `bind-address`, the LAN lists, `mixed-port`, `find-process-mode`, `mode`,
`log-level`, `ipv6`, `tcp-concurrent`, `unified-delay`, `authentication` and the geo keys) stay over what the recipe
makes when `config.compose` makes it again, after its whole patch has run; a `compose` apply starts without them.
While the recipe in force has `host-effects: false`, the controller stays closed and no port opens to tailnet peers,
whatever `host` and `tailscaleInbound` say or said before, and a patch that turns TUN on or opens the controller
answers `conflict` `host_effects`. A recipe the core does not make, or whose profile does not load, is rejected with
`reason` `compose_source`, `compose_script`, `compose_patch` or `compose_load` and, where the error names one, the
place at fault as the issue's `path`; under a host the built-in default runs, and a core running on its own keeps the config in force, or runs the
default when it has none. The result of an apply gives `compose`, what the recipe turned off and the references it
dropped, and under a host `digest`, the SHA-256 of the profile it saved, the same for the same profile. A script's
output is kept under `<home>/cache/compose/`, one file per source, and used again while the source, the script and
the core's build are the same. Each apply enforces the current source permissions on that output.
A build sets `CONCORD_BUILD_ID` to tell its builds of one version apart. `profile.preview` gives the `digest` an apply of the recipe would answer while its files stay as they are, and
none while the profile it makes does not read; with `document: true` it also returns the whole profile as YAML, and
refuses one that does not read with `reason` `compose_load`. The digest covers the profile's text only, not the recipe,
the apply's settings or the files the profile names, so a host that skips an apply on an equal digest also compares
those. A core that skips an apply of a profile equal to the one in force is a later change.

## Memory Views

`core.stats` without a view returns only `rss`, the resident bytes of the process hosting the core (the working set
on Windows). It returns zero if the query fails. Extended views fall back to this shape outside an initialized
engine lifetime. An absent field means unavailable, including a busy cache or an incomplete aggregate. Zero is a
measurement. Samples across components can span an update.

- `summary` and `detail` report the same component estimates. Use `rules.programEstimatedBytes` **or** its legacy
  subset `mainTableBytes`. The program estimate includes sub-rules, compiled operations and indexes, estimated
  name storage and currently allocated statistics arrays. The other estimates are `mitm.captureBytes.used`
  (retained captures), `sharedIdleBytes` (idle shared buffers) and `tailscale.goBytes` (the loaded Go runtime).
  These values can include nonresident memory. The difference from RSS includes unmeasured core allocations.
- Only `detail` includes `process`. Linux and Android report anonymous, file and shared RSS from the same status
  read. Android reports the allocator's approximate in-use bytes. macOS reports physical footprint and malloc
  bytes in use and reserved across zones. Windows reports private committed bytes. Each is a process-wide
  comparison, including the host in an embedded process. None increases the component total.
- In `detail`, `rules.providerCount` counts distinct backing sets of this configuration, including inline sets.
  `providerEstimatedBytes` covers domain arrays, IP ranges and compiled classical programs. `geo` reports the
  lengths of loaded IP and ASN sources (possibly mapped) and distinct live site matchers in the shared store,
  including those still held by other configurations. Site bytes cover domain arrays, plain strings and their
  index. Estimates omit regex engine internals.
- `connections` estimates one record per open connection and the bodies of UDP flows and NAT slots, excluding
  referenced data, buffers and sockets. `dns.cacheEntries` includes the main cache and counts live answers across
  distinct groups. Fake-IP budgets count mappings against usable slots per address family. Storage estimates
  use allocated container capacities, including ghost slots and both fake-IP indexes, excluding referenced
  strings, answer payloads and hash table metadata.
- `mitm.cachedLeafDerBytes` counts one encoded certificate per cached leaf of the loaded authority. Private keys,
  server configurations and evicted certificates are outside this value. Body and script budgets describe
  permits, and all `limit` values are ceilings. They do not measure resident bytes.

## External Controller And State Sync

`config.patch` with `externalController` (and `secret`) opens the Clash REST API at that address through
`concord-controller`; an empty address closes it, and a change moves it, ending the sessions on the old address.
`externalControllerCors` (`allowOrigins`, `allowPrivateNetwork`) says which browser origins may call it; an absent
field takes mihomo's default (every origin, private network allowed), and `allowOrigins: []` refuses every
cross-origin request, which a profile cannot ask for. The profile's `external-controller`, `secret` and
`external-controller-cors` are ignored while a host drives the core (`host_owned_key`, at `info`).
After a replayed fallback the controller is closed until a patch gives a `secret`; an empty `secret` means no
authentication. A core running on its own listens where the profile in force says, except that a reload asked for
through the controller leaves it where it is, as mihomo's does.

A dashboard may change what the host keeps: a group's pick (`PUT /proxies/:name`, `DELETE` to clear a fixed pick)
and the general settings `PATCH /configs` reaches (`mode`, `log-level`, `ipv6`, `allow-lan`, `bind-address`,
`lan-allowed-ips`, `lan-disallowed-ips`, `mixed-port`, `tcp-concurrent`, `find-process-mode`). It may not replace the profile (`PUT /configs` answers 405) or touch `tun`.
Every such change, from either side, is numbered by one counter in the engine in the order it took effect. A host
that lets a dashboard in keeps its own copy in step:

1. Open `events.watch` with `state: true`, then call `config.general`. Take its `selections` and settings as the
   current state and its `seq` as the last change they include; drop any `stateChanged` with a `seq` at or below it.
   When `fellBack` is `true`, the built-in empty fallback is in force after a rejected apply: still advance the seen
   `seq` to drop stale events, but do not adopt the fallback's general settings or selections over the host's own.
2. Apply every later `stateChanged` in order, whatever its `origin`: a `selected` sets or clears one pick, a
   `general` carries every general setting as it stands after the change, in the shape `config.general` answers
   and under step 1's `fellBack` rule, an `applied` means a `config.apply` replaced the picks with its `selection`.
   Changes the host made itself come back too, with `origin: host`. A fallback group that drops a pick because its
   node died sends `selected` with an empty `proxy` and `origin: core`, once, as mihomo forgets such a pick.
3. On `Resync`, start again from step 1.
4. Build the next `config.apply` (`selection`) and `config.patch` from that copy; otherwise they undo the dashboard.

The latest change wins by `seq`, not by clock. `proxy.select` and `config.patch` answer with the `seq` of the change
they made (or the last one when they made none), so a host that shows its own change at once can ignore an older
event for the same pick or field that arrives after it.

What a host does not write back stays out of `stateChanged`: delays, provider updates, closed connections, the
fake-IP flush and geo updates. A provider a dashboard updates shows its new nodes on `proxy.watch` and the next
`proxy.groups`.

## Provider And Geo Updates

`events.watch` sends one `resourceUpdate` per step of every fetch of a proxy provider, a rule provider or a geo
database, whatever started it: a provider's first load, a retry after a failure, its interval, its file changing,
`provider.update`, `provider.sideLoad`, `geo.update`, the automatic geo update, a geo database a profile needs and
lacks, and the same requests from a dashboard. Each fetch is `updating`, then `updated` (the content in force
changed), `unchanged` (fetched, and the same), or `failed` with `error`. A geo database is named `MMDB`, `ASN` or
`GEOSITE`. Every step of a provider's first load waits until the `config.apply` that made it has finished, so a
host that reads `provider.list` on it finds the provider; on the connection it may still arrive just before that
apply's answer. A fetch cut short by a newer apply or by shutdown ends with `failed` and the error `superseded`, so
every `updating` has an end. There is no switch: these come hours apart, and none carries a `seq`, because a host
reads them again rather than writes them back.

`core.lastWarnings` follows the proxy providers: an apply answers with the warnings of the nodes in its inline
payloads and fallbacks, and those of a file or HTTP provider's content appear once it has loaded, replace the ones
before them on every change, and leave with the provider. A host reads the list again on a proxy provider's
`updated`.

A host that handled `providerLoaded` and `geoUpdate` moves to this one event: on `updated` or `unchanged` of a
provider it reads the provider again (its `updatedAt` and subscription numbers change on every fetch, not only the
first); a geo database's `updating` and outcome replace `geoUpdate`'s `updating` and `skipped`/`error`. The two old
events are gone, so the host change lands in the same commit as the core it embeds.

## Build-Time And Run-Time Settings

| Variable | When | Effect |
|---|---|---|
| `CONCORD_PRODUCT_NAME` | Build | The name end users see: the generated MITM CA's subject and organisation (`<name> CA XXXXXXXX`) and the Android TUN device. Default `Concord`. Read with `option_env!`, so changing it rebuilds |
| `CONCORD_TSNET_REQUIRED` | Build | `1` fails the build when the Tailscale library (`crates/tsnet/go`) cannot be built, and outside Android pins the core to the library built. `cargo xtask dist` asks for the same with `CONCORD_DIST_RELEASE` |
| `GO`, `CC_<target>` | Build | The go command, and the C compiler cgo uses where it is not fixed by the platform (`commands.md`) |
| `CONCORD_DIST_RELEASE` | Build | Set by `cargo xtask dist` alone. Present, it makes the build a release one that requires the library, as `CONCORD_TSNET_REQUIRED=1` does, and its value is the `Info.plist` path (empty: none); the two public variables are then not read |
| `MACOSX_DEPLOYMENT_TARGET` | macOS build | The oldest macOS the core, its C dependencies and the Tailscale library declare. `cargo xtask dist` sets `13.0`, the oldest macOS the pinned Go supports, when it is unset or empty and keeps a host's value |
| `CONCORD_MACOS_INFO_PLIST` | macOS build | The absolute path of an `Info.plist` linked into the desktop executable (empty: none): a non-root core sees other processes' sockets on macOS 27 only under a dotted `CFBundleIdentifier` |
| `CONCORD_TSNET_SHA256` | Build | Pins the Tailscale library to this SHA-256. A required build sets it itself, to nothing on Android; another build takes the host's, and refuses an empty one. A core started with privileges loads the library into that process, so it is pinned: the core checks the bytes and loads them from an anonymous memfd on Linux, elsewhere from a directory it creates for itself (0700, or on Windows a protected DACL for SYSTEM, Administrators and the owner) and clears at the next start. That directory goes in the temporary directory (for the SYSTEM account a Windows Helper runs the core as, `C:\Windows\SystemTemp` whatever the environment says), except in a core running as root for another user (setuid root, FlClash's TUN mode on macOS), whose `TMPDIR` its caller chose: there it goes in root's own temporary directory (on macOS under `/var/folders`), the library does not load unless that directory and every one above it belong to root and nobody else may write them, and only the library beside the executable (on macOS also in `../Frameworks`) is a candidate, not `CONCORD_TSNET_LIB` or the bare name. Those can still be the caller's on macOS, through a writable bundle or a link to the core, so a candidate must be a regular file and a mismatch there does not report the hash found. A library that does not match fails every tailscale dial; no other candidate is tried. Unset, the library loads unchecked |
| `CONCORD_DEBUG` | Run | Any value also writes errors to standard error |
| `CONCORD_HOME_OWNER_SID` | Run (Windows) | Interactive user SID (`S-1-5-21-...` or Entra ID `S-1-12-1-...`, never a service or well-known privileged SID) of the host user when an elevated Windows service starts the core. With it set, `HomeDir::validate_root` accepts only a real directory owned by that SID (or owned by `BUILTIN\Administrators` with an explicit Allow ACE naming that SID with directory write and no matching Deny ACE) and refuses foreign-owned files for in-place modification |
| `DISABLE_NFTABLES` | Run (Linux) | `1`, `t`, `T`, `TRUE`, `true` or `True`, as mihomo reads it: `tun.auto-redirect` installs its rules with iptables even where nftables is available |
| `TOKIO_WORKER_THREADS` | Run | The desktop binary's runtime worker count; unset, it is the number of CPUs the process may run on |
| `BORING_BSSL_RUST_CPPLIB=c++_static` | Android, HarmonyOS build | Links BoringSSL against the SDK's static C++ runtime |
| `AWS_LC_SYS_NO_JITTER_ENTROPY` | Build | Workspace default `1` disables AWS-LC's optional CPU jitter entropy collector; `0` restores the dependency default |
| `CFLAGS_<target>`, `CXXFLAGS_<target>` with `-DNDEBUG` | Release build | Compiles the C dependencies without their `assert`s |
| `CFLAGS_<target>`, `CXXFLAGS_<target>` with `-march=x86-64` | Release build, x86_64 Linux | Compiles the C dependencies for the instruction set rustc targets |

An executable that links `c++_static` on Android also needs `-C link-arg=-lc++abi`.

`crates/tsnet/build.rs` passes the same `-march` to cgo when it builds for Linux amd64. A C compiler given no `-march`
takes its distribution's default, which was x86-64-v3 for the v0.1.0+3 Linux x86_64 core: that core dies of `SIGILL`
before `main` on a CPU without AVX. The release workflow's x86_64 GNU row starts the core and preloads the Tailscale
library under qemu on such a CPU.

A release build defines `NDEBUG` for the C dependencies, as BoringSSL, AWS-LC and quickjs-ng do in their own release
builds. Nothing does it for the host: AWS-LC (`aws-lc-sys`'s default cc build) and quickjs (`rquickjs-sys`) never
define it, and cmake-rs drops CMake's `/DNDEBUG` from BoringSSL under the Visual Studio generator. A live `assert`
aborts the whole core on a bad certificate, a third-party script or a misused BoringSSL call. Debug and test builds
keep them, and `boring-sys` builds at `opt-level = 0` there so that BoringSSL's are on too.

Workspace builds use non-FIPS `aws-lc-sys`. Its OS entropy path avoids jitter collector initialization on the
process's first random request, including the first TLS connection. This setting affects every AWS-LC caller;
BoringSSL is separate. The DRBG is still seeded by the operating system and uses hardware randomness for
personalization when available. Without it, the extra input also comes from the OS, so upstream's two independent
entropy sources are no longer guaranteed. This is an entropy-source policy choice, not a FIPS configuration. With
the collector on, TLS-based protocols took about 53 ms to start; with it off, about 16 ms (Go: 34 ms).
Recheck that the setting still takes effect when `aws-lc-sys` is upgraded.
