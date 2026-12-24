## Matching The References

Concord already takes these from the references; keep them unless the reference moves.

- [language-neutral] **An age secret key** is read only with its upper-case prefix, as mihomo reads it: its
  `metacubex/age 20260603010618` takes `AGE-SECRET-KEY-1` (X25519) and `AGE-SECRET-KEY-PQ-1` (post-quantum)
  (`parse.go:55-58`) and rejects an all-lowercase key. Concord takes only the X25519 one.
  `a_lowercased_secret_key_is_rejected` holds the lowercase rejection.
- [language-neutral] **HTTP/2 client liveness** follows the Go HTTP/2 clients mihomo runs: the idle timer restarts
  on every frame read, and when it fires a PING goes out and the connection closes if it is not answered. gun, XHTTP
  and MASQUE run on `metacubex/http v0.1.8` (`h2_bundle.go:9572-9580`), h2mux's sing-mux `v0.3.12` on
  `golang.org/x/net v0.35.0` (`http2/transport.go:2221-2230`, `:916-929`). A h2mux stream whose response misses the
  open timeout is reset with a PING, as x/net does for a request it cancels (`:1670-1699`, `:3008-3010`); that PING
  has no deadline of its own, and until it is answered the session takes no new stream ("Deliberate Differences").
  `h2io::tests::a_ping_waits_a_full_interval_after_the_last_frame_read`,
  `singmux::pool::tests::a_session_that_answers_neither_an_open_nor_a_ping_is_not_picked_again` and
  `singmux::pool::tests::a_session_that_answers_the_ping_after_an_unanswered_open_is_reused` hold it.

- [language-neutral] **sing-mux session dials** follow SagerNet/sing-mux's main branch (`9cdc0254e52b`), ahead of the
  versions sing-box (`caf09fe32475`) and mihomo (`v0.3.12`) pin: those hold the client's lock across a dial
  (`caf09fe32475` `client.go:165-192`), so a burst dials one session at a time and its last callers miss their dial
  deadline. A session being dialed is in the pool with the callers waiting for it counted as its streams, so dials
  run side by side and `max-connections` counts those in flight (`client.go:190-255`, `:299-330`). A dial is
  dropped when its last caller leaves (`:257-282`), and a reset cancels it, its callers dialing anew (`:53-58`,
  `:399-407`). Without `max-connections` a session takes
  streams up to `max-streams`, else `min-streams`, else eight before another is dialed (`:251`), where the pinned
  versions reuse only an idle one unless `max-streams` is set. A dial that comes back to its own node through
  `dialer-proxy` fails as a dialer loop. `singmux::pool::tests::a_burst_dials_its_sessions_side_by_side`,
  `singmux::pool::tests::max_connections_counts_the_sessions_still_dialing`,
  `singmux::pool::tests::a_session_takes_max_streams_else_min_streams_without_max_connections`,
  `singmux::pool::tests::a_dial_every_caller_gave_up_on_leaves_no_session`,
  `singmux::pool::tests::a_reset_during_a_dial_sends_its_callers_straight_to_a_new_one` and
  `smux::tests::two_muxed_nodes_that_dial_through_each_other_are_a_dialer_loop` hold it.

- [language-neutral] **mieru session segments under TCP fragmentation** are each written alone, split, before the next
  segment is stamped (`enfein/mieru/v3 v3.38.1` `pkg/protocol/underlay_stream.go:612-656`), the client's
  opening one included; `a_first_writes_open_segment_alone_is_fragmented` holds it.

- [language-neutral] **Downloads and URL tests speak HTTP/1.1 without ALPN** as mihomo `3f27ef39` does: its
  provider and geo downloads (`component/http/http.go:70-87`) and URL tests (`adapter/adapter.go:229-239`) each
  build an `http.Transport` with their own dialer and TLS config, which keeps metacubex/http v0.1.8 from turning
  HTTP/2 on (`transport.go:471-475`), so the hello offers no ALPN; Go writes header names in canonical case.
  `crates/download/src/http.rs` (`connect`) does the same; `a_request_goes_out_as_go_writes_it` and
  `the_tls_hello_offers_no_alpn` hold it.

- [language-neutral] **What a stop sends** follows sing-box `824dbcf`: an outbound's close cancels its context
  and runs its cleanups (`adapter/lifecycle.go:128-142`); TUIC closes its QUIC connection with
  CONNECTION_CLOSE (`protocol/tuic/outbound.go:164-171`) and SSH closes the TCP connection without
  SSH_MSG_DISCONNECT (`protocol/ssh/outbound.go:263-270`). mihomo Alpha `3c0d10a5` closes no outbound on shutdown
  (`hub/executor/executor.go:532-538`). Concord's engine stop cancels every teardown that only tells a peer
  goodbye (a sing-mux close, a queued control frame) and keeps only a QUIC connection's
  CONNECTION_CLOSE and its drain; `proxy::quic::tests::a_stop_sends_connection_close_and_the_drivers_end_with_the_connection`
  holds it.

- [language-neutral] **When `dns.listen` serves** follows mihomo `3c0d10a5`: `ApplyConfig` opens the DNS listener
  (`updateDNS`, `dns.ReCreateServer` at `hub/executor/executor.go:303`) at `:105`, before `loadProvider` at `:115`
  starts the providers and their health checks, so a node named through `proxy-server-nameserver: [udp://<dns.listen>]`
  resolves on the first round. Concord's `config.apply` opens it the same way, ahead of `start_background`
  (`crates/engine/src/engine/update.rs`, `start_applied_services`), whether or not the core runs; a changed address
  closes the old listener and opens the new one, and `shutdown` closes it. `engine.start` and `engine.stop` do not touch
  it (`crates/engine/src/engine/reconcile.rs`, `sync_dns_server`), while the inbound listeners stay the run's: mihomo's
  `updateListeners` (`:107`) shares the apply pass, but the host here opens them only on `engine.start`. A bind that
  fails is a warning and a fault, never a rejected config. `engine::lifecycle_tests` holds it, including that the first
  health check reaches a node resolved through the core's own `dns.listen`.

- [language-neutral] **VMess server request checks** follow sing-vmess `v0.2.5` `service.go:208-216`: the AuthID's
  CRC32 and a timestamp within 120 s of the clock, before any account's header key is tried, and a replayed AuthID
  is refused (how long, under Deliberate Differences). The clock is the engine's, NTP corrected, as mihomo hands
  `ntp.Now` to the service (`listener/sing_vmess/server.go:73`). The response header echoes the request's option byte, as
  sing-vmess writes it (`service.go:388`, `:414`); v2ray `v4.34.0` and xray write the response's own option, zero
  (`proxy/vmess/encoding/server.go:391`, `:327`), and none of their clients reads it.
  `a_replayed_request_and_a_stranger_are_refused` and `the_time_window_is_the_engines_clock` hold it.

- [language-neutral] **Shadowsocks server UDP sessions** expire after five idle minutes, mihomo `v1.19.33`'s
  `sing.UDPTimeout` (`listener/sing/sing.go:32`), which `listener/sing_shadowsocks/server.go:58` hands to the
  sing-shadowsocks services. An AEAD-2022 session accepts each client packet id once, within a window of 8128 ids
  behind the newest, sing-shadowsocks `v0.2.13` `shadowaead_2022/slidingwindow.go`, checked and recorded at
  `service.go:449`, `:463`; the client-side window (`proxy::ss::window`) is the same one. sing keys a session by its
  id alone (`service.go:429`, `service_multi.go:305`) and sends its replies to the address its latest packet came
  from (sing `v0.5.8` `common/udpnat/service.go:92`). Concord keys it by id, cipher and the key its packets opened
  with, so two users or two ciphers never share a session's key or window, and moves its replies to the client's
  latest address the same way. `an_aead_2022_packet_id_passes_once_and_still_after_a_reload`,
  `a_session_is_its_id_wherever_its_packets_come_from`,
  `a_cipher_changed_under_the_same_key_seals_with_the_new_cipher` and
  `two_users_behind_one_address_and_session_id_get_their_own_sessions` hold it. Its TCP and UDP timestamps are
  read on the engine's clock, NTP corrected, as mihomo hands `ntp.Now` to its 2022 services
  (`v1.19.33` `listener/sing_shadowsocks/server.go:79`; `:89` and `:264`, for users, at `fea29264`);
  `an_aead_2022_server_reads_timestamps_on_the_engines_clock` holds it.

- [language-neutral] **TUN TCP stack** (`crates/netstack`) takes sing-tun `611d83b7`'s Go stack values, which follow
  Linux TCP; each is a row under Tunables. Handshake retransmissions follow their own schedules rather than the RTO
  (`stack_go_tcp_input.go:1281-1297`, `stack_go_dial.go:124-137`), ACKs leave at the end of a pass until 256 KiB was
  received and then wait for a reply or the 25 ms tick below `min(2 * mss, receive_capacity / 2)`
  (`stack_go_tcp_input.go:36-37`, `:884`, `stack_go_conn.go:368-374`), receive starts at 64 KiB and grows to 4 MiB,
  transmit is fixed at 2 MiB (`stack_go_profile_default.go:10`), with unsent read-ahead still capped separately
  (`netstack::stream::UNSENT_LIMIT`, tracked in the tunables ratchet) while `Attachment::download` stays separate from
  `run_output`, and a full 16384-flow table evicts dead/TIME_WAIT flows before SYN-RECEIVED flows
  (`stack_go_tcp_input.go:208-232`) with no separate half-open cap.

