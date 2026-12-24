## Tunables

| Item | Value | Basis | Citation or derivation |
|---|---|---|---|
| `dns::doh::DIAL_TIMEOUT` | 10 s | B | mihomo DoH dial and TLS-handshake timeout dialTimeout = 10 s (`dns/doh.go:39`, used at `:391`, `:396`); Concord 10 s matches. |
| `dns::doh::MAX_IDLE` | 2 | B | Idle HTTP/1 DoH connections kept: mihomo's DoH transport sets no `MaxIdleConnsPerHost` (`dns/doh.go:388-398`), so Go's `DefaultMaxIdleConnsPerHost` = 2 applies (mihomo `metacubex/http@v0.1.8/transport.go:61`). |
| `dns::doh::PING_INTERVAL` | 30 s | B | mihomo DoH enables HTTP/2 pings on idle connections after SendPingTimeout = 30 s (`dns/doh.go:33`, set at `:445`); Concord's h2 keep-alive interval 30 s matches. |
| `dns::doh::PING_TIMEOUT` | 15 s | B | HTTP/2 ping ack timeout: mihomo leaves `PingTimeout` unset (`dns/doh.go:444-446`), so metacubex/http defaults it to 15 s (`h2_bundle.go:1134`). |
| `dns::dot::MAX_IDLE` | 8 | B | mihomo keeps at most maxOldDotConns = 8 idle DoT connections (`dns/dot.go:20`, used at `:100`); Concord 8 matches. |
| `dns::engine::SAFE_UDP_PACKET_SIZE` | 2048 | B | mihomo `v1.19.33` caps UDP DNS replies at `SafeDnsPacketSize = 2 * 1024` (`component/resolver/relay.go:18`, `:122-124`, used at `listener/sing_tun/dns.go:115`); same value. |
| `dns::enhance::FAKE_RECORD_TTL` | 600 | B | mihomo builds the fake-ip A/AAAA record with dnsDefaultTTL = 600 (`dns/server.go:19`, `dns/middleware.go:167`) and then applies fake-ip-ttl (`:189`), as Concord does with 600 then fake_ttl. |
| `dns::enhance::HOSTS_TTL` | 10 | B | mihomo answers hosts records with Ttl 10 and maps them for 10 s (`dns/middleware.go:61`, `:65`); Concord 10 matches. |
| `dns::enhance::MAPPING_SIZE` | 4096 | B | mihomo's enhancer IP-to-host mapping is `lru.WithSize(4096)` (`dns/enhancer.go:188`); Concord 4096 matches. |
| `dns::fakeip::STORE_SIZE` | 1000 | B | mihomo creates fake-ip pools with Size 1000 (`config/config.go:1545`, `:1557`), the memory store LRU size (`component/fakeip/memory.go:77`); Concord 1000 matches. |
| `dns::hosts::SYSTEM_HOSTS_TTL` | 5 s | B | mihomo re-checks the system hosts file after cacheMaxAge = 5 s (`component/resolver/hosts/hosts.go:18`, copied from Go `net/hosts.go:16`); Concord 5 s matches. |
| `dns::msg::SERVER_FAILURE_TTL` | 5 | B | mihomo caches a SERVFAIL answer for serverFailureCacheTTL = 5 s (`dns/util.go:26`, used at `:78`); Concord 5 matches. |
| `dns::resolver::DEFAULT_CACHE_SIZE` | 4096 | B | mihomo defaults CacheMaxSize to 4096 (`dns/resolver.go:489-490`); Concord 4096 matches. |
| `dns::resolver::DEFAULT_IPV6_WAIT` | 100 ms | B | mihomo waits 100 ms for AAAA (`dns/resolver.go:94`, config default IPv6Timeout 100 at `config/config.go:511`); Concord 100 ms matches. |
| `dns::scripted::SCRIPT_CACHE_SIZE` | 4096 | O | Each of the two caches of `dns` script results, the answers with a `ttl` keyed by script and domain and the replies of the servers a script names keyed also by record type (`crates/dns/src/scripted.rs:42`), keeps up to 4096 entries (`:51-52`) until their TTL ends or the scripts change. Taking a device to resolve a few hundred to a few thousand distinct names a day, 4096 leaves room for the live entries; a smaller cache reruns scripts or asks servers again more often, a larger one keeps more replies. An evicted entry may cost the script run again under the script slots and timeout, or the server it named queried again, depending on which cache lost it (`crates/dns/src/enhance.rs:170-186`, `crates/dns/src/scripted.rs:200`). Replies differ in size (`:189`), so this bounds entries, not bytes. |
| `dns::system::REFRESH` | 300 s | B | mihomo re-reads system DNS servers after SystemDnsFlushTime = 5 min (`dns/system.go:16`); Concord 300 s matches. |
