# Architecture

This describes the tree as it is. Where this file and the code disagree, the code wins; fix this file.

## Principles

- **Config is data.** `concord-config` parses YAML into typed definitions with no sockets, no tokio and no runtime
  objects, so parsing, validation, share links and dumps work on their own.
- **No global mutable state.** Everything hangs off an `Engine` instance; tests run several at once.
- **Capabilities are types.** Closed enums and explicit `Stream` methods (`tcp`, `into_tcp`, `peer_addr`,
  `needs_handshake`, `direct`, `into_split`, the buffer requirements and `poll_*_buffer`), never `Any` and downcasts.
- **Abstraction cost follows frequency.** Per connection may box (`async_trait`, `Box<dyn Stream>`); per packet may
  not allocate (`PacketSession` is `poll_*`, `PacketBuf` keeps headroom so headers are written in place); TUN uses
  concrete types.
- **One entry for outbound sockets** (`concord_net::Sockets`), enforced by `clippy.toml`.
- **A config snapshot is separate from state that outlives it.** Selections, the connection table and counters are
  not part of the config.
- **Platform differences stay in `concord-platform` and `concord-tun`.**

## Crate Layers

The exact edges are in `xtask/src/layers.rs`. From the bottom up:

| Layer | Crates | Role |
|---|---|---|
| Base | `common` | Addresses, flow metadata, `Stream`, `Outbound`, `PacketSession`, events, errors, and the injected traits (`FlowHandler`, `SocketFactory`, `HostResolver`, `NodeDialer`, `EventSink`, `intercept`) |
| Pure | `config`, `rules` | Profile parsing and validation; the rule compiler and route program. No tokio |
| OS | `platform` | The `Platform` trait a host implements (`protect`, process lookup, default interface) and native system calls (sockopts, splice, tproxy, rlimits, owned mmap buffers) |
| Sockets and crypto | `net`, `tls`, `netstack` | Socket factory, dialing, loopback guard, the relay; rustls and BoringSSL backends, fingerprints, REALITY, ECH; the user-space TCP/IP stack shared by TUN and WireGuard |
| Links | `transport`, `quic`, `proxy` | ws, gRPC, h2, xhttp, obfs, ShadowTLS, sing-mux; QUIC for the outbounds and DNS: the quinn runtime on the engine's tasks, QUIC over a `PacketSession`, socket obfuscation and port hopping, congestion controllers, shared connections and streams; the outbound protocols and how a node's link is composed; behind `server`, the protocol servers a listener runs |
| Services | `download`, `dns`, `group` | HTTP client and bounded resource downloads; resolver, upstreams, fake-ip, cache; groups, providers, health checks |
| Pipeline | `tunnel` | Pre-handle, sniff, route, dial, track, relay; UDP NAT; connection table |
| Edges | `inbound`, `tun`, `mitm` | mixed/http/socks/redir/tproxy listeners, a profile's named listeners and tunnels, and the sockets protocol servers run on; TUN device, routes and stack driver; MITM, scripts, capture |
| Root | `engine` | Composition, lifecycle, apply, background tasks, state that outlives a config |
| Control | `proto`, `api`, `controller`, `rpc`, `ipc`, `ffi` | Wire types and registry; one typed function per method; the Clash REST and WebSocket API for dashboards; JSON-RPC; socket framing and handshake; the C ABI |
| Embedding | `embed` | Runtime, engine and control assembled for a host's process, and the once-per-process start the in-process binaries share |
| Binaries | `bins/desktop`, `bins/android`, `bins/ios`, `bins/ohos` | The `concord` executable, the C ABI `cdylib`s shipped as `libconcord.so` and the C ABI `staticlib` `libconcord_ios.a` |

Inversions that keep it acyclic: inbound and tun hand flows to the tunnel through `FlowHandler`; proxy dials named
nodes (`dialer-proxy` may name a group) through `NodeDialer`; DNS dials through the tunnel with `dns::UpstreamTunnel`,
which the tunnel implements over the runtime of the resolver's config and guards against loops; providers download through `download::Fetcher`; MITM is offered
flows through `common::intercept`, and the engine links both MITM and the protocol servers.

The MITM crate uses the leaf crate `proto` for validation views and script output. Capture records and module state
remain with their producers until `api` converts the snapshots.

The control crates take what they need below `api` from the crate that owns it: `common`'s `sync`, `Tasks` and the
`ConnRecord`s the controller writes `/connections` from, and the platform's clock for the controller's timestamps.
`api` re-exports a lower type only where its own signatures carry it (`Origin`, `ControllerCors`), not to route around
`check-layers`.