- [language-neutral] **TUN TCP receive acceptance** follows sing-tun `611d83b7`: a segment is taken only where it
  overlaps `[RCV.NXT, edge)`, a closed window takes a zero-length segment at RCV.NXT only
  (`stack_go_tcp_input.go:390-403`), and payload is cut at the edge (`:600-602`). A FIN behind taken payload is
  kept when none of that payload was cut, on the edge too, and in order it is taken before segments held out of order
  are joined (`:619-624`, `:645`); one with no payload taken is kept in order or strictly inside the window
  (`:604-616`). An ACK beyond what was
  sent is answered with an ACK and the rest of the segment is dropped in the synchronized states, established and
  closing (`stack_go_tcp_ack.go:102-109`), before any payload reaches a socket, the inline receive path included. An
  ACK is ahead or behind by its signed distance from SND.UNA, so one half the sequence space off is behind
  (`:100-102`, `stack_go_tcp_input.go:384-387`). In the passive handshake an ACK past ISS+1 is answered with a bare
  ACK, and one short of it resets and closes the connection (`stack_go_tcp_ack.go:111-123`). In the active handshake
  an ACK outside `(ISS, SND.NXT]` is answered with a reset at its ACK number and the connection stays in SYN-SENT, as
  sing-tun answers it with its no-flow reset (`stack_go_dial.go:143-148`, `flow_reject.go:69-90`); Concord sends it
  from the connection once the segment is handled, sing-tun on the spot; both count it among the no-flow resets a
  pass may send (`netstack::engine::RESET_BURST`). Payload received before
  is noted for DSACK before the segment can be refused (`stack_go_tcp_input.go:281-284`, `:361-381`). A segment
  other than a reset whose timestamp is older than the last one taken is then answered with an ACK and dropped; a
  timestamp is taken from an acceptable segment starting no later than the last ACK sent, whatever its flags, and
  that edge starts at the initial RCV.NXT (`:174-177`, `:291-316`). Of the segments TIME_WAIT takes as input, a
  reset ends the connection, a FIN is acknowledged and the rest are ignored (`:254-256`, `:331-343`); a SYN that
  starts a new connection takes the address pair first, and the old connection stays until its socket has what it
  is owed (`:117-120`, `:1389-1397`, `:1436-1441`). Input uses the edge published after
  consumption (`stack_go_tcp_input.go:778-813`, `:1030-1044`). Window updates compare it with the unrounded edge
  recorded when an outgoing header is encoded (`stack_go_tcp_output.go:822-843`).
  `consuming_a_full_window_publishes_room_without_transmit_space` and
  `the_window_is_recorded_when_encoded_even_if_egress_rejects_it` hold the two edges.
  `a_closed_receive_window_takes_no_more_payload`, `a_fin_past_the_window_is_not_kept_for_later`,
  `a_fin_on_the_right_edge_in_order_is_taken`, `a_fin_on_the_right_edge_behind_a_hole_is_kept_with_its_payload`,
  `a_bare_fin_on_the_right_edge_behind_a_hole_is_not_kept`, `an_in_order_fin_is_taken_before_held_segments_join`,
  `an_ack_for_unsent_data_in_fin_wait_1_drops_the_whole_segment`,
  `an_ack_for_unsent_data_in_established_drops_the_payload_too`,
  `a_segment_acknowledging_unsent_data_is_not_written_inline`,
  `a_handshake_ack_past_the_syn_ack_is_only_acknowledged`,
  `a_handshake_ack_short_of_the_syn_ack_resets_the_connection`,
  `a_segment_with_an_older_timestamp_is_refused_and_echo_follows_the_acked_edge`,
  `a_segment_with_an_older_timestamp_is_not_written_inline`,
  `a_handshake_ack_half_the_sequence_space_off_is_behind`, `an_ack_half_the_sequence_space_off_is_an_old_one`,
  `a_segment_received_before_is_reported_whatever_refuses_it`, `time_wait_answers_only_a_fin_and_goes_on_any_reset`,
  `a_timestamp_is_taken_from_a_segment_without_an_ack`, `data_right_behind_a_syn_ack_gives_its_timestamp` and
  `a_new_syn_leaves_the_old_connection_to_finish_writing_its_socket` hold it.

- [language-neutral] **TCP checksum of arriving segments** is verified where sing-tun `611d83b7`'s Go stack verifies
  it, on packets a tunnel hands over and not on a TUN's: it turns validation on for a `MemoryTun`
  (`stack_go.go:75-77`) and drops a segment that fails it before demultiplexing (`stack_go_engine.go:700`,
  `:751-783`). The user-space stack WireGuard, OpenVPN, MASQUE, EasyTier and Tailscale run sets
  `netstack::StackConfig::verify_tcp_checksum`, which drops such a segment before it opens, resets or feeds a
  connection, the inline receive path included; the TUN driver leaves it off.
  `a_tunnel_stack_drops_a_segment_with_a_bad_checksum`, `a_direct_receive_stack_drops_a_segment_with_a_bad_checksum`,
  `a_reassembled_segment_is_checked_against_its_checksum`, `a_segment_with_a_bad_checksum_is_not_written_inline` and
  `a_tcp_segment_from_the_device_is_taken_without_verifying_its_checksum` hold it.

- [language-neutral] **Tunnel stack ICMP errors** follow sing-tun `611d83b7`'s Go stack, which hands an ICMP error to
  the connection whose segment it quotes (`stack_go_engine.go:791-793`); the user-space stack WireGuard, OpenVPN,
  MASQUE and Tailscale run does the same for errors addressed to it (`crates/netstack/src/engine.rs`
  (`TcpStack::icmp_error`)), whether they arrive on its channel or Tailscale's direct receive ring, and the TUN driver
  hands it every ICMP message from the device but an echo request (`crates/tun/src/stack/driver/dispatch.rs`
  (`on_icmp`)). sing-tun reads an
  error by the packet's protocol number (`stack_go_engine.go:771-782`, `stack_go_dial.go:226-229`); Concord's IPv4 and
  IPv6 parsers take ICMP only under the family's own number and drop a mismatch (`crates/netstack/src/wire.rs`
  (`kind_of`)), so echo and errors read one classification.
  A Packet Too Big counts only for an established connection whose quoted sequence is still in flight
  (`stack_go_dial.go:298-309`, RFC 5927 §4.1); the MTU is first raised to 576 for IPv4 and 1280 for IPv6 (`:310-314`,
  RFC 8201 §4). A smaller MTU becomes the connection's for good and the payload drops to the smaller of the MSS and
  what the path leaves; segments longer than that which are neither SACKed nor already lost are marked lost, and an
  open connection enters recovery (`:315-345`). sing-tun returns when the MSS does not drop; Concord keeps the
  smaller MTU even then, since its data segments carry SACK blocks trimmed to the connection's MTU, where sing-tun's
  carry none (`stack_go_tcp_input.go:909-919`). Every retransmission, from loss detection, a Packet Too Big, a
  retransmission timeout or a tail probe, sends only what fits the path and the peer's window, counts only that part
  as retransmitted, and restarts the retransmission timer, as sing-tun's `transmitRetransmit` and `rearmRetransmit`
  do (`stack_go_tcp_ack.go:900-911`, `stack_go_tcp_input.go:1176-1192`; `crates/netstack/src/tcp/send.rs`
  (`Tcb::resend`)). New data and retransmissions alike take the sequence range the window allows, the FIN's one
  included, and carry the FIN only when that range holds it (`Tcb::sendable`). Only a segment actually sent restarts
  the retransmission timer. One owner decides the persist timer's start and end (`tcp/timers.rs`
  (`Tcb::update_persist`)): while the window is closed and a sequence number is in flight, data is unsent or a FIN is
  still to send, only the persist timer runs and its probes spend no retransmission budget; once nothing waits, or
  the window opens, it goes, and data in flight gets the retransmission timer back. An expired probe hands the next
  deadline back to the same owner, as sing-tun's `updatePersist` and `expirePersist` do
  (`stack_go_tcp_input.go:1195-1218`, `:1299-1311`). Destination Unreachable, Time Exceeded and Parameter
  Problem fail only a connection in SYN-SENT whose ISS they quote, with sing-tun's errno as an `io::ErrorKind` and
  EPROTO, which has none, as `Other` (`stack_go_dial.go:208-296`). sing-tun gives UDP errors only to a connected
  socket (`:217-222`); the tunnel stack's UDP ports are unconnected and get none.
  `a_packet_too_big_resends_the_upload_at_the_path_size`, `a_packet_too_big_keeps_sack_blocks_within_the_path`,
  `a_packet_too_big_tightens_the_path_when_the_peer_already_limits_the_mss`,
  `a_packet_too_big_lowers_no_further_than_the_minimum_mtu`,
  `a_packet_too_big_counts_only_for_data_in_flight_and_a_smaller_path`,
  `a_packet_too_big_resends_nothing_past_a_closed_window`, `a_retransmission_restarts_the_retransmission_timer`,
  `a_retransmission_leaves_a_fin_past_the_window_behind`,
  `a_closed_window_holds_back_new_data_and_the_fin_past_its_edge`, `a_peer_holding_its_window_shut_keeps_the_connection`,
  `a_tail_probe_past_the_window_leaves_the_retransmission_timer`,
  `a_window_that_reopens_gives_data_in_flight_its_timer_back`,
  `a_closed_window_that_acks_the_fin_starts_no_persist_probes`,
  `a_closed_window_that_acks_everything_in_flight_ends_the_persist_probes`,
  `an_unreachable_fails_only_the_connect_it_quotes`, `an_icmp_protocol_of_the_other_family_is_dropped`,
  `a_packet_too_big_through_the_direct_source_shrinks_the_tcp_segments`,
  `a_packet_too_big_from_the_host_resends_at_the_path_size` and
  `an_icmp_error_from_the_host_is_not_forwarded_as_an_echo` hold it.

- [language-neutral] **TUN IP fragment reassembly** follows sing-tun `611d83b7`: a repeated or overlapping fragment
  joins every range it touches and its bytes replace the earlier ones, and an entry that would need a ninth separate
  range is dropped (`stack_go_engine.go:969-1026`). A fragment with no payload takes its entry and gives its header, and adds no bytes
  (`:888-895`, `:907-913`, `:969-972`). sing-tun copies the bytes before it merges the range (`:989-990`);
  Concord merges first and copies once the merge has kept the entry, which a failed merge discards either way. A
  datagram is whole only when its ranges have merged into exactly `[0, total)` (`:994-996`). A timer expires
  entries even while input is idle (`:959-965,1058-1074`). Both families discard the entry when a fragment ends past
  65,535 bytes (`:973-976`). IPv4 uses the complete zero-offset header and checks total length at completion
  (`:883-895,1033-1043`); IPv6 uses the first header to arrive and stores the payload length (`:907-913,1044-1047`).
  Entries, ranges and age are rows under Tunables. IPv6 fragment length alignment is listed under Deliberate Differences.
  `repeats_and_overlaps_merge_and_the_later_bytes_win`, `one_range_past_the_bound_drops_the_entry`,
  `a_range_past_the_last_fragment_keeps_the_datagram_from_completing`,
  `an_empty_last_fragment_does_not_cut_the_datagram_short` and `an_empty_fragment_still_gives_its_header` hold
  it.

