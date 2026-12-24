## Tunables

| Item | Value | Basis | Citation or derivation |
|---|---|---|---|
| `netstack::attach::GATHER_SLICES` | 64 | C | One slice per segment of a host read batch; the TUN driver reads at most `tun::stack::driver::RX_BATCH` = 64 packets per batch (`crates/tun/src/stack/driver.rs::RX_BATCH`), sing-tun goReadBatch (`stack_go_profile_default.go:14`). |
| `netstack::attach::QUEUED_SLICES` | `RECV_BUFFER_MAX.div_ceil(CHUNK) + 1` | B | sing-tun writes everything a connection holds in one writeVector, one iovec per slab and no count limit (`stack_go_splice.go:329-338`, `stack_go_conn.go:324`); this is every chunk a receive queue can hold, 129, under Linux UIO_MAXIOV 1024. |
| `netstack::attach::SLICES` | 8 | C | Linux UIO_FASTIOV = 8 (`include/uapi/linux/uio.h:26`, as `net::relay::TCP_BATCH_BUFFERS` reads it): readv imports up to 8 iovecs on the stack; same derivation as `net::relay::TCP_BATCH_BUFFERS`. |
| `netstack::bbr::ACK_EPOCH_RESET_THRESH` | 1048576 | B | sing-tun goBBRAckEpochResetThresh = 1 << 20 (`stack_go_tcp_bbr.go:46`), Linux `tcp_bbr.c` bbr_ack_epoch_acked_reset_thresh; counted in packets there, so Concord multiplies it by the MSS. Same value. |
| `netstack::bbr::BW_RTTS` | 10 | B | sing-tun goBBRBandwidthRounds = goBBRCycleLength + 2 (`stack_go_tcp_bbr.go:27`), Linux bbr_bw_rtts. Same value. |
| `netstack::bbr::CWND_GAIN` | 512 | B | sing-tun goBBRWindowGain = goBBRUnit * 2 (`stack_go_tcp_bbr.go:34`), Linux bbr_cwnd_gain. Same value. |
| `netstack::bbr::CWND_MIN_TARGET` | 4 | B | sing-tun goBBRWindowMinTarget = 4 packets (`stack_go_tcp_bbr.go:36`), Linux bbr_cwnd_min_target; Concord multiplies it by the MSS. Same value. |
| `netstack::bbr::CYCLE_LEN` | 8 | B | sing-tun goBBRCycleLength = 8 (`stack_go_tcp_bbr.go:16`), Linux CYCLE_LEN. Same value. |
| `netstack::bbr::CYCLE_RAND` | 7 | B | sing-tun goBBRCycleRandom = 7 (`stack_go_tcp_bbr.go:35`), Linux bbr_cycle_rand. Same value. |
| `netstack::bbr::DRAIN_GAIN` | 88 | B | sing-tun goBBRDrainGain = goBBRUnit * 1000 / 2885 (`stack_go_tcp_bbr.go:33`), Linux bbr_drain_gain. Same value. |
| `netstack::bbr::EXTRA_ACKED_MAX_US` | 100000 | B | sing-tun goBBRExtraAckedMaxMicros = 100 * 1000 (`stack_go_tcp_bbr.go:47`), Linux bbr_extra_acked_max_us. Same value. |
| `netstack::bbr::EXTRA_ACKED_WIN_RTTS` | 5 | B | sing-tun goBBRExtraAckedWindowRounds = 5 (`stack_go_tcp_bbr.go:45`), Linux bbr_extra_acked_win_rtts. Same value. |
| `netstack::bbr::FULL_BW_COUNT` | 3 | B | sing-tun goBBRFullBandwidthCount = 3 (`stack_go_tcp_bbr.go:38`), Linux bbr_full_bw_cnt. Same value. |
| `netstack::bbr::FULL_BW_THRESH` | 320 | B | sing-tun goBBRFullBandwidthThresh = goBBRUnit * 5 / 4 (`stack_go_tcp_bbr.go:37`), Linux bbr_full_bw_thresh. Same value. |
| `netstack::bbr::GSO_MAX_BYTES` | 65406 | B | sing-tun 0xffff - 1 - goHeaderScratchSize 128 in goBBRTSOSegmentsGoal (`stack_go_tcp_bbr.go:148`, `stack_go_tcp_output.go:19`). Same value. |
| `netstack::bbr::HIGH_GAIN` | 739 | B | sing-tun goBBRHighGain = goBBRUnit*2885/1000 + 1 (`stack_go_tcp_bbr.go:32`), Linux bbr_high_gain. Same value. |
| `netstack::bbr::LT_BW_DIFF` | 500 | B | sing-tun goBBRLongTermBandwidthDiff = 4000 / 8 bytes per second (`stack_go_tcp_bbr.go:42`), Linux bbr_lt_bw_diff. Same value. |
| `netstack::bbr::LT_BW_MAX_RTTS` | 48 | B | sing-tun goBBRLongTermMaxRounds = 48 (`stack_go_tcp_bbr.go:43`), Linux bbr_lt_bw_max_rtts. Same value. |
| `netstack::bbr::LT_BW_RATIO` | 32 | B | sing-tun goBBRLongTermBandwidthRatio = goBBRUnit / 8 (`stack_go_tcp_bbr.go:41`), Linux bbr_lt_bw_ratio. Same value. |
| `netstack::bbr::LT_INTERVAL_MIN_RTTS` | 4 | B | sing-tun goBBRLongTermMinRounds = 4 (`stack_go_tcp_bbr.go:39`), Linux bbr_lt_intvl_min_rtts. Same value. |
| `netstack::bbr::LT_LOSS_THRESH` | 50 | B | sing-tun goBBRLongTermLossThresh = 50 (`stack_go_tcp_bbr.go:40`), Linux bbr_lt_loss_thresh. Same value. |
| `netstack::bbr::MIN_RTT_WINDOW_MS` | 10000 | B | sing-tun goBBRMinRoundTripWindowMs = 10 * 1000 (`stack_go_tcp_bbr.go:28`), Linux bbr_min_rtt_win_sec 10 s. Same value. |
| `netstack::bbr::MIN_TSO_RATE` | 1200000 | B | sing-tun goBBRMinTSORate = 1200000 bits per second (`stack_go_tcp_bbr.go:30`), Linux bbr_min_tso_rate. Same value. |
| `netstack::bbr::PACING_GAINS` | `[320, 192, 256, 256, 256, 256, 256, 256]` | B | sing-tun goBBRPacingGains [5/4, 3/4, 1 x6] of goBBRUnit (`stack_go_tcp_bbr.go:50-55`), Linux bbr_pacing_gain. Same values. |
| `netstack::bbr::PACING_MARGIN_PERCENT` | 1 | B | sing-tun goBBRPacingMarginPercent = 1 (`stack_go_tcp_bbr.go:31`), Linux bbr_pacing_margin_percent. Same value. |
| `netstack::bbr::PACING_SHIFT` | 10 | B | sing-tun goPacingShift = 10 (`stack_go_tcp_cong.go:34`), used for the TSO goal (`stack_go_tcp_bbr.go:148`) and the frame limit (`stack_go_tcp_ack.go:1022`); Linux sk_pacing_shift. Same value. |
| `netstack::bbr::PROBE_RTT_MODE_MS` | 200 | B | sing-tun goBBRProbeRoundTripModeMs = 200 (`stack_go_tcp_bbr.go:29`), Linux bbr_probe_rtt_mode_ms. Same value. |
| `netstack::bbr::TSO_MAX_SEGMENTS` | 127 | B | sing-tun goBBRTSOSegmentsGoal caps the goal at 0x7f segments (`stack_go_tcp_bbr.go:150`), Linux bbr_tso_segs_goal. Same value. |
| `netstack::tcp::rate::PACING_TICK` | 1000 | B | sing-tun goWheelTick = 1 ms (`stack_go_wheel.go:9`): a paced send waits while its stamp is more than one tick ahead (`stack_go_tcp_output.go:558-560`); Concord counts µs. Same value. |
| `netstack::tcp::rate::PACING_UNPACED_SEGMENTS` | 10 | B | sing-tun goPacingUnpacedSegments = 10 (`stack_go_tcp_cong.go:35`), the segments sent before pacing applies (`stack_go_tcp_output.go:558`, `:704`). Same value. |
| `netstack::tcp::rate::TSO_RTT_SHIFT` | 9 | B | sing-tun goTSORoundTripShift = 9 (`stack_go_tcp_cong.go:33`, used at `stack_go_tcp_ack.go:1023`), Linux tcp_tso_rtt_log. Same value. |
| `netstack::buffer::CHUNK` | 32768 | B | sing-tun goSlabSize = 32 KiB (`stack_go_ring.go:13`), sing BufferSize (`common/buf/buffer_standard.go:6`); same value. |
| `netstack::buffer::MAX_RANGES` | 32 | B | sing-tun goMaxOOORanges = 32 (`stack_go_ring.go:597`); same value. |
| `netstack::buffer::POOL_LIMIT` | 128 | B | sing-tun caches at most goSlabPoolLowWater = 128 free slabs across engines (`stack_go_profile_default.go:18`, exact retention cap enforced at `stack_go_memory_arena.go:159`); split per queue in `crates/tun/src/stack/driver.rs`. |
| `netstack::buffer::POOL_LIMIT_MIN` | 8 | B | sing-tun floors each engine's slab pool cap at 8 when splitting across engines (`max(goSlabPoolLowWater/engineCount, 8)`, `stack_go_engine.go:221`); same value. |
| `netstack::cc::CLOCK_GRANULARITY` | 1000 | B | sing-tun goRTOGranularity is one wheel tick, goWheelTick = 1 ms (`stack_go_tcp_input.go:23`, `stack_go_wheel.go:9`, `stack_go_tcp_ack.go:717`); RFC 6298 §2's G. |
| `netstack::cc::CUBIC_BETA` | 0.7 | B | sing-tun mirrors Linux tcp_cubic: goCubicBeta = 717 / goCubicBetaScale 1024 = 0.7 (`stack_go_tcp_cubic.go:11-13`); RFC 9438 beta_cubic 0.7. Same value. |
| `netstack::cc::CUBIC_C` | 0.4 | B | sing-tun mirrors Linux tcp_cubic: goCubicScale = 41, round-trip scale 41*10/1024 = 0.4 (`stack_go_tcp_cubic.go:14`, `:29`); RFC 9438 C = 0.4. Same value. |
| `netstack::cc::INITIAL_RTO` | 1000000 | B | sing-tun goRTOInitialMicros = 1000000 (`stack_go_tcp_input.go:21`, set at `:181`), the RFC 6298 §2.1 initial RTO of 1 s. Same value. |
| `netstack::cc::MAX_CWND` | 4194304 | B | sing-tun goMaxCongestionSize = 4 MiB, clamped in packets at `stack_go_tcp_cong.go:147` (`stack_go_tcp_input.go:39`); same value. |
| `netstack::cc::MAX_RTO` | 60000000 | B | sing-tun goRTOMaxMicros = 60000000 (`stack_go_tcp_input.go:22`, backoff cap at `:1309`); RFC 6298 §2.5 allows a maximum of at least 60 s. Same value. |
| `netstack::cc::MIN_RTO` | 300000 | B | sing-tun goRTOFloorMicros = 300000 (`stack_go_tcp_input.go:20`), above the peers' delayed-ACK timers (comment `:16-18`); same value and reason. |
| `netstack::cc::MIN_RTT_WINDOW` | 300000000 | B | sing-tun goMinRoundTripWindow = 300 s (`stack_go_tcp_cong.go:29`, used at `stack_go_tcp_ack.go:485`), Linux tcp_min_rtt_wlen's default; same value. |
| `netstack::engine::EVICT_SCAN` | 64 | B | sing-tun evictFlow samples up to 64 Go-map entries for a dead/TIME_WAIT victim and up to 64 more for a SYN-RECEIVED victim (`stack_go_tcp_input.go:216`, `:227`); Concord scans up to 64 slot-table entries per pass (128 total; non-overlapping when the table has at least 128 slots, wrapping into pass 1's range on smaller tables) from a rotating cursor instead of random starts, avoiding per-SYN RNG overhead and guaranteeing a full-table sweep within ceil(len/64) SYNs. |
| `netstack::engine::MAX_CONNECTIONS` | 16384 | B | sing-tun goFlowCapacity = 16384 (`stack_go_profile_default.go:12`); same value. |
| `netstack::engine::MIN_FLOW_CAPACITY` | 1024 | B | sing-tun floors each engine's flow table at 1024 when splitting across engines (`max(goFlowCapacity/engineCount, 1024)`, `stack_go_engine.go:220`); same value. |
| `netstack::engine::RESET_BURST` | 32 | B | sing-tun goResetBurstLimit = 32 (`stack_go_tcp_input.go:40`): its no-flow resets, the answer to an unacceptable ACK in SYN-SENT among them (`stack_go_dial.go:146`), stop at 32 until the engine's next pass clears the count (`stack_go_tcp_input.go:69-73`, `stack_go_engine.go:279`), and a connection's own reset is not counted (`stack_go_tcp_input.go:933-939`). Concord refills it when the driver polls the stack after each receive pass. Same value. |
| `netstack::frag::MAX_ENTRIES` | `if cfg!(target_os = "ios") { 4 } else { 8 }` | B | Same as sing-tun goReassemblyEntries (`stack_go_profile_ios.go:15`, `stack_go_profile_default.go:17`). |
| `netstack::frag::MAX_RANGES` | 8 | B | sing-tun goReassemblyMaxRanges = 8 (`stack_go_engine.go:851`, `:1007-1009`); same value. |
| `netstack::frag::TIMEOUT` | 3000000 | B | sing-tun goReassemblyTimeout = 3 s (`stack_go_engine.go:848`); same value. |
| `netstack::stream::DIRECT_SLICES` | 8 | C | Linux UIO_FASTIOV = 8 (`include/uapi/linux/uio.h:26`); same derivation as `net::relay::TCP_BATCH_BUFFERS`. |
| `netstack::tcp::DEFAULT_MSS` | 536 | A | RFC 9293 §3.7.1: MSS assumed when the peer sends no option; sing-tun TCPDefaultMSS 536 (`gtcpip/header/tcp.go:249`). |
| `netstack::tcp::KEEPALIVE_IDLE` | 7440000000 | B | sing-tun starts keepalive after tcpEstablishedTimeout = 2 h 4 min idle (`flow_dispatch.go:21`, set at `stack_go_conn.go:319`); same value. |
| `netstack::tcp::KEEPALIVE_INTERVAL` | 75000000 | B | sing-tun goKeepaliveInterval = 75 s (`stack_go_tcp_input.go:33`, `stack_go_conn.go:320`); same value. |
| `netstack::tcp::KEEPALIVE_PROBES` | 9 | B | sing-tun goKeepaliveCount = 9, reset after the ninth (`stack_go_tcp_input.go:34`, `:1546-1550`); same value. |
| `netstack::tcp::MIN_MSS` | 48 | B | sing-tun floors its MSS at TCPMinimumSendMSS = 48 (`gtcpip/header/tcp.go:238`, `stack_go_tcp_input.go:205`), Linux tcp_min_snd_mss's default. |
| `netstack::tcp::ORPHAN_TIMEOUT` | 60000000 | B | sing-tun goFinWait2Timeout = 60 s resets an orphaned FIN_WAIT_2 connection (`stack_go_tcp_input.go:35`, `:1517-1520`); Concord resets and closes a dropped FinWait2 after the same 60 s. Concord starts the timer when the application drops its handle, in every state but TIME_WAIT, where sing-tun times only a FIN_WAIT_2 the user closed (`:1499`, `:1517`). |
| `netstack::tcp::RECV_BUFFER` | 65536 | B | sing-tun goReceiveCapacityBase = 64 KiB (`stack_go_profile_default.go:8`); same value. |
| `netstack::tcp::RECV_BUFFER_MAX` | 4194304 | B | sing-tun goReceiveCapacityMax = 4 MiB (`stack_go_profile_default.go:9`); same value. |
| `netstack::tcp::SEND_BUFFER_MAX` | 2097152 | B | sing-tun goTransmitCapacityMax = 2 MiB (`stack_go_profile_default.go:10`, set at `stack_go_conn.go:318`); same value. |
| `netstack::tcp::TIME_WAIT` | 5000000 | B | sing-tun keeps a flow whose FINs are both acknowledged for goFinLinger = 5 s (`stack_go_tcp_input.go:26`, `:772-775`, `:1364-1365`); same value. |
| `netstack::tcp::recovery::MAX_REO_MULT` | 255 | B | sing-tun caps reorderWindowSteps at 0xff (`stack_go_tcp_ack.go:711`), Linux's u8 reo_wnd_steps; the window itself stays under SRTT (RFC 8985 §6.2). |
| `netstack::tcp::recovery::REO_PERSIST` | 16 | B | sing-tun sets reorderWindowPersist = goRackRecoveryThreshold = 16 on DSACK (`stack_go_tcp_cong.go:36`, `stack_go_tcp_ack.go:714`); RFC 8985 reo_wnd_persist 16. Same value. |
| `netstack::tcp::recv::ACK_RAMP` | 262144 | B | sing-tun defers no ACK until a connection received goAckRampBytes = 256 KiB (`stack_go_tcp_input.go:36`, `:884`); same value. |
| `netstack::tcp::recv::DELAYED_ACK` | 25000 | B | sing-tun flushes deferred ACKs on a goDelayedAckInterval = 25 ms tick (`stack_go_tcp_input.go:37`, `:899-900`); same bound. |
| `netstack::tcp::send::PAYLOAD_SLICES` | `(u16::MAX as usize).div_ceil(CHUNK) + 1` | A | One segment's payload is at most 65535 bytes, the 16-bit IP total length of RFC 791 §3.1; starting inside a chunk it spans at most ceil(65535 / CHUNK) + 1 = 3 chunks. |
| `netstack::tcp::timers::DELAYED_ACK_WORST` | 200000 | B | sing-tun goProbeDelayedAck = 200000 us added to the tail-loss probe when up to two segments are in flight (`stack_go_tcp_input.go:30`, `stack_go_tcp_ack.go:1066-1067`); RFC 8985 WCDelAckT 200 ms. Same value and use. |
| `netstack::tcp::timers::PROBE_FLOOR` | 50000 | B | sing-tun goProbeFloorMicros = 50000 (`stack_go_tcp_input.go:29`, used at `stack_go_tcp_ack.go:1064`); same value. |
| `netstack::tcp::timers::PROBE_NO_SAMPLE` | 1000000 | B | sing-tun goProbeNoSampleMicros = 1 s without an RTT sample (`stack_go_tcp_input.go:31`, `stack_go_tcp_ack.go:1062`); same value. |
| `netstack::tcp::timers::RETRANSMIT_LIMIT` | 8 | B | sing-tun goRetransmitLimit = 8: the eighth RTO resets (`stack_go_tcp_input.go:28`, `stack_go_tcp_ack.go:1177`); same value. |
| `netstack::tcp::timers::SYNACK_ATTEMPTS` | 5 | B | sing-tun goSynAckAttempts = 5 (`stack_go_tcp_input.go:25`, `:1286`); same value. |
| `netstack::tcp::timers::SYNACK_RETRANSMIT` | 500000 | B | sing-tun goSynAckRetransmit = 500 ms, doubled per attempt (`stack_go_tcp_input.go:24`, `:1295`); same value. |
| `netstack::tcp::timers::SYN_ATTEMPTS` | 6 | B | sing-tun goSynAttempts = 6 (`stack_go_dial.go:19`, `:126`); same value. |
| `netstack::tcp::timers::SYN_RETRANSMIT` | 1000000 | B | sing-tun goSynRetransmit = 1 s, doubled per attempt (`stack_go_dial.go:18`, `:136`); same value. |
