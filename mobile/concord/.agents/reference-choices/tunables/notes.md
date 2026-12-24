# Tunables

BBR uses the 200 ms minimum ProbeRTT duration (basis B, mihomo
`transport/tuic/congestion_v2/bbr_sender.go:53`). The single constant now lives in
`vendor/quinn-proto/src/congestion/bbr/rtt.rs::PROBE_RTT_TIME` and is registered in
`vendor/PATCHES.md`.

Stock BBR caps its window at 20000 packets (basis B, mihomo `transport/tuic/congestion/cubic_sender.go:18`
`MaxCongestionWindowPackets`, applied at `transport/tuic/congestion_v2/bbr_sender.go:309`). The constant lives in
`vendor/quinn-proto/src/congestion/bbr/mod.rs::K_MAX_CONGESTION_WINDOW_PACKETS` and is registered in
`vendor/PATCHES.md`.

The MASQUE benchmark peer reads 8192 bytes per TCP read, matching Rust Tokio 1.54.1
`src/io/util/mod.rs:88` (basis B, the runtime copy helper's default).

The remembered DNS suffixes of a tailnet (`crates/mesh/src/remembered.rs`) have no cap on their number or on the
file's size: no requirement: knob removed. Concord alone writes the file, from the netmap the node library holds in
this process, which tailscale does not bound either (`control/controlclient/direct.go:1306-1316` reads a message of
any `uint32` length); it is read whole like the home directory's other state files, and a suffix longer than a DNS
name (`mesh::remembered::NAME_LIMIT`) marks a file Concord did not write. The digest and the tables built from it
follow the netmap in size the same way; the node sends one at a time (a signal of capacity one, the latest read when
it is taken) and one snapshot is kept. One task of one network writes the file.

MITM decides these things Surge's manual leaves open (basis O). Hop-by-hop cleanup comes before a failed body rewrite's
"as it came": a `Content-Encoding` that `Connection` names is dropped though the bytes stay encoded, as a forwarder
passes on no field `Connection` names (`crates/mitm/src/headers.rs`, `remove_hop_by_hop`). The request phase reads the
head each stage left; the response phase's `request-head` and script read the one the connection that took the request
was given, request line included (`crates/mitm/src/forward.rs`, `send_upstream`), so a rule sees what the server saw.
Capture records that head at each attempt, so a send that fails keeps the head last tried, and a request never fitted to
a connection keeps the one it came with. The engine's own diagnostics name the rule or script, why, and at most the host
(`crates/mitm/src/exchange.rs`, `answer_locally`): a URL or a head may carry credentials. Two texts are the exception
and are passed on as they come, because a failure is traced with them: what a script throws
(`crates/mitm/src/quickjs/run.rs`, `describe_exception`), into the log and a manual run's output, and what a proxy or
the server said when a request failed (`crates/mitm/src/exchange.rs`, `proxy_error`), into the log and the capture
summary. Either may repeat a credential. What a script writes to `console` is its own diagnostic and is passed on, cut
to the line limit; a notification goes to whoever watches for it and not to the log, and a jq filter that fails reports
a fixed reason. Beside a trailer still declared for a body not yet read, a message states no `Content-Length` in either
direction and goes chunked over HTTP/1.1, so that the encoder is told what the head says (`crates/mitm/src/body.rs`,
`into_body`). A message the wire has ended without trailers declares none, to a script as on the way out, since none can
come; the representation length of a HEAD or 304 stays, and a status that turns one into an answer with content states
the length of what is sent (`crates/mitm/src/exchange.rs`, `finalize_response`). A script's text that holds an unpaired
surrogate reaches the host with U+FFFD in its place, as `TextEncoder` encodes it here: the host cannot hold one, and
dropping the whole result would send on what the script's framing or body should have refused
(`crates/mitm/src/quickjs/prelude.js`, `finish`). Names of one header spelled in different cases add up to every value
given, so a conflicting framing value is seen rather than overwritten. An `http-request` or `http-response` script with
`requires-body` may put a body in place of one known to be empty, whatever the order in which the status and the body
came; without one given the message keeps the length it stated. Whether an answer carries content is decided by the
method the client asked and the status it gets: to HEAD, or as a 304, a body a script gives is not sent and says nothing
of how long the representation the answer stands for is, so no `Content-Length` goes, while trailers alone, which cannot
go either, leave the stated length and encoding as they came (`crates/mitm/src/session_script.rs`,
`apply_response_script_result`). The same holds for a request script's own answer, while a `map-local` line's fixed data
still gives its length (`crates/mitm/src/exchange.rs`, `local_response`).

Modules that name one URL share its stored file and refresh it on their own, and Surge's manual does not say which
answer such a file keeps (basis O). `ResourceStore` keeps the answer to the latest request, so a slow answer to an
earlier one cannot put older content, or its own failure, over what a later one published. A request is numbered when
the local download attempt enters the download pipeline, after its refresh has a download permit, and an answer
numbered below the last success for its URL is dropped. A success that confirms the file already stored advances the
number; a failure, or a file held back because it does not compile, keeps the number of the last success. The numbers
are in memory only, as no request outlives the process
(`an_older_response_does_not_replace_what_a_later_request_published`,
`an_older_response_does_not_replace_content_a_later_request_confirmed`,
`an_older_failure_is_not_recorded_over_what_a_later_request_published`).

A MITM module refresh (`crates/engine/src/engine/mitm/fetch.rs`, `publish`) does not take a file whose content
makes the profile report an error the profile in force does not: basis O, a product decision the reference row for
MITM and modules leaves to Concord (Surge's manual does not say what a module update with a broken script does). The
error names the module and the line it is on (`concord_mitm::SectionError`), the line names the file it reads
(`ResourceDef::lines`), and that file alone stays as it was in the index, with the error recorded on its URL
(`moduleStatus` reports it as failed) and `resourceUpdate` failing with the first error. The module's other files
install, so one script that does not compile neither keeps the engine from a fix to another nor leaves a module that
was just downloaded entirely undownloaded. A new error on a line that reads no file this refresh changed (a line of the
profile's own, or one the refresh left alone) refuses the whole refresh, with the index and the engine in force kept
(a file it newly wrote that no index entry names is removed at the next open). Errors the profile in force already
has do not hold a file back, so a module that was broken before still takes a fix. With MITM off nothing compiles, so a
refresh does not run until MITM is on.

A script that fails to compile only because it `return`s from its top level is compiled again as the body of a function
called once (`crates/mitm/src/quickjs/bytecode.rs`, `compile_script`): basis O. Scripts written for Surge, Loon and
Quantumult X do this, and none of their manuals says how a script is run. A script that compiles as a global one stays
a global one, so no script that ran before changes.

A Quantumult X body script takes `bodyBytes` beside `body` (`crates/config/src/mitm/script.rs`,
`ScriptBodyMode::Quantumult`): basis O. Quantumult X's own sample reads a binary body from the `$response.bodyBytes`
`ArrayBuffer` and gives it back with `$done({bodyBytes})` (`crossutility/Quantumult-X`, `sample-bytes-rewrite.js`),
and its rewrite lines have no binary switch (`sample.conf`), but nothing public says what `body` holds then. Concord
makes it a `Uint8Array` when the body is not UTF-8: a script written for both clients runs as a Surge script here
(`crates/mitm/src/quickjs/mod.rs`, `quantumult_only`) and reads `body` as bytes, and a lossy string would corrupt a
body such a script hands back unchanged. A UTF-8 body stays a string, so text scripts see what they saw before; the
cost is that a script that expects bytes in `body` is handed a string for a binary message that happens to be valid
UTF-8. An `application/grpc` body is skipped only for a script that takes text. Given both in `$done` with `body` as
it was handed in, `bodyBytes` is used, so that `$done($response)` keeps a change made to `bodyBytes` alone.

Every tunable (`rules.md`, "Tunables") with its basis: A, a spec; B, the reference's value for the same knob (or,
where mihomo and sing-box have none, the default of the Rust library used there, or the nearest analogue named as
one); C, a derivation from a runtime mechanism; O, a derivation from a cited requirement of a feature only Concord
has. An item is the constant's path: its crate's directory name, its module, then any
inline module, `impl` type or function around it. Values are written as numbers, optionally with a unit (B, KiB,
MiB, GiB, ns, µs, ms, s, min, h), or as the source text in backticks; `cfg` variants of one item are joined by
` / ` in source order. A tunable not listed in these tables is in `xtask/tunables.txt`, which only shrinks except when retracting
an unsupported basis (values unchanged, naming the retracted items in the same change). xtask's `tunables` test holds
each row's value to the code.