- [language-neutral] **Windows TUN route metric** follows sing-tun `611d83b7`: with `auto-route` both families'
  interface metric is 0 (`tun_windows.go:145-148`, `:164-167`) and so is every route's (`:205`, `:736`), since
  Windows ranks a route by the sum. Neither it nor mihomo adds a route for the fake-ip range. The device takes the
  range's first address with a /30 prefix (mihomo `3c0d10a5` `config/config.go:1688-1692`,
  `crates/engine/src/tun.rs` (`inet4_of`)), so the rest of the range goes by the default route
  (`tun_rules.go:135`), which the metrics give to the TUN. That needs `route-address` unset and the range not in
  `route-exclude-address`; a profile that leaves the range out of the TUN's routes sends it elsewhere, as in
  sing-tun (`:113-121`, `:144-159`). `windows_adds_every_route_with_metric_zero` holds the routes and
  `the_device_address_comes_from_the_fake_ip_range` the address.

- [language-neutral] **Windows TUN interface binding** follows sing-tun `611d83b7` `enforceInterfaceBinding`
  (`tun_bind_windows.go:35-89`), since tcpip.sys ignores `IP_UNICAST_IF` on an interface with forwarding or weak
  host send: before the routes go in (`tun_windows.go:192-205`) and on every interface change (`:194-196`), weak
  host send goes off on every interface but the TUN's in the families the TUN has routes of, writing that field
  alone (`tun_bind_windows.go:106-114`); forwarding on the default interface is warned about once for each
  interface and family and left on; closing turns weak host send back on where it was turned off
  (`:91-104`, `tun_windows.go:689-695`). sing-tun passes again when its monitor reports another default interface
  (`:201-203`). Concord has no such monitor on Windows, so each route change, which is what moves the default,
  wakes the same pass; changes that arrive during one are taken by a single next one. mihomo's sing-tun v0.4.29
  has none of this. `weak_host_send_goes_off_beside_the_tun_in_the_routed_families`,
  `forwarding_on_the_default_interface_is_warned_about_once_and_left_on`,
  `dropping_it_restores_what_it_turned_off_and_is_still_there` and
  `windows_enforces_interface_binding_in_the_routed_families_before_any_route` hold it.
  One thing follows the newer sing-tun `95b95fdbf4fc` `enforceInterfaceOptions`
  (`tun_interface_windows.go:46-70`) instead of the pin: on the same pass, a TUN whose default routes are disabled,
  or whose metric is automatic or not 0, gets them back, since a RAS connection that uses the remote network's
  default gateway changes them. Concord tells the TUN's rows by its interface index, where sing-tun compares the
  LUID. That revision no longer turns weak host send back on at close; Concord keeps the pin's restore.
  `the_tun_gets_its_default_route_back_whatever_was_changed` and
  `a_tun_that_refuses_its_default_route_is_reported_and_tried_again` hold it.

- [language-neutral] **TUN interface addresses** follow sing-tun `611d83b7`: every prefix of each family goes on the
  interface, one at a time on Linux and macOS (`tun_linux.go:181-194`, `tun_darwin.go:269`, `:305`) and as one list
  on Windows (`tun_windows.go:91`, `:112`). `every_prefix_is_on_the_interface_and_its_dns_address_hijacked` holds it on
  Linux.

- [language-neutral] **TUN directed broadcast** follows sing-tun `611d83b7`: use the last address of the first IPv4
  prefix, including /31 and /32, and drop traffic to that address (`stack.go:79-86`, `stack_go_engine.go:800-805`).
  With a /32, or a /31 whose last address is the interface's, that is the interface's own address, so traffic sent
  to it is dropped too.
  `broadcast_is_the_last_address_of_the_first_ipv4_prefix` and
  `the_broadcast_address_of_the_device_subnet_is_dropped` hold it.
  `a_directed_broadcast_fragment_does_not_enter_reassembly` holds the earlier rejection point.

- [language-neutral] **TUN DNS hijack timing** follows sing-box `v1.15.0-alpha.13`: each DNS/TCP message gets one
  read deadline, set before its length and shared with its body (`route/dns.go:28`, `protocol/dns/handle.go:22-35`).
  Resolving a hijacked query is bounded by the resolver's own budget (see TUN DNS hijack resolving budget under
  Deliberate Differences), not sing-box's `C.DNSTimeout` (`dns/client.go:83-84`, `:423-426`). UDP answers use one transmit-pool admission attempt
  after resolution (see TUN local reply admission under Deliberate Differences). UDP hijack sets no
  bound on how many queries are in flight (`route/dns.go:56-73`, `dns/router.go:1216-1238`).
  `a_message_whose_body_comes_late_closes_the_stream` holds the deadline; `a_timed_out_udp_query_gets_servfail` holds
  the budget around the resolver.

- [language-neutral] **A protocol server's UDP flows** are told apart by the connection that carries them, as mihomo
  gives each packet connection a fresh SNAT key (`listener/sing/sing.go:158`, `:202`): the UDP streams one gun
  connection multiplexes share its peer address but not their NAT, and an AEAD-2022 session keeps its flows when the
  client's address changes. `a_flow_named_by_its_connection_follows_the_client_and_no_other_connection` holds it.

- [language-neutral] **A default listener URL** (`ss-config`, `vmess-config`) is read as Go's `url.Parse` reads it
  through mihomo's `mhurl` (`listener/shadowsocks/utils.go:51-63`): the user and secret are percent-decoded and a
  malformed escape fails the URL. The listener it opens is apart from `listeners`, as mihomo opens it from its own
  key, so a listener named `DEFAULT-SHADOWSOCKS` or `DEFAULT-VMESS` runs beside it.
  `a_default_listener_url_is_percent_decoded` and `a_listener_named_like_a_default_one_is_its_own` hold it. A
  URL that cannot be read is warned about without it, since the secret precedes the address; the same goes for a
  `hysteria2` `masquerade` URL, which mihomo quotes (`listener/sing_hysteria2/server.go:121-125`).
  `a_listener_left_unread_is_still_declared` and
  `a_hysteria2_masquerade_takes_a_file_path_or_an_http_url_and_nothing_else` hold it.

- [language-neutral] **A Trojan server request** reads the two bytes after the key and after the address without
  checking that they are CRLF, as mihomo does (`listener/trojan/server.go:285-289`, `:319-322`).