## TCP Data Path

`tunnel/src/tcp.rs` `handle`, in mihomo's order, which apps depend on:

1. An inbound or the TUN stack produces `FlowMeta` and a `BoxStream` and calls `FlowHandler::handle_tcp`.
2. Pre-handle: fake-ip reverse lookup, hosts; an unmapped fake-ip is dropped.
3. Sniff: a bounded peek (TLS SNI, HTTP Host); the bytes are kept and replayed with `PeekedStream`.
4. MITM offer, when an interceptor is installed: it takes the flow or hands it back.
5. Route and dial, overlapped with reading the client's first bytes: the route program resolves IP and process
   lazily, groups resolve to a leaf, the leaf's `Outbound::connect` dials through `Sockets`. The flow is dialed once
   under a 5 s deadline. Within it, `net/src/dial.rs` tries each resolved address of the target or server (in order,
   all at once with `tcp-concurrent`; with both families the preferred one has 300 ms to win) and stops at a
   `no_retry` error or descriptor exhaustion. A failed dial is not retried; it is reported to the url-test, fallback
   and load-balance groups on the chain. A chain through a smart group is the exception (`tunnel/src/smart.rs`):
   after a node-level failure (a timeout, a refused connect or another node error, not a target refusal) the
   group's next member is dialed, at most four more within the same 5 s, ejected members last. An attempt that a
   member not yet tried, not ejected and with a route could still follow is bounded by the RTO of its member's
   connect time (at least 1 s); a member that ran out of that bound while another then connected is reported as
   failed. A group a selection holds on one member is not
   redialed.
6. Track: the connection is registered in `ConnTable`, which owns metering and cancellation; dropping the
   registration removes it.
7. Relay: `net/src/relay.rs` drives both directions in one task. Each ordinary read borrows a pooled buffer with a
   32 KiB fallback, reader/writer MTU sizing and writer headroom; the owner returns after the write. A bare TCP sink
   can batch eight owned reads without copying their payloads, draining on source Pending, EOF or error. Two bare
   TCP sockets use `splice` from the first byte on Linux; a netstack connection to a direct socket is attached so the
   stack moves bytes itself with no relay task. After one side's EOF the relay shuts the other's write side and runs
   until the open direction ends on its own, with no timer.

A config apply builds a new `tunnel::Runtime` and swaps it in. A TCP flow routes, dials and retries with its original
runtime. After setting up the smart group tap, if any, the flow releases the runtime before relaying. DNS
messages, dynamic ECH lookups and new XHTTP uploads that need a dial use the current runtime. Internal flows
keep a weak reference to their original restricted resolver. When MITM takes
over, the flow releases its runtime before driving the session in the same task. The session keeps the section's
`Core`, so a replaced `MitmEngine` can drop before the session ends. An upstream route holds its own runtime
while it can still dial, including a possible retry on a reused connection.

## UDP

