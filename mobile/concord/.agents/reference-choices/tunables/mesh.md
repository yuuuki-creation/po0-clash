## Tunables

| Item | Value | Basis | Citation or derivation |
|---|---|---|---|
| `mesh::service::START_TIMEOUT` | 30 s | B | Analogue: mihomo `3f27ef39` bounds applying the node's preferences by context.WithTimeout 30 s (`adapter/outbound/tailscale.go:194`) and a dial's wait for the node only by the dial's own context (`:261-270`); Concord bounds that wait by the same 30 s as well. |
| `mesh::receipts::STOP_TIMEOUT` | 10 s | B | Analogue: sing-box bounds fatal service stop by `FatalStopTimeout` = 10 s (`824dbcf` `constant/timeout.go:18`, `cmd/sing-box/cmd_run.go:226`); Concord bounds per-directory tsnet stop receipts and `Mesh::drained()` by the same 10 s. |
| `mesh::launch::SWAP_GRACE` | 5 s | B | Analogue: shared teardown deadline for a replaced Tailscale userspace stack to stop its outbound send task (aborting it on timeout) and return exclusive `DirectRx` ownership from its inbound driver before terminating the node for retry. sing-box bounds a service's close by `StopTimeout` = 5 s (`824dbcf` `constant/timeout.go:17`, `adapter/lifecycle.go:104`); same value. |
| `mesh::tunnel::DNS_TIMEOUT` | 5 s | B | mihomo DefaultDNSTimeout = time.Second * 5 (`component/resolver/resolver.go:38`) bounds its query through the node (`dns/tailscale.go:55`) as any DNS request; same value. |
| `mesh::tunnel::LOOKUP_TIMEOUT` | 5 s | B | mihomo's LookupHook resolves the node's control and DERP hosts through its resolver (`adapter/outbound/tailscale.go:167-172`), whose requests DefaultDNSTimeout = 5 s bounds (`component/resolver/resolver.go:38`); same value. |
| `mesh::via::OPEN_TIMEOUT` | 5 s | B | mihomo DefaultTCPTimeout = 5 * time.Second (`component/dialer/dialer.go:22`), for a dial whose context sets no deadline; same value. |
| `mesh::via::SLOT` | 4096 | A | The largest datagram on the path: a DNS answer within the 4096-byte EDNS payload RFC 6891 §6.2.5 recommends. A stream's read takes at most one buffer as well. |
| `mesh::via::STREAM_SLOTS` | 1 | C | A stream (control, DERP, or one of the node's own to a tailnet address) is read by one Go `Read` at a time, which takes what one buffer holds (`crates/mesh/src/via/pipe.rs` (`Pipe`)); a second buffer would only queue ahead of it. Only a node with a `dialer-proxy` and no direct UDP path carries its peers' traffic this way, through DERP. |
| `mesh::via::TAILNET_PACKET_SLOTS` | 4 | C | A UDP session to a tailnet address is the node's DNS forwarder asking one question of one resolver (`net/dns/resolver/forwarder.go` `sendUDP`), a session per query (`crates/mesh/src/via/dial.rs::Carry`). |