- [language-neutral] **gun servers' HTTP/2 connections** follow Go's HTTP/2 server under mihomo's `http.Server`: the
  client's first frame after the preface must be SETTINGS, within 2 s (`net/http/internal/http2/server.go:59`,
  `:1442-1446`, Go 1.27.3); a connection advertises 250 concurrent streams (`:61`); it goes away 30 s after its last
  stream closed, the `IdleTimeout` mihomo sets (`listener/sing_vmess/server.go:96`, `listener/sing_vless/server.go:86`,
  `listener/trojan/server.go:82`; Go runs it from the last stream's close, `server.go:804-806`, `:1590-1595`), and
  lingers 1 s after its GOAWAY (`:1345`). `a_client_that_sends_only_the_preface_is_closed` and
  `an_http2_connection_closes_once_no_stream_has_been_open_for_the_idle_timeout` hold it. Its receive windows
  are the server defaults of metacubex/http `v0.1.8`, which mihomo's servers import
  (`listener/sing_vmess/server.go:27`, `transport/gun/server.go:14`): 1 MiB per stream and per connection
  (`http2/config.go:104`, `:109`), not the client's larger ones.

- [language-neutral] **A tunnel listed twice** runs once, as mihomo keys its tunnel listeners by address, target and
  proxy and creates only the keys it lacks (`listener/listener.go:572-613`). Concord drops any listener whose id
  repeats one before it, a tunnel's id being all it is. `a_listener_listed_twice_runs_once_and_its_port_is_still_released`
  holds it.

- [language-neutral] **Proxy group/provider name collisions** follow mihomo `v1.19.33` (`3f27ef39`)
  `adapter/outboundgroup/parser.go:155-163`: reject a provider with the group's name only when the group's
  `proxies` list is nonempty; a provider-only group may share a provider's name.

- [language-neutral] **DoH connection concurrency** follows mihomo `v1.19.33`
  `dns/doh.go:388-397`: its HTTP transport leaves `MaxConnsPerHost` unset. The pinned
  metacubex/http `v0.1.8` starts an independent dial whenever no idle connection is available
  (`transport.go:1539-1542`, `:1587-1625`); the idle HTTP/1 limit of two is not an active connection
  limit (`:209-219`). Concord likewise lets cold queries dial concurrently, including before TLS
  has selected HTTP/1 or HTTP/2. Established HTTP/2 senders remain shared; simultaneous HTTP/2
  handshakes keep the first live cached sender and drop redundant ones, as metacubex/http does
  in `h2_bundle.go:882-911`. The independent-dial and established-sender behaviours are held by
  `concurrent_http1_queries_keep_independent_senders` and
  `concurrent_queries_reuse_an_established_http2_connection` in the DNS tests.

- [runtime-bound] **QUIC receive scratch** follows the polling lifetime. mihomo Alpha `3c0d10a5` pins
  metacubex/quic-go `2548683b76f4`, whose `buffer_pool.go:33-95` returns packet buffers to `sync.Pool` and
  `sys_conn_oob.go:161-178` borrows buffers for a receive batch. Quinn already copies received bytes into owned
  packets before dispatch. Concord leases the unchanged full batch/GRO scratch from one cache per polling OS
  thread; endpoints retain only the required length. Rust's deterministic drop returns it on every poll exit,
  without Go's garbage-collector-dependent pool lifetime or per-endpoint closing-period storage.

- [language-neutral] **TCP JLS authentication** follows mihomo Alpha `3c0d10a5`
  `transport/jls/utls.go:243-334`: AES-256-GCM authenticates each full TLS 1.3 Hello with its
  32-byte random zeroed, using SHA-256(password || Hello) as key and SHA-256(username || Hello)
  as the 32-byte nonce. The seed is 16 random bytes. Session tickets are disabled; the
  authenticated server still proves possession of its certificate key. Unauthenticated fallback
  validates the ordinary chain and hostname regardless of the node's skip-cert-verify, then sends
  one HTTP request synchronously for an explicit fingerprint (`transport/jls/utls.go:44-115,120-158,169-208`). Its padding
  cookie contains 30 through 61 zeroes, without the REALITY spider's delayed lifetime. Native
  JLS sends no HTTP fallback (`transport/jls/jls.go:102-117`). Its Hello matches the AES-capable
  jls-tls `67adc0e2f796` defaults (`handshake_client.go:58-151`, `handshake_messages.go:104-309`),
  including the TLS 1.2 offer, signature-algorithms-cert and hybrid/P-curve group ordering.
  TCP fallback retains the JLS bit-rate pacer (`transport/jls/jls.go:213-244,325-335`).
- [language-neutral] **XHTTP over HTTP/3** uses the same request factory, packet ordering, streaming modes
  and XMUX policy as HTTP/1.1 and HTTP/2. Like mihomo Alpha `3c0d10a5`
  `transport/xhttp/client.go:27,30,158-176`, an ALPN list containing only `h3` selects QUIC, forbids
  server-initiated bidirectional streams, keeps an idle connection for 300 seconds and sends keepalives
  every 10 seconds unless overridden or disabled, capped at half the local idle timeout.
  quic-go uses half the negotiated timeout (`connection.go:2432-2436`); Quinn has no public
  negotiated-timeout getter or keepalive setter, so shorter peer timeouts remain a compatibility limit. TLS is mandatory; additional security modes are
  rejected (`adapter/outbound/vless.go:676-708`). `download-settings` selects its own HTTP version
  and connection settings (`adapter/outbound/vless.go:867-903`).
- [language-neutral] **HTTP/3 body reads** copy every DATA chunk already received until the caller's buffer is
  full and return what they have once the stream is pending, for MASQUE's CONNECT body and XHTTP's HTTP/3
  responses (`crates/transport/src/h3io.rs`, `H3Reader`). quic-go `v0.61.1-0.20260727080200` (mihomo `v1.19.33`'s
  pin) copies every queued STREAM frame into the buffer under one stream lock (`receive_stream.go:113-123`,
  `:173-226`), up to the end of the current DATA frame (`http3/stream.go:73-112`).

- [language-neutral] **OpenVPN control and data constants** follow mihomo `3f27ef39`
  (`crates/proxy/src/openvpn/`): the reliable layer takes 12 messages ahead (`transport/openvpn/control.go:379`),
  keeps 8 ACKs and sends at most 4 on a message and on a dedicated ACK without a wrapper, 8 with one
  (`control.go:373`, `:383-395`), resends unacknowledged messages every 1 s over UDP (`client.go:24`) and cuts TLS
  output into 1100-byte messages (`control.go:977`). The control replay window is 64 packets with 15 s of time
  backtrack (`control.go:81-82`); the data replay window is 64 (`data.go` (`acceptPacketID`)) and sending stops at
  packet id 0xFF000000 (`data.go:358`). A rekey must finish within 30 s (`client.go:28`), the old key is kept for
  3600 s (`client.go:32`) and sending moves to the new key once the server uses it or after 60 s
  (`client.go:555`); a bare AUTH_PENDING waits 60 s and an announced timeout at most 30 min (`client.go:555-556`,
  `:1574-1601`). Control packets wait in a 64-packet queue behind the data path (`mux.go:44`), TLS plaintext in
  1 MiB (`client.go:1176`), and the IP stack's MTU is 1500 unless `mtu` sets it (`adapter/outbound/openvpn.go:333-336`).
  Concord's own choices sit on top: ACKs ride on the next TLS message, as in OpenVPN 2.6, where mihomo sends a
  dedicated ACK first; the `ping` and `ping-restart` checks wake when one is due, not on a ticker
  (`adapter/outbound/openvpn.go:454-500`).
- [language-neutral] **MASQUE transport and identity defaults** follow mihomo's MTU 1280, QUIC
  initial packet 1242, keepalive 30 s and 20-byte CID (`adapter/outbound/masque.go:208-219`, `:267-275`).
  The certificate lasts one day with serial zero (`transport/masque/masque.go:96-100`). BBR CWND defaults
  to 32 (`transport/tuic/common/congestion.go:17-18`); Cubic/Reno and BBR v2 count the actual initial packet
  size (`transport/tuic/congestion/cubic_sender.go:62-71`, `congestion_v2/bbr_sender.go:303-308`), while
  legacy BBR v1 counts InitialMaxDatagramSize (`transport/tuic/common/congestion.go:33-49`). H2 caps the
  response header list at 10 MiB (`metacubex/http` 0.1.8 `h2_bundle.go:7513-7522`). Empty User-Agent is
  omitted on both IP transports; L4 sends quic-go HTTP/3's default agent and gzip advertisement
  (`quic-go` `http3/request_writer.go:174-208`, `http3/client.go:32`); H2 also advertises gzip by default
  (`metacubex/http` 0.1.8 `internal/httpcommon/httpcommon.go:417-433`). H3 sends only the 10 MiB field limit
  and, for IP, the two datagram settings, without grease or disabled extensions (`quic-go`
  `http3/client.go:33`, `http3/frames.go:263-296`).
  QUIC advertises max_datagram_frame_size 16383 (`quic-go` `internal/wire/datagram_frame.go:14`).

- [language-neutral] **Gun HTTP/2 receive limits** are Go's HTTP/2 client defaults, which both references run for gun:
  mihomo `3f27ef39` through `metacubex/http` 0.1.8 (`h2_bundle.go:7358`, `:7363`, `:3555`), sing-box
  `transport/v2raygrpclite` through `x/net/http2`. A 4 MiB stream window, 1 GiB of connection credit on top of the
  initial 65535 bytes, 1 MiB maximum frame payload and a 10 MiB header list. Gun reserves 16 bytes of writer headroom
  like `GunConn.FrontHeadroom`. The owned path prepends its gRPC and protobuf header and hands the storage to h2; h2's
  codec and TLS can still copy.

- [language-neutral] **Pooled HTTP/2 client stream limits** follow Go's non-strict HTTP/2 pool, which mihomo `v1.19.33`
  (`3f27ef39`) runs through `metacubex/http` `v0.1.8` (`h2_bundle.go:784-815`, `:7370-7374`, `:8116`, `:8348-8380`,
  `:10238-10244`, `transport.go:713-716`) and `sing-mux` `v0.3.12` (`h2mux.go:20`, `:260-262`, `client.go:172-175`,
  `golang.org/x/net` `v0.35.0` `http2/transport.go:55-59`): each pooled client (`gun`, `xhttp` reuse, `singmux::h2mux`)
  initializes `SETTINGS_MAX_CONCURRENT_STREAMS` to 100 until the peer's initial SETTINGS arrives, defaults an
  unadvertised peer limit (`usize::MAX` in h2) to 1000, reserves HTTP/2 stream slots on each connection under the pool
  lock, treats any connection without enough remaining slots under its peer limit as full, and opens another connection
  without queueing even when `max-connections` is set. For `xhttp` reuse, each Concord entry holds one HTTP/2
  connection where mihomo's entry wraps a growable `http.Transport` (`transport/xhttp/client.go:210-228`), so split
  modes (`packet-up`, `stream-up`) without `download-settings` reserve 2 streams at lease time so later uploads on that
  connection cannot stall behind other leases' downloads. Dropping mihomo's forced `maxConnections = 1` for all-zero
  `grpc-opts` (`transport/gun/gun.go:398-401`) is equivalent in TCP connection count because each Go `gun.Transport`
  wraps a growable non-strict `http.Transport` pool, whereas each Concord `ClientSlot` is one HTTP/2 connection. Like
  Go (`h2_bundle.go:7993-8022`), streams opened concurrently before the server's first SETTINGS arrives are bounded by
  the initial 100 and are not retried if a lower-limit server rejects them in the first RTT; streams whose request is
  sent after a lower SETTINGS arrives wait as pending opens instead of failing over (`h2_bundle.go:9069-9091`). Concord
  picks the least-loaded connection with capacity where Go picks the first available (`h2_bundle.go:797-806`), opening
  the same connection count at peak. Dead or poisoned connections are evicted from the pool before selection.

- [runtime-bound] **HTTP/2 client outbound writes** follow Go's synchronous flow-control-and-socket-coupled model as
  closely as Rust's `AsyncWrite` contract allows. mihomo `v1.19.33` (`3f27ef39`) connects `gun`
  (`transport/gun/gun.go:339`, `:348`, `:368`, `:146`, `:170`) and VMess HTTP/2
  (`transport/vmess/h2.go:30`, `:49`, `:56`, `:83`, `:89`), sing-box `v1.15.0-alpha.13` connects `v2raygrpclite`
  (`transport/v2raygrpclite/client.go:86`, `:90`, `:119`), and `metacubex/sing-mux` `v0.3.12` connects `h2mux`
  (`h2mux.go:201`, `:204`, `:221`) through an unbuffered `io.Pipe`. In `metacubex/http` `v0.1.8`
  (`h2_bundle.go:9137-9154`, `:9179-9268`, `:9315-9350`), `writeRequestBody` has no background writer goroutine or
  in-memory send queue: `frameScratchBufferLen` takes `min(peer maxFrameSize, 512 KiB)`, `awaitFlowControl` grants at
  most `min(len(remain), cc.maxFrameSize, cs.flow.available())`, and the caller acquires `cc.wmu`, writes one DATA frame
  (`cc.fr.WriteData`) and blocks until `cc.bw.Flush` completes. Concord splits client transports via
  `BoxStream::into_split()` into `h2::client::Builder::handshake_split` (`crates/transport/src/h2io.rs`, shared by
  `gun`, `h2_transport`, `xhttp`, `singmux::h2mux`, `masque` and `naive`): the connection task exclusively reads
  `FramedRead<R>`, while `H2Writer` writes at most one DATA frame bounded by
  `min(len, peer_max_frame_size, stream_window, conn_window)` directly into the shared `FramedWrite<W>`, attempts an
  inline flush, and returns `Ready(n)` once the frame is accepted into the sink (leaving at most one frame in-flight on
  `WouldBlock` for `SplitConnection` or the next write, flush or shutdown to drain first). Returning `Ready(n)` on
  buffer acceptance is required by Rust's `AsyncWrite::poll_write` contract (a caller that sees `Pending` may cancel or
  replace its buffer on the next poll), and removes cross-stream `Reserved` FIFO handoff in favor of sink-owned flush
  drain that wakes queued write waiters when the sink becomes idle (`vendor/h2/src/proto/direct_writer.rs`). Contracts:
  `h2io::tests::direct_write::maturity::async_write_replace_buffer_after_pending_and_empty_write_in_flight`,
  `abandoned_pending_write_does_not_stall_control_sibling_or_closing`, and
  `abandoned_queued_write_waiter_does_not_stall_following_sibling_when_conn_idle`.

