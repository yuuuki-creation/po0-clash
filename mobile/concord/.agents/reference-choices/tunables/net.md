## Tunables

| Item | Value | Basis | Citation or derivation |
|---|---|---|---|
| `net::dial::FALLBACK_AFTER` | 300 ms | B | mihomo dualStackFallbackTimeout = 300 * time.Millisecond (`component/dialer/dialer.go:24`), the head start of the preferred family; same value. |
| `net::relay::ATTACHED_REPORT` | 1 s | B | mihomo's statistic manager samples traffic once a second (`tunnel/statistic/manager.go:116`); a report more often than the consumer's sample adds nothing. Same period. |
| `net::relay::TCP_BATCH_BUFFERS` | 8 | C | Linux UIO_FASTIOV = 8 (`include/uapi/linux/uio.h`, read as NDK sysroot `usr/include/linux/uio.h:26`): sendmsg/writev keep up to 8 imported iovecs on the stack, so 8 owned reads per write avoid a per-call iovec allocation. |
| `net::sockets::LISTEN_BACKLOG` | 2147483647 | C | The backlog of an outbound node's own listener, asked for as `crates/inbound/src/bind.rs::LISTEN_BACKLOG` is, for the same reason: each system lowers it to its own limit. |