The route decision and the outbound socket are two tables (`tunnel/src/udp/`): flows keyed by (source,
destination) are routed once, and sessions keyed by (source, outbound) are shared, so each destination follows its
own rule while the external mapping stays endpoint-independent. A protocol that can reach only one destination per
session (plain vmess) adds the destination to the session key. One connection record per session. A task that runs
only while there is UDP traffic sweeps idle flows and sessions once a second, and the NAT clock counts its ticks. A
flow's idle limit comes from its first datagram or else its destination port (`udp/idle.rs`); a session keeps the
longest limit of any flow bound to it since it was made. A full flow table evicts the least recently active entry on
each insert (as sing-tun's freelru does) from queues kept per sweep tick, moving the flows found active since to their newer tick, so a port scan does not rescan it for every
new flow. One eviction can move every entry first, under the queues' lock.

The TUN driver hands each receive round to the tunnel as one batch (`udp/batch.rs`). Inside a `BatchRound`, datagrams
for sessions that send in batches are copied into a per-thread buffer, chained per session, and each session's run is
sent when the round ends. The round also keeps its last flow, so a run of datagrams to one flow skips the flow table,
as sing-tun's `packetFlows` does; a flow this thread removes is forgotten at once, and another thread's removal
reaches the round at the next round. Outside a round, sending tries `poll_send_with` inline and falls back to a bounded
per-session queue. Each session has one receive task, unless its reply writer adopts it (`UdpReply::adopt`): the TUN
driver then polls the session's replies in its own rounds, and a task only waits for the session to be closed.

UDP inbound loops charge tokio's cooperative budget per receive (`consume_budget`), because a socket that reports
spurious readiness (Windows AFD) would otherwise hold a worker indefinitely.

## Outbounds

`Outbound` is the one trait a leaf implements; groups are not outbounds. `proxy/src/build.rs` maps each
`ProxyKind` to its builder, wrapped in sing-mux when configured. A node's `Link` composes dial, TLS and a
`TransportStack` of closed `Layer` variants; QUIC protocols (hysteria, hysteria2, tuic, shadowquic) use quinn through
`proxy/src/quic.rs`, which resolves the node, opens its socket and runs the handshake, and `concord-quic`, which holds
what needs no node: socket obfuscation and port hopping, the congestion controllers, shared connections, the
stream type, the quinn runtime whose drivers run on the engine's tasks and the socket over a `PacketSession` that
carries a `dialer-proxy`. DoQ and DoH3 take the runtime and that socket from it too. `concord-quic` depends on
`concord-common` alone. Dependencies arrive through `DialEnv`
(`SocketFactory`, `HostResolver`, `NodeDialer`, `EventSink`). Datagram protocols share `dgram`: an `Encoder` frames a
datagram in front of its payload for either carrier. Over a byte stream (trojan, VLESS, VMess, UDP-over-TCP, mieru,
gost relay) `StreamSession` pairs it with a `Decoder` that reassembles frames; over UDP to a relay (SOCKS5,
Shadowsocks, ShadowsocksR) `UdpRelay` pairs it with an `Opener` that unframes each whole datagram in place.

TLS has two backends: rustls with aws-lc-rs by default, BoringSSL where a `client-fingerprint` needs a browser
ClientHello; REALITY and ECH are implemented in `concord-tls`.
rustls runs on the native record engine as soon as the handshake ends. A node's own TLS (`Link::open`) and the
HTTP/2 carriers (Gun, XHTTP) use `connect_whole_dialing`: a read takes the rest of the current record and up to a copy
buffer of the next off the socket. `connect`, for Vision and the handshakes that hand the transport back, reads to
record boundaries. `into_split` hands each half its direction's keys, sequences, KeyUpdate schedule and what was
read ahead. BoringSSL keeps its own object and moves to the engine at a quiescent `into_split` when the suite
allows it; a buffered, previously read or closing connection keeps its original object behind the plain-lock
fallback. Vision's explicit record-boundary connection and REALITY already own their records.

## TUN

`concord-tun` opens the device (Linux with offload and one queue per worker, utun, wintun), installs routes and runs
the stack driver over `concord-netstack`, Concord's own TCP stack. Flows go to the tunnel through `FlowHandler`
like any inbound. Receive rings are owned mmaps that opt out of transparent huge pages.

The driver is one Tokio task per queue (`tun/src/stack/driver.rs`). Each poll runs rounds of device reads, stack
input, timers and transmit until nothing is left or Tokio's cooperative budget, which every device read and write
draws on, is spent, and a poll that still has work wakes itself, which puts it behind the worker's other tasks. A
round reads at most `RX_BATCH` packets; on macOS, the one device that returns more than one packet per read, a read
asks for `RX_BATCH_START` at first, twice as many after a full read and half as many after one under half full. Before each pass it drains its own poller under `OwnWake`
(`stack/own_wake.rs`), so the wakes that drain raises for the driver itself do not send it back through the
scheduler. On Linux and Android the device and the sockets of adopted sessions sit on a queue poller
(`tun/src/reactor.rs`): while the driver is busy they stay there, and when it goes idle `Reactor::set_busy` parks on
that poller until the waits have cost what moving each descriptor back to Tokio would, then moves them. The
trade-offs against sing-tun's engine goroutine are under "TUN driver scheduling" in
`.agents/reference-choices/deliberate/tun.md`.

## Engine And Control Plane

`concord-engine` owns home, platform, the event hub, `ConnTable`, selections, route counters, options, listeners and
the current runtime. An apply is serialized: load the profile, compile the route program, build the runtime, swap it,
then reconcile listeners, TUN and DNS; providers load afterwards and report `loaded`. A rejected profile falls back to
the built-in empty config and says so. Background tasks belong to the engine's `TaskTracker` and are awaited on
shutdown, up to a bound. Every other crate registers its tasks there through `concord_common::Tasks`. A config's
nodes, resolver and groups get one whose tasks end when that part is dropped or the engine stops; the tunnel and the
connection table get one the stop leaves alone, because closing every connection ends their flows. The listeners,
the TUN stack and MITM outlive a shutdown, so they take the config's `Tasks` each time they start or apply, not once:
the stop is replaced at shutdown, and what they leave running (accepted connections, DNS answers, sessions) ends with
it. The engine's own work runs on its `Tasks` too. xtask's `task_owner` test keeps `tokio::spawn`, runtime handles,
`JoinSet` and `TokioExecutor` out of `proxy`, `quic`, `mesh`, `transport`, `net`, `tls`, `dns`, `group`, `tunnel`, `inbound`,
`tun`, `mitm`, `engine` and `api`, and out of `controller`, whose sessions run on a `Tasks` over its listener's own
tracker and have ended before `serve` moves the listener or returns. One exception: MITM runs a jq body rewrite on a
`std::thread` of its own, for its stack size. No tracker holds it and shutdown does not wait for it; the thread owns
its body budget and jq slot until it exits, and a rewrite that times out only stops being waited for.

What the engine runs has one of three lifetimes, and a new service picks one:

- The core's, from `core.init` to shutdown: the control plane, the external controller, MITM's CA, scripts and
  captures, the geo store and its auto-update.
- A config's, from one apply to the next: the runtime (rules, nodes, resolver, groups), health checks, provider and
  rule-set updates, NTP, the fake-ip store and `dns.listen`, which a health check may resolve through. They run
  whether or not the core runs.
- A run's, from `engine.start` to `engine.stop`: what takes traffic in, the inbound listeners and the desktop TUN, and
  MITM's scheduled scripts. An apply opens them only while the core runs. Android's TUN comes and
  goes with `tun.start` and `tun.stop` instead, and its stop ends the run.

A stop leaves established connections relaying. A new service starts and stops where the Go core's counterpart does;
a departure needs a reason the Go behaviour is wrong for the host and an entry in `reference-choices.md`, as
`dns.listen` has. `engine::lifecycle_tests` walks apply, start, stop and start again and fails when a port or a
task begun by a start outlives the stop.

The control plane is layered: `proto` (types, errors, the method registry with execution class `inline`, `serial` or
`concurrent`, stream policies `latest`, `drop_oldest` or `resync`) → `api` (one async function per method) → `rpc`
(JSON-RPC 2.0, cancellation, credit-based subscriptions) → `ipc` (length-prefixed frames and the token handshake over
a Unix socket, named pipe or loopback port) or `ffi` (C ABI for in-process hosts). Core work never blocks on event
delivery.

## Settled Decisions

`quic/src/congestion.rs` and `quic/src/socket.rs` already use `concord_common::sync::lock`.
mieru's and AmneziaWG's `invalid` add a protocol prefix and stay local.

`ss::crypto::CryptoIo` and `SsKey` stay in `ss`, because Trojan's `ss` option is the Shadowsocks
AEAD stream itself, not a general AEAD layer. The per-protocol counting nonces stay separate: mieru increments
big-endian (`proxy/src/mieru/cipher.rs`), Snell little-endian (`proxy/src/snell/frame.rs`), VMess writes a 16-bit
count over the first two IV bytes (`proxy/src/vmess/crypto.rs`), and REALITY XORs the TLS 1.3 sequence into the last
eight (`tls/src/tls13/schedule.rs`, which REALITY uses); each follows its protocol, so one helper would need a mode per caller.
`net::relay`'s `Half` asks its streams for `tcp` and `direct` at each use rather than once per turn:
`PeekedStream::tcp` and `direct` (`common/src/stream.rs`) turn from `None` to `Some` once the replayed head has been
read inside the same `Half::poll` loop, and `RecordIo`'s `RecordReader::tcp` (`tls/src/record/recv.rs`) follows record
alignment, so a snapshot would hold back the switch to splice or direct I/O by a turn.

`proxy/src/lazy.rs` keeps two state machines on purpose. `HeadFirst` holds one enum for its own header (held,
staged, open). `Kick` watches any inner stream that sends its header on a zero-length write, vmess, smux, shadowsocks
and VLESS streams as well as `HeadFirst`, and records whether a read or a write started it, which only the layer
above the inner stream can see once the halves split. Merging them needs a `Stream` method that reports the header
phase, a decision in every `stream_policy!`.

The tunnel first-byte window and sniff waits, h2io ping timeout and xhttp keepalive period are registered in
`reference-choices.md`. `tunnel::tcp::MeteredStream` forwards both owned reads and writes and meters their bytes.