- [runtime-bound] **Framed transport scalar writes** share `Outgoing` (`crates/transport/src/outgoing.rs`) across
  WebSocket (`crates/transport/src/ws/frame.rs`), gun (`crates/transport/src/gun/frame.rs`), sing-mux
  (`crates/transport/src/singmux/padding.rs`, `crates/transport/src/singmux/wire.rs`), ShadowTLS
  (`crates/transport/src/shadowtls/conn.rs`), v2ray-plugin (`crates/transport/src/v2ray_plugin.rs`), simple-obfs
  (`crates/transport/src/simple_obfs.rs`), HTTP obfs (`crates/transport/src/http_obfs.rs`), and HTTP/1.1 chunked XHTTP
  (`crates/transport/src/xhttp/h1.rs`). mihomo `v1.19.33` (`3f27ef39`) `transport/vmess/websocket.go:106-112`,
  `transport/gun/gun.go:134-157` and sing-box `v1.15.0-alpha.13` (`824dbcf`) `transport/v2raywebsocket/conn.go:100-107`,
  `transport/v2raygrpclite/conn.go:104-120` complete one framed `Write` synchronously in a single call and return
  `len(b)`. In Tokio 1.54.1 (`vendor/tokio/src/io/async_write.rs:17-28`, `:40-56`), `AsyncWrite::poll_write` returning
  `Pending` promises zero bytes of the caller's slice were consumed, so a cancelled future may be followed by a
  different or shorter buffer. `Outgoing::poll_write_record` therefore drains any previously accepted record before
  reading `data` (returning `Pending` without touching `data` while draining), encodes at most one record into its
  internal buffer, opportunistically starts draining it, and returns `Ready(Ok(take))` once accepted; if the
  opportunistic drain fails after commit, the buffer is cleared and the error is deferred to the next poll before
  closing terminally. Callers switching from writing to reading flush before waiting for a peer response
  (`crates/common/src/stream.rs`).

- [language-neutral] **WebSocket control-frame backpressure and error handling** (`crates/transport/src/ws/frame.rs`)
  follow mihomo `v1.19.33` (`3f27ef39`) `transport/vmess/websocket.go:84-93`, `:512-524` and sing-box
  `v1.15.0-alpha.13` (`824dbcf`) `transport/v2raywebsocket/conn.go:31-38`, `:54-65`, `:83-89`: both handle control
  frames synchronously inside `Read`, so at most one control reply is in flight at a time and Pong write errors end the
  read rather than being treated as drained. Concord tracks control sends in a single `WriteSide` state machine with
  depth-1 read-reply backpressure, flushes each control frame on the inner stream, keeps local Close separate from a
  queued Pong, and propagates Pong and local Close errors without marking the reply drained; only a peer-gone error on
  the peer-initiated Close echo after `Read::Eof` keeps clean EOF, matching sing-box closing TCP immediately after
  writing its Close frame (`transport/v2raywebsocket/conn.go:62-63`). Frame unmasking tracks the mod-4 mask phase in a
  `u8` (`mask_phase`), matching gobwas/ws's 64-bit frame length and mod-4 mask indexing without offset overflow.

- [language-neutral] **Canceled HTTP/2 requests** follow the Go client mihomo pins, `processHeaders` and `processData`
  (`metacubex/http` 0.1.8 `h2_bundle.go:9637`, `:9965`): response HEADERS and DATA for forgotten local streams are
  ignored, with connection flow control refunded for DATA. The codec still updates HPACK state. Bounded reset history
  and protocol-error limits remain in force; ignored non-final DATA keeps the framing guard without buffering its
  payload.

- [runtime-bound] **Linux attached-socket writes**: sing-tun `611d83b7`, `stack_go_socket_unix.go` uses `MSG_DONTWAIT |
  MSG_NOSIGNAL`; `stack_go_splice.go::spliceFlushUpload` attempts I/O before waiting and arms writable interest only
  after blocking. A socket newly registered on a TUN queue's Tokio reactor has no cached readiness yet. Concord makes
  the same nonblocking attempt, then clears cached readiness through the owning reactor and parks after WouldBlock. Only
  the Tokio fallback needs a second attempt through its readiness API; the private owner clears on the first attempt.

- [runtime-bound] **DIRECT UDP on a TUN queue with its own poller** (a Linux queue, an Android `VpnService`
  descriptor): sing-tun `611d83b7` registers a spliced UDP flow's socket in
  its engine's own epoll for reads only (`stack_go_splice.go:617`, `stack_go_io_linux.go:227-229`), sends a round's
  datagrams once and counts what a full socket refuses as sent (`stack_go_splice.go::flushPacketUploads`). A DIRECT
  session whose replies the driver adopted does the same on its queue's poller: the socket is watched for reads only,
  a send goes straight to the descriptor, and what a full socket does not take is dropped and counted. A session
  nobody adopted, and every device without a queue poller, stays on Tokio's reactor. The macOS utun driver has no
  poller but adopts DIRECT sessions too, taking their replies with `recvmsg_x` as sing-tun `95b95fdbf4fc` does
  (`stack_go_socket_darwin.go:93-121`), while sing-tun also registers the socket in its engine's kqueue
  (`stack_go_poller_darwin.go:113-136`). On macOS it adopts a SOCKS5 node's own relay socket the same way and takes
  each reply's header off where it was received, as sing-tun does for a connection with a `PacketOffload`
  (`stack_go_splice.go:560`, `:888-889`; sing `de294b3b5cc2` `protocol/socks/packet_offload.go`). Shadowsocks and SSR,
  whose replies have to be decrypted, keep a receiving task per session. A reply whose header does not parse is
  dropped alone, where sing-tun closes the flow (`stack_go_splice.go:890-892`). mihomo `3c0d10a5` reads a SOCKS5
  reply with one `ReadFrom` and decodes it in the same call (`adapter/outbound/socks5.go:234-252`); it does no batch receive.

- [language-neutral] **Relay copy buffers** use a pooled 32 KiB fallback, MTU sizing and writer front/rear headroom,
  with the owner returned after the write. mihomo `common/pool/buffer_standard.go` and sing
  `common/buf/buffer_standard.go` both choose 32 KiB; sing `common/network/thread.go::CalculateMTU` combines
  reader/writer MTU and reader overhead. A frame-aware reader can allocate after decoding its length and transfer the
  authenticated owner, as `sing-shadowsocks2/internal/shadowio/reader.go::readBuffer` and `WaitReadBuffer` do. Protocol
  implementations retain their framing and authentication state; scalar AsyncRead remains the default capability
  fallback.
- [runtime-bound] **Vectored TCP signal handling** on Linux/Android uses socket2's
  `send_vectored_with_flags(MSG_NOSIGNAL)`. Rust 1.100's scalar TCP write supplies the same flag
  (`library/std/src/sys/net/connection/socket/mod.rs:446`); its vectored path delegates to `writev` through
  `socket/unix.rs:376-377` and `sys/fd/unix.rs`. Per-call suppression preserves the scalar error behaviour without
  depending on the embedding host's signal disposition.

- [language-neutral] **AnyTLS writes** reserve one FIFO frame slot and accept up to 65535 payload bytes at a time.
  A relay buffer with 7 bytes of headroom is framed in place, as in sing-anytls `580984e4`,
  `stream.go:313-324`. Its `session.go:446-487,582-590` writes from the caller under the session's write lock, and
  `session.go:494-515` opens a stream (`CMD_SYN` and its destination `CMD_PSH`) under one acquisition of that lock.
  mihomo `3f27ef39`, `transport/anytls/session/session.go:381-393,445-447,518`, likewise keeps a write contiguous
  with respect to other streams and control frames. Concord opens a stream (`CMD_SYN`, unbuffering on the first stream,
  and the destination frame) in one slot of the write queue, keeping the writer in the session task for the first
  payload and the first write following a reply. Once padding has stopped, `CMD_SYN` and the destination frame are
  written in one vectored write; while padding is active they keep their separate padded records. Consecutive relay
  writes on the same stream can borrow the idle, unpadded writer with their slot reserved. The task takes any
  unwritten tail or pending flush in that slot and resumes sole ownership for individual requests, copied frames and
  control frames.
  A stream's wait for the slot lasts across polls and is served in arrival order. A write that returned `Pending`
  and was then abandoned, on a stream that stays open and is not written again, is still given the slot when it
  frees: other streams' writes wait behind it, and a FIN or control reply queued there ends the session at its
  five-second deadline. Both references hold the write turn only while a call is running, so neither has this.
  Concord accepts it: reaching it takes a caller that drops a pending write and keeps the stream, and a wait that
  holds nothing between polls would need its own wake list and would not keep the arrival order.

- [runtime-bound] **AnyTLS reads** happen in the session's receive loop in both references, which hand each data
  frame to its stream: mihomo `3f27ef39` through a synchronous pipe
  (`transport/anytls/session/session.go:190-200`, `transport/anytls/pipe/io_pipe.go:209-210`), sing-anytls
  `580984e4` through a one-buffer read signal (`session.go:276-296`, `stream.go:59-84`), where remote EOF and errors
  are recorded without waiting for the pending read buffer (`stream.go:115-126`). Concord's per-stream channel holds
  one data frame and closes without blocking on `CMD_FIN` or a remote refusal. A goroutine handoff per frame
  is cheap; a Tokio task handoff per frame costs a wake, often a reactor wake on another worker. Concord's session
  task lends its resumable read half, with the next frame, to a stream that is the session's only stream and takes
  data frames without writing in between; the stream then reads its own frames in its task. Any other stream's frame
  or a control frame, a write followed by a read, the stream's end and the session's close return it to the session
  task. The frames on the wire and their order are unchanged.

- [language-neutral] **Shadowsocks** AEAD chunk 0x3FFF (`sing-shadowsocks2/shadowaead/protocol.go`); request header
  leaves with the first payload. **ShadowsocksR** auth_aes128 frame threshold `32 KiB − overhead` and random pad below
  1024 (`transport/ssr/protocol/auth_aes128_sha1.go`). **Snell** chunk 0x3FFF (`transport/snell/snell.go:26`).
- [language-neutral] **Shadowsocks write ownership** follows sing-shadowsocks2's `Writer.WriteBuffer`
  (`internal/shadowio/writer.go:76`): an established classic AEAD frame or normal AEAD-2022 record keeps its payload
  allocation through length and body sealing. The original cipher owns nonce progression; the client retains at most one
  pending ciphertext owner and drains it before accepting another write, flushing or closing. Readers, startup bytes and
  scalar fallbacks keep their existing implementation.
- [language-neutral] **VMess** chunk 15000 and padding up to 64 from sing-vmess, which mihomo's client uses
  (`sing-vmess/protocol.go`); header coalesced with the first chunk. **VLESS Vision** padding header 21, buffer limit
  8192 − 21 (`transport/vless/vision/padding.go`). **Trojan** UDP packet 8192 (`transport/trojan/trojan.go:19`).
- [language-neutral] **smux** frame 32 KiB, receive buffer 4 MiB; **sing-mux** 16 padded first frames, 5 s TCP timeout,
  minimum 8 streams (`padding.go:16`, `client.go:66-69`), h2mux idle 30 s; **yamux** message 64 KiB including header,
  keepalive 30 s.
- [language-neutral] **h2mux** client SETTINGS: maximum frame 32 KiB, sing-mux's `MaxReadFrameSize: buf.BufferSize`
  (`h2mux.go:184`; sing `common/buf/buffer_standard.go:6`), and the Go HTTP/2 client's windows, 4 MiB per stream and 1
  GiB on top of the initial 65535 per connection (x/net `v0.35.0` `http2/transport.go:43,48`, `config.go:103,108`). The
  server cuts every DATA frame at the advertised maximum (`http2/writesched.go:120-121`) and sing-shadowsocks2 writes
  each 16383-byte chunk separately (`internal/shadowio/writer.go:47-66`), so a 16 KiB frame costs the server two writes,
  one of them 10 bytes. Concord keeps h2's window-update threshold (half the window) rather than x/net's 4 KiB: it sends
  the server fewer frames.
- [language-neutral] **QUIC BBR delivery-rate sampling, pacing and `standard` profile** follow mihomo `3c0d10a5`
  (`transport/tuic/congestion_v2/bandwidth_sampler.go`, `bbr_sender.go:26,42,48,51,53,57,139-147,325,420-429,516-545,606-653,723-739,759-761,782-786,882-897,922-951`,
  `windowed_filter.go:102-149`, `pacer.go:12,53-58`) and sing-quic `7e0a5869a5f4`
  (`congestion_meta2/bandwidth_sampler.go`, `bbr_sender.go:25,123-131,433-449,610-657,880-895,920-949`,
  `windowed_filter.go:104-151`): per-packet delivery records (`vendor/quinn-proto/src/congestion/bbr/sampler.rs`),
  three-choice windowed max filter aged by value (`vendor/quinn-proto/src/congestion/bbr/min_max.rs`), a
  20,000-packet window cap, `standard` defaults with 2.0 Startup/Drain window gain (`K_DERIVED_HIGH_CWNDGAIN`),
  `drain_to_target = false`, and `startup_ack_aggregation = false`, and explicit pacing from the first packet with
  a 65,536 B/s floor, 1 ms minimum pacing delay, 100 ms unmeasured-RTT fallback, 10-packet minimum burst, and 4 ms
  burst (`crates/quic/tests/quinn_bbr.rs`, `crates/quic/tests/bbr_startup.rs`).
- [language-neutral] **Brutal** uses independent rate/ACK-ratio pacing: Hysteria's window is 1.5 times the
  bandwidth-delay product, using the greater of latest and smoothed RTT; Hysteria2 and ShadowQUIC use twice the
  smoothed-RTT product (mihomo `transport/hysteria/congestion/brutal.go:64-70`, pinned sing-quic
  `hysteria2/congestion/brutal.go:18`, mihomo `transport/tuic/congestion_v2/brutal.go:14-15`). Their burst budgets are
  at least ten packets and respectively 2/4/4 ms of bandwidth in the references (Concord uses 4 ms for Hysteria as
  well; see Deliberate Differences, "Hysteria, Hysteria2 and ShadowQUIC Brutal deficit batching"), with a 1 ms scheduled
  minimum pacing delay. Loss uses actual packet counts in five one-second slots, at least 50 samples and an
  ACK-ratio floor of 0.8. Unknown RTT starts at 10240 bytes. H1/H2's fallback packet size is 1252; ShadowQUIC's
  is the pinned quic-go's `InitialPacketSize`, 1280. Actual wire bytes, including ACK-only packets, consume the
  independent rate budget (replaying Quinn's discovered path MTU at controller switch is a Quinn-specific
  deliberate difference noted in Deliberate Differences, `.agents/reference-choices/deliberate/quic.md`).
- [language-neutral] **Hysteria** stream/connection receive-window ceilings 15/64 MiB (see "QUIC receive-window
  auto-tuning" under Deviations To Resolve in `.agents/reference-choices.md`), keepalive 10 s, hop interval 10 s (`adapter/outbound/hysteria.go:35-40`, `:188`). **Hysteria2**
  windows 8/20 MiB, idle 30 s, keepalive 10 s, UDP MTU 1197, hop interval 30 s, minimum 5 s
  (`sing-quic/hysteria2/protocol.go:8-11`, `adapter/outbound/hysteria2.go`). **TUIC** receive-window ceilings 15/64 MiB,
  heartbeat 10 s, request timeout 8 s, UDP packet 1252, datagram frame 1400, CWND 32 (`adapter/outbound/tuic.go:157-171`,
  `transport/tuic`). **ShadowQUIC** datagram frame 1400, 1024 streams, CWND 32, Brutal negotiation 10 s.
- [language-neutral] **mieru** MTU 1400, window 16–4096, send queue 1024, ACK delay 1 ms, retransmission check 10 ms,
  back-off 1.5 up to 10 s, heartbeat 5 s with 1 s jitter, initial RTO 2 s, stream padding at most 255
  (`mieru/v3/pkg/protocol/session.go:51-54`, `:82`, `pkg/congestion/rtt.go`).
- [language-neutral] **Tunnel and sockets** follow mihomo: dial timeout 5 s (`component/dialer/dialer.go:22`), TCP
  keepalive 15 s. UDP idle follows sing-box instead of mihomo's 60 s (`tunnel/tunnel.go:63`): 10 s for DNS, NTP and
  STUN, 30 s for QUIC and DTLS, 5 min otherwise (`constant/timeout.go:12,22-35`), as in `tunables/tunnel.md`.
  **WireGuard** MTU 1408 (`adapter/outbound/wireguard.go`). **TUN** MTU 9000 (`listener/sing_tun/server.go`).

- [language-neutral] **Hysteria, Hysteria2 and ShadowQUIC Brutal admission** make each reference's check under Quinn's
  API. mihomo's Hysteria admits a packet while the bytes in flight are strictly less than the window
  (`transport/hysteria/congestion/brutal.go:60-62`, `CanSend`), while sing-quic's Hysteria2 and mihomo's ShadowQUIC
  admit while bytes in flight are at most the window (`hysteria2/congestion/brutal.go:69-71`,
  `transport/tuic/congestion_v2/brutal.go:60-62`, `CanSend`); Quinn reserves the next datagram before it sends, so the
  controller reports the reference window plus one current MTU for Hysteria and plus one byte more for Hysteria2 and
  ShadowQUIC, including the unknown-RTT fallback (`:73-76`, `:64-71`), and admits exactly what each reference admits.
  All three pacers use the independent rate and burst supplied through the opt-in metrics API (`vendor/PATCHES.md`);
  substituting the reference window factors into Quinn's default 1.25-window/RTT pacer would overrun the configured
  rate.

- [language-neutral] **ShadowQUIC stream open** does not retry on a new QUIC connection when opening a stream fails,
  matching mihomo `v1.19.33` (`transport/shadowquic/client.go:97-109`, `:118-126`): both sides already check that the
  cached connection is not closed before reusing it (mihomo `client.go:46`, `state.go:70-77`; Concord `SqConn::alive`,
  `crates/quic/src/shared.rs:41-43`), and `DialContext` and `ListenPacket` each obtain the shared connection once and
  return any `OpenStreamSync` error directly, leaving the next dial to establish a replacement.
  `proxy::shadowquic::tests::stream_open_failure_does_not_retry_on_a_new_connection` holds it.

- [language-neutral] **QUIC client connection IDs** have zero length on the proxy's dedicated single-use client
  endpoints (`crates/proxy/src/quic.rs`, `client_endpoint_config`). sing-box's quic-go `v0.61.0-sing-box-mod.12` makes
  `Dial` transports single-use (`client.go:145-148`) and keeps their zero default CID length (`transport.go:395-404`).
  mihomo `v1.19.33` uses the same model (`adapter/outbound/hysteria2.go:224-229`, `transport/tuic/common/dial.go:37-42`,
  quic-go `2548683b76f4` `transport.go:247`, `:410-415`). Each proxy endpoint owns one outgoing connection, including
  address-race attempts on separate sockets; MASQUE keeps its explicit 20-byte CID through `connect_endpoint`. Quinn
  routes zero-CID replies by remote address (`vendor/quinn-proto/src/endpoint.rs:1110-1116`), and port hopping already
  restores the logical base port in `crates/quic/src/socket.rs` (`WrappedSocket::poll_recv`) before that lookup.

- [language-neutral] **Interface lookups for auto-detect** answer from one reading of the interfaces and the default
  route, read again only after a change. sing-box `824dbcf` binds a dial through `AutoDetectInterfaceFunc`
  (`route/network.go:342-366`): the destination is looked up in the cached `DefaultInterfaceFinder` (sing `03a6cce6`,
  `common/control/bind_finder_default.go:113-131`), else the monitor's default interface is taken (sing-tun
  `611d83b7`, `monitor_shared.go:115`); the table is read again by the monitor's callback (sing-tun
  `monitor_shared.go:74-93`; sing-box's own refresh is `route/network.go:267-270`), and the monitor watches the
  netlink link, address and route groups (`monitor_linux.go:18-22`), a route socket on macOS (`monitor_darwin.go:66`)
  and route and interface change callbacks on Windows (`monitor_windows.go:40-46`). Concord's `netinfo::Cache` drops
  its `Tables` on those netlink groups, on the same route socket's link, address and network route messages, on the
  same two Windows callbacks and the unicast address callback (`crates/platform/src/netinfo/watch.rs`), on
  `set_excluded_interfaces` and on the host's network change, and reads them again after 20 s at most, mihomo's bound
  for its interface table (`component/iface/iface.go:35`). sing-tun re-reads one second after the last change
  (`monitor_shared.go:74-93`); Concord reads at the next lookup after it. The route socket's host routes, the
  neighbour entries ARP and NDP add and remove, do not drop the `Tables`, which leave them out; sing-tun's re-read on
  them only compares the default interface again. `is_local_ip` and a configured `interface-name` answer from the same
  reading. The watch only drops the `Tables`: sing-box also resets the network once its default interface changes
  (`route/network.go:587-596`), and Concord leaves that reset to the host's network change (`network.update`).

- [runtime-bound] **Runtime worker threads** are one per CPU the process may use, on every platform: Tokio's
  default (`tokio-1.54.1/src/loom/std/mod.rs:99`, `available_parallelism`) and what Go gives mihomo and sing-box
  at start (Go 1.27.3 `runtime/proc.go:947`, `defaultGOMAXPROCS(numCPUStartup)`: the affinity mask, `os_linux.go:101`,
  within the cgroup CPU quota, `cgroup_linux.go:85`). Neither reference caps it, and an idle worker parks without
  waking (`scheduler/multi_thread/park.rs`). On Windows the count follows the process affinity mask
  (`crates/platform/src/cpus.rs` (`available_cpus`)). On Linux the TUN device opens one queue per worker
  (`crates/tun/src/device/mod.rs`). Go re-reads the mask and quota once a second (`runtime/proc.go:6637`,
  `sysmonUpdateGOMAXPROCS`) when the main module's `go` line is 1.25 or later (`internal/godebugs/table.go:72`,
  `updatemaxprocs`): sing-box's `go.mod` says 1.25.5 and follows the mask, mihomo's says 1.20 and keeps the count it
  started with. A Tokio pool cannot grow or shrink once built (`runtime/scheduler/multi_thread/worker.rs:273`,
  `create`), so it is sized for the most CPUs the process can get over its life. Where the launcher sets the mask
  (a shell, `taskset`, systemd, a container, the bench's CPU split) that is the mask at start. An Android app
  process is moved between cpusets as its state changes, and one started in the background holds the background
  cpuset's CPUs at start, so `libconcord.so` counts the online CPUs within the same quota
  (`crates/platform/src/cpus.rs` (`assignable_cpus`)); in the background it then runs more workers than sing-box
  has P's.

- [language-neutral] **TLS read size** matches Go's steady-state socket read of two records (32,812 bytes for 16 KiB
  TLS 1.3 records). Go's `readFromUntil` calls `rawInput.Grow(needs + bytes.MinRead)` (`bytes.MinRead = 512`, Go
  1.27.3 `bytes/buffer.go:218`; `crypto/tls/conn.go:805-838`; mihomo `metacubex/tls v0.1.9` `conn.go:834-846`) and
  passes `rawInput`'s entire remaining free capacity (`Available()`) to `read`. Because `bytes.Buffer.grow`
  (`bytes/buffer.go:144-175`) slides unread bytes without reallocating only when `needs + 512 <= cap/2 - m` (`:159`),
  16,406-byte TLS 1.3 records grow `cap` to 40,960 bytes (five 8 KiB pages), leaving 8,148 bytes after two records so
  steady-state `read` calls request and return 32,812 bytes (Linux arm64 `trojan-tls` `tcp-multi`, 8 flows: 2,976 of
  3,027 `read` calls request 32,812 B, `bpftrace` mean 32,697 B requested and 32,435 B returned, 30.75 reads/MB). A
  node's native record engine (`crates/tls/src/record/recv.rs` (`Recv::poll_fill`)) reads an empty buffer up to
  `COPY_BUFFER_SIZE` (32,768 B), completes a partial record or partial 5-byte header that fits within
  `COPY_BUFFER_SIZE` in the same unaligned pooled block up to 32,768 B, and completes a partial record straddling
  `COPY_BUFFER_SIZE` plus up to 32,768 B of the next in one `readv`, giving the same 32,812-byte steady-state read
  (`44 + 32,768` B; same workload: 7,491 of 7,491 `readv` calls return 32,812 B, `bpftrace` mean 32,999 B, 30.61 reads/MB). Go's `Conn.Read` (`crypto/tls/conn.go:1391-1418`) hands the
  caller at most one record per call from `rawInput`, whereas `Recv::poll_read` fills the caller's 32 KiB buffer from
  ready records; nothing on the wire changes (`crates/tls/src/tests/whole.rs`). Against Concord's earlier one-record
  buffered-rustls reads (~17 kB), two-record reads ended 8-flow starvation under TUN (Linux arm64, six rounds:
  `trojan-tls` Jain 1.000 against 0.564, slowest flow 3.81 against 1.13 Gbit/s, sing-box 0.999 and 2.62, rate +9.2%
  [+7.4%, +17.2%], core CPU/GB -7.6% [-12.8%, -6.3%]) and without TUN (Jain 0.999 against 0.895, rate +12.8%
  [+9.6%, +16.8%]); higher TUN peak memory (+28% to +35%) and more frequent single-flow small-segment trials on a
  local server (`benchmarking.md`, Isolation) remain known gaps.

- [language-neutral] **The REALITY server answers in `dest`'s record lengths** as metacubex/utls
  `v1.9.0-alpha.1` does (`reality.go:217-310`, `conn.go:540-578`, `:1125-1135`): `dest`'s ServerHello written
  again in Go's extension order with the server's own share, the dummy ChangeCipherSpec, then EncryptedExtensions,
  Certificate, CertificateVerify and Finished each padded to the length of `dest`'s record, or in one record when
  `dest` sent its flight in one of more than 512 bytes, and an empty application_data record as long as `dest`'s
  ticket record. EncryptedExtensions carries only the server_name acknowledgement when the client named a server,
  and no ALPN, since Go sets the protocol only in `processClientHello` (`handshake_server_tls13.go:279`), which
  REALITY skips. After a ticket record, the server's next application record is the second under its key.
  `answer.rs` holds
  it, with `each_record_of_the_flight_is_as_long_as_dests`, `the_servers_application_key_goes_on_from_the_ticket`,
  `the_server_hello_is_dests_in_gos_order_with_the_servers_share`, `a_flight_dest_sent_in_one_record_goes_in_one`
  and `a_reality_client_gets_the_servers_handshake_in_dests_record_lengths`.

- [language-neutral] **The REALITY server falls back, closes and limits as metacubex/utls `v1.9.0-alpha.1`
  does** (`reality.go:345-596`), with mihomo's listener around it. A `dest` that speaks before the hello is
  mirrored is relayed to the client while the hello still goes on to it; one that ends before its first byte
  closes the client at once (`:461-466`). A refused answer from `dest` falls back with what `dest` sent written
  first while no ServerHello is taken, and ends the connection once one is (`:562-572`). A fallback is two copies
  of Go's `io.Copy` that pass no half close on and close both sides whole when both are done (`:449`,
  `:567-572`, `:577-578`); because mihomo dials `dest` through a pipe its tunnel closes whole when `dest` ends
  (`listener/inner/tcp.go:26`, `common/net/sing.go:59-64`), what the client sent is read and waits out the limit
  as Go's does, and is then dropped and the copy ended where Go's write into that pipe fails, as is a write left
  blocked on a `dest` that stopped reading (`common/net/deadline/pipe_sing.go:115-140`), instead of reaching a
  closed socket.
  metacubex/utls ignores errors from the mirror write (`reality.go:38-49`). Concord already
  refused handoff after a failed mirror write or flush so an incomplete forwarding cannot precede
  an authenticated handoff (`mirror_flush_error_aborts_serve_on_both_handoff_paths`).
  An error in the hello, in `dest`'s answer or in the client's Finished closes both whole (`:577-586`), and an
  established connection drops `dest` (`:578`). A REALITY connection holds its listener's handshake permit
  until the client is let in or turned to `dest`, for 15 s at most: past that the permit is given back and the
  connection goes on, since closing an undecided client would tell a prober Concord from mihomo, which holds it
  as long as `dest` does; clients that stay undecided can therefore outnumber the permits
  (`an_undecided_client_holds_its_permit_to_the_timeout_and_stays_connected`). `limit-fallback-upload` and `-download` charge reads past
  `after-bytes` to a bucket that starts full at the burst and may go into debt, with the read that crosses
  `after-bytes` free (`reality.go:137-170`). Concord refills it continuously where juju/ratelimit v1.0.2, as utls
  carries it (`internal/ratelimit/ratelimit.go`), refills whole quanta at a rate within 1% of the one asked for,
  so a single wait may end at a slightly different moment; the bucket and relay are otherwise Go's.
  Go turns `after-bytes` and the burst into an
  `int64` (`:167-168`), so from 2^63 on the first is negative and charges every read, the second makes the bucket
  panic (`internal/ratelimit/ratelimit.go:151-153`). mihomo
  starts such a listener, and one with a negative `max-time-difference`, under which `Abs() <= MaxTimeDiff`
  (`reality.go:433`) never holds and every hello falls back to `dest`; Concord's config skips the listener in
  both cases with the reason, since no client authenticates to it in mihomo either
  (`a_reality_block_mihomo_would_not_build_skips_its_listener`). `serve.rs`, `fallback.rs` and `limit.rs` hold it;
  `crates/tls/src/tests/reality_probe.rs` sends both servers the same inputs.

- [language-neutral] **ShadowTLS handshake permits.** mihomo Alpha `3c0d10a5` starts each handshake without a
  quota (`listener/shadowtls/listener.go:64-70`, `common/net/listener.go:20-44`) and can relay a fallback until
  the connection ends (`transport/shadowtls/server.go:158-179`, `:218-230`, `:252-260`). Concord applies the same
  admission rule as for REALITY to limit concurrent handshakes without charging long-lived relays. The listener
  holds a permit until authentication succeeds, v1 finishes its handshake, the server chooses fallback or the
  handshake fails. After 15 s the listener releases the permit and leaves the connection running
  (`shadow_tls_releases_the_only_permit_on_fallback_or_timeout`). Closing it then would let a prober distinguish
  Concord from mihomo. Undecided connections can therefore outnumber the permits. The separate v2/v3
  ClientHello read deadline still applies.

- [language-neutral] **HTTP proxy authentication and raw-byte credential matching** follow mihomo Alpha
  `3c0d10a5` (`listener/http/server.go:137-147`, `listener/http/proxy.go:45-47,59-68,86-97,131-148,153-178`,
  where `proxy.go` delegates `Proxy-Authorization` parsing/verification to its Basic-auth helper): open
  listeners and `skip-auth-prefixes` sources start in `ConnAuth::Open` (allowing anonymous requests or
  unverified usernames until verified `Host` authentication succeeds); when authentication is required for
  the peer, missing or non-`Basic ` credentials on a `ConnAuth::Pending` connection receive
  `407 Proxy Authentication Required` with bare `Proxy-Authenticate: Basic`, while malformed or wrong
  `Basic` credentials receive `403 Forbidden` without `Proxy-Authenticate`; once a request passes user or
  loopback `Host` authentication, the TCP connection enters `ConnAuth::Trusted` so subsequent keep-alive
  requests omitting `Proxy-Authorization` (including `Upgrade` and `CONNECT`) proceed without re-triggering
  `407`, and switching to another valid credential clears the session's idle upstream pool. Credential
  comparisons match raw wire bytes rather than lossy UTF-8, and each accepted TCP connection snapshots its
  listener credentials at accept time without revoking existing sessions on reload (matching mihomo
  `listener/http/server.go:137-147` and `listener/listener.go:118-132`). Three scoped security/correctness
  refinements over mihomo (`ConnAuth::Trusted` preserving the authenticated `Client` and idle upstreams when
  `Proxy-Authorization` is omitted, `ConnAuth::Trusted` still returning `403` on explicit wrong/malformed or
  non-`Basic` credentials, and closing `407`/`403` on bodies, HTTP/1.0, framing errors, or close headers) are
  registered under Deliberate Differences in `.agents/reference-choices/deliberate/inbound.md`.
  `missing_vs_wrong_credentials_return_407_and_403`,
  `trusted_keep_alive_preserves_client_and_pool_when_auth_omitted`,
  `trusted_keep_alive_rejects_explicit_wrong_credentials_and_allows_omitted_connect`,
  `trusted_keep_alive_upgrade_allows_omitted_auth_and_rejects_bad_auth`,
  `rejected_request_with_body_closes_keep_alive_connection`,
  `rejected_zero_length_request_allows_keep_alive_retry_while_http10_and_chunked_close`, and
  `invalid_utf8_credentials_do_not_match_replacement_char` hold it.

- [language-neutral] **SOCKS5 UDP ASSOCIATE per-association relay and lifecycle** follow the approved
  dedicated-socket design over mihomo's shared UDP port (`listener/socks/tcp.go:180-194` delegating the
  handshake and holding the TCP control connection, `listener/socks/udp.go:49,62-75,82-98` serving datagrams
  on the shared listener UDP port; full deviation registered in `.agents/reference-choices/deliberate/inbound.md`), with
  sing-box `v1.15.0-alpha.13` `protocol/socks/inbound.go:40-51` selecting and storing its default UDP timeout
  when unset (the 300 s value is adopted by Lead-approved analogy) and `sing` `03a6cce6`
  `common/canceler/packet_timeout.go:32-59` refreshing activity on successful reads and writes: each
  association binds a dedicated ephemeral UDP relay socket, replies with `BND.ADDR:BND.PORT`, enforces a 300 s
  inbound idle timeout refreshed by accepted uplink datagrams and successful downlink write-backs
  (`Poll::Ready(Ok(()))` only, sampling the post-send timestamp under `RelayOut`'s single `Mutex` state lock,
  matching `common/canceler/packet_timeout.go:39-40,53-57`, while `Pending`/errors do not renew and sends at
  or after expiry are refused with `BrokenPipe` without touching the socket; separate from `concord-tunnel`'s
  per-port UDP idle timeouts in `crates/tunnel/src/udp/idle.rs` and 1 s sweep tick at
  `crates/tunnel/src/udp/sweep.rs`), validates declared endpoints and access policy upfront (`0x08`
  on wire `ATYP_DOMAIN`, unknown `ATYP`, or incompatible cross-family declarations other than
  unspecified-address fallback to the TCP peer IP and cross-family loopback port-0 fallback to loopback;
  `0x02` on multicast/broadcast/LAN deny/cross-IP handshake-auth policy violations; `0x01` on `MAX_ASSOCS`
  cap or bind error; `0x07` when `udp: false`), sends replies to the source of the latest admitted datagram
  as `sing` `03a6cce6` `serverPacketConn` does (`common/bufio/bind.go:135-151`; `RelayOut::try_admit` records it
  under the deadline's lock) without additional UDP authentication, and revokes write-back admission by expiring `RelayOut`'s deadline: the idle timer
  (`RelayOut::idle_expired`) finds it passed under the lock, and every way out of the relay (that, TCP control
  closure, task cancellation) runs `RelayOut::stop` through `StopOnDrop`, while the receive loop refuses expired
  packets via `RelayOut::try_admit`.
  Stopping invokes `UdpAssoc::close()` (cancelling the association's token at `crates/tunnel/src/udp/assoc.rs`,
  which ends its tunnel UDP flows and sessions without waiting for them, whereas custom
  `FlowHandler` fallbacks without `open_udp_assoc` use `BoundHandler` whose `close()` is a no-op while reply
  admission is still revoked); the relay loops and the sole relay `UdpSocket` are dropped with the relay.
  `concurrent_same_ip_associations_keep_distinct_users_and_flow_ids`,
  `a_declared_port_admits_only_itself_and_port_zero_replies_to_the_latest_source`,
  `a_reply_handed_out_before_the_client_moves_reaches_where_it_moved`,
  `closing_control_connection_rejects_in_flight_replies_and_frees_relay_port`,
  `reusing_client_udp_endpoint_in_new_association_gets_new_conn_and_user`,
  `named_socks_listener_with_udp_disabled_rejects_udp_associate`,
  `ipv6_and_dual_stack_udp_associate_round_trip`,
  `cross_family_loopback_zero_port_and_invalid_declarations`,
  `dynamic_lan_deny_drops_bound_datagrams_and_reload_preserves_unverified_skip_auth`,
  `authenticated_handshake_allows_cross_ip_after_policy_reload`,
  `socks5_udp_associate_returns_0x01_on_cap_and_bind_error_and_recovers`,
  `invalid_packets_do_not_claim_port_or_refresh_while_valid_packets_extend_timeout`,
  `downlink_replies_renew_idle_timeout`,
  `continuously_readable_control_does_not_starve_deadline_or_udp_progress`,
  `sustained_udp_and_control_traffic_keeps_writeback_live_until_eof`,
  `relay_out_stop_refuses_sends_before_it_closes_the_tunnel_assoc`,
  `aborting_running_relay_revokes_reply_and_releases_resources`,
  `commit_point_expiry_drops_already_read_datagram_without_binding_or_renewing`,
  `wake_all_releases_waiters_lock_before_invoking_wakers`, and
  `ordinary_udp_future_drop_does_not_cancel_shared_tcp_accept_token` hold it.

- [language-neutral] **Character classes in rules and filters** follow regexp2 v1.12.0 where Rust's compilers
  refuse them. mihomo at `3c0d10a5` compiles `DOMAIN-REGEX` with regexp2 (`rules/common/domain_regex.go:34`), where
  a `-` after a class escape such as `\w`, and a `[` that opens no subtraction, are literals
  (`syntax/parser.go:1476-1620`). A pattern that compiles neither as written nor through `fancy-regex` is compiled
  once more with those characters, and `&` and `~`, escaped inside brackets (`filter::escape_class_literals`), when
  that changes its text; one that compiles as written, such as `^[a[b]]$` or `[a&&b]`, keeps Rust's reading. Anchors,
  a non-multiline `$` before a final newline, case folding and the `\w` table follow Rust's `regex` for every
  pattern, as `docs/compatibility.md` says. Inline failures stop the config
  (`config/config.go:1116-1118`); classical rule sets skip the entry and warn
  (`rules/provider/classical_strategy.go:41-48`). `class_literals_read_as_regexp2_reads_them`,
  `a_pattern_that_compiles_as_written_keeps_its_reading`, `a_pattern_neither_reading_compiles_is_refused_naming_it`
  and `a_hyphen_after_a_class_escape_is_a_literal_inline_and_in_a_rule_set` hold these boundaries.
