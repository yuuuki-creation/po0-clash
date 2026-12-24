package main

import (
	"bytes"
	"encoding/binary"
	"errors"
	"os"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/sagernet/wireguard-go/tun"
)

// readBatch reads at most one packet per buffer, through a slab that holds them all.
func readBatch(t *packetTun, bufs [][]byte, sizes []int, offset int) (int, error) {
	size := tun.ReadPacketSpacing
	for _, b := range bufs {
		size += len(b) + tun.ReadPacketSpacing
	}
	slab, packets := make([]byte, size), make([]tun.ReadPacket, len(bufs))
	n, err := t.Read(slab, packets)
	for i, p := range packets[:n] {
		sizes[i] = copy(bufs[i][offset:], slab[p.Offset:p.Offset+p.Size])
	}
	return n, err
}

func reading(t *packetTun, bufs [][]byte, sizes []int) chan error {
	done := make(chan error, 1)
	go func() {
		n, err := readBatch(t, bufs, sizes, 0)
		if err == nil && n == 0 {
			err = errors.New("read returned nothing")
		}
		done <- err
	}()
	return done
}

func readingCount(t *packetTun, bufs [][]byte, sizes []int, offset int) chan struct {
	n   int
	err error
} {
	done := make(chan struct {
		n   int
		err error
	}, 1)
	go func() {
		n, err := readBatch(t, bufs, sizes, offset)
		done <- struct {
			n   int
			err error
		}{n, err}
	}()
	return done
}

func waitReader(t *testing.T, tun *packetTun) {
	t.Helper()
	for range 1000 {
		tun.mu.Lock()
		waiting := tun.reader != nil
		tun.mu.Unlock()
		if waiting {
			return
		}
		time.Sleep(time.Millisecond)
	}
	t.Fatal("Read never started waiting")
}

func buildTCPv4(seq uint32, flags byte, payload []byte) []byte {
	pkt := make([]byte, 20+20+len(payload))
	pkt[0] = 0x45
	binary.BigEndian.PutUint16(pkt[2:], uint16(len(pkt)))
	binary.BigEndian.PutUint16(pkt[4:], 100)
	pkt[8] = 64
	pkt[9] = 6
	copy(pkt[12:16], []byte{100, 64, 0, 2})
	copy(pkt[16:20], []byte{100, 64, 0, 1})
	binary.BigEndian.PutUint16(pkt[10:], ^tun.Checksum(pkt[:20], 0))
	tcp := pkt[20:]
	binary.BigEndian.PutUint16(tcp[0:], 40000)
	binary.BigEndian.PutUint16(tcp[2:], 8080)
	binary.BigEndian.PutUint32(tcp[4:], seq)
	binary.BigEndian.PutUint32(tcp[8:], 1)
	tcp[12] = 5 << 4
	tcp[13] = flags
	binary.BigEndian.PutUint16(tcp[14:], 65535)
	copy(tcp[20:], payload)
	pseudo := tun.PseudoHeaderChecksum(6, pkt[12:16], pkt[16:20], uint16(len(tcp)))
	binary.BigEndian.PutUint16(tcp[16:], ^tun.Checksum(tcp, pseudo))
	return pkt
}

func buildTCPv6(seq uint32, flags byte, payload []byte) []byte {
	pkt := make([]byte, 40+20+len(payload))
	pkt[0] = 0x60
	binary.BigEndian.PutUint16(pkt[4:], uint16(20+len(payload)))
	pkt[6] = 6
	pkt[7] = 64
	copy(pkt[8:24], []byte{0xfd, 0x7a, 0x11, 0x5c, 0xa1, 0xe0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2})
	copy(pkt[24:40], []byte{0xfd, 0x7a, 0x11, 0x5c, 0xa1, 0xe0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1})
	tcp := pkt[40:]
	binary.BigEndian.PutUint16(tcp[0:], 40001)
	binary.BigEndian.PutUint16(tcp[2:], 8080)
	binary.BigEndian.PutUint32(tcp[4:], seq)
	binary.BigEndian.PutUint32(tcp[8:], 1)
	tcp[12] = 5 << 4
	tcp[13] = flags
	binary.BigEndian.PutUint16(tcp[14:], 65535)
	copy(tcp[20:], payload)
	pseudo := tun.PseudoHeaderChecksum(6, pkt[8:24], pkt[24:40], uint16(len(tcp)))
	binary.BigEndian.PutUint16(tcp[16:], ^tun.Checksum(tcp, pseudo))
	return pkt
}

func TestPushWithoutReaderBuffersUpToRingCapacityThenOwesWritable(t *testing.T) {
	var calls atomic.Int32
	pt := newTun(func() { calls.Add(1) })
	for i := range txRingSlots {
		if took := pt.push([][]byte{{byte(i + 1), 8}}, nil); took != 1 {
			t.Fatalf("slot %d: took %d, want 1", i, took)
		}
	}
	if took := pt.push([][]byte{{99}}, nil); took != 0 {
		t.Fatalf("took %d with full ring and no Read waiting, want 0", took)
	}
	bufs, sizes := [][]byte{make([]byte, 8)}, make([]int, 1)
	for i := range txRingSlots {
		n, err := readBatch(pt, bufs, sizes, 0)
		if err != nil || n != 1 || sizes[0] != 2 || bufs[0][0] != byte(i+1) || bufs[0][1] != 8 {
			t.Fatalf("slot %d: Read = (%d, %v, %v, %v)", i, n, err, sizes, bufs[0][:2])
		}
	}
	if calls.Load() != 1 {
		t.Fatalf("writable called %d times after draining full ring, want 1", calls.Load())
	}
	done := reading(pt, bufs, sizes)
	waitReader(t, pt)
	if took := pt.push([][]byte{{7, 8}, {9}}, []uint16{0, 0}); took != 1 {
		t.Fatalf("took %d into a one-buffer Read", took)
	}
	if err := <-done; err != nil {
		t.Fatal(err)
	}
	if sizes[0] != 2 || bufs[0][1] != 8 {
		t.Fatalf("read %v %v", sizes, bufs[0][:2])
	}
}

func TestCloseEndsAWaitingRead(t *testing.T) {
	pt := newTun(func() {})
	done := reading(pt, [][]byte{make([]byte, 8)}, make([]int, 1))
	waitReader(t, pt)
	pt.Close()
	if err := <-done; !errors.Is(err, os.ErrClosed) {
		t.Fatalf("got %v", err)
	}
	if took := pt.push([][]byte{{1}}, nil); took != 0 {
		t.Fatalf("took %d after close", took)
	}
}

func TestPushSplitsIPv4AndIPv6TCPGSO(t *testing.T) {
	payload := make([]byte, 2900)
	for i := range payload {
		payload[i] = byte(i%251 + 1)
	}
	const mss = 1200
	const offset = 16
	for _, tc := range []struct {
		name string
		pkt  []byte
		l3   int
	}{
		{"ipv4", buildTCPv4(5000, 0x19, payload), 20},
		{"ipv6", buildTCPv6(9000, 0x19, payload), 40},
	} {
		t.Run(tc.name, func(t *testing.T) {
			pt := newTun(func() {})
			bufs := make([][]byte, 8)
			for i := range bufs {
				bufs[i] = make([]byte, offset+4096)
			}
			sizes := make([]int, len(bufs))
			done := readingCount(pt, bufs, sizes, offset)
			waitReader(t, pt)
			if took := pt.push([][]byte{tc.pkt}, []uint16{mss}); took != 1 {
				t.Fatalf("took %d, want 1", took)
			}
			res := <-done
			if res.err != nil || res.n != 3 {
				t.Fatalf("Read = (%d, %v), want (3, nil)", res.n, res.err)
			}
			wantLens := []int{1200, 1200, 500}
			wantSeq := binary.BigEndian.Uint32(tc.pkt[tc.l3+4:])
			var got []byte
			for i := range res.n {
				seg := bufs[i][offset : offset+sizes[i]]
				if len(seg) != tc.l3+20+wantLens[i] {
					t.Fatalf("seg %d len = %d, want %d", i, len(seg), tc.l3+20+wantLens[i])
				}
				if tc.l3 == 20 {
					if tun.Checksum(seg[:20], 0) != 0xffff {
						t.Fatalf("seg %d bad IPv4 header checksum", i)
					}
					if id := binary.BigEndian.Uint16(seg[4:]); id != uint16(100+i) {
						t.Fatalf("seg %d IPv4 id = %d, want %d", i, id, 100+i)
					}
				} else if pl := int(binary.BigEndian.Uint16(seg[4:])); pl != 20+wantLens[i] {
					t.Fatalf("seg %d IPv6 payload len = %d, want %d", i, pl, 20+wantLens[i])
				}
				tcp := seg[tc.l3:]
				if seq := binary.BigEndian.Uint32(tcp[4:]); seq != wantSeq {
					t.Fatalf("seg %d seq = %d, want %d", i, seq, wantSeq)
				}
				wantFlags := byte(0x10)
				if i == res.n-1 {
					wantFlags = 0x19
				}
				if tcp[13] != wantFlags {
					t.Fatalf("seg %d flags = 0x%x, want 0x%x", i, tcp[13], wantFlags)
				}
				var pseudo uint16
				if tc.l3 == 20 {
					pseudo = tun.PseudoHeaderChecksum(6, seg[12:16], seg[16:20], uint16(len(tcp)))
				} else {
					pseudo = tun.PseudoHeaderChecksum(6, seg[8:24], seg[24:40], uint16(len(tcp)))
				}
				if tun.Checksum(tcp, pseudo) != 0xffff {
					t.Fatalf("seg %d bad TCP checksum", i)
				}
				got = append(got, tcp[20:]...)
				wantSeq += uint32(wantLens[i])
			}
			if !bytes.Equal(got, payload) {
				t.Fatalf("reassembled payload mismatch")
			}
		})
	}
}

// Concord hands a GSO frame over with only the pseudo-header sum in its checksum field, and its
// stack verifies the checksum of what comes back in, self-addressed packets included.
func TestFillBatchCompletesTheTCPChecksumOfEverySegment(t *testing.T) {
	const mss = 1200
	for _, size := range []int{1, mss - 1, mss, mss + 1, 2*mss + 501} {
		payload := make([]byte, size)
		for i := range payload {
			payload[i] = byte(i%251 + 1)
		}
		for _, tc := range []struct {
			name              string
			pkt               []byte
			l3, addr, addrLen int
		}{
			{"ipv4", buildTCPv4(5000, 0x18, payload), 20, 12, 4},
			{"ipv6", buildTCPv6(9000, 0x18, payload), 40, 8, 16},
		} {
			pseudo := func(pkt []byte) uint16 {
				src, dst := pkt[tc.addr:tc.addr+tc.addrLen], pkt[tc.addr+tc.addrLen:tc.addr+2*tc.addrLen]
				return tun.PseudoHeaderChecksum(6, src, dst, uint16(len(pkt)-tc.l3))
			}
			binary.BigEndian.PutUint16(tc.pkt[tc.l3+16:], pseudo(tc.pkt))
			slab, entries := make([]byte, 1<<16), make([]tun.ReadPacket, 8)
			taken, out := newTun(func() {}).fillBatch([][]byte{tc.pkt}, []uint16{mss}, slab, entries)
			if want := (size + mss - 1) / mss; taken != 1 || out != want {
				t.Fatalf("%s, %d bytes: fillBatch = (%d, %d), want (1, %d)", tc.name, size, taken, out, want)
			}
			for i, entry := range entries[:out] {
				seg := slab[entry.Offset : entry.Offset+entry.Size]
				if tun.Checksum(seg[tc.l3:], pseudo(seg)) != 0xffff {
					t.Errorf("%s, %d bytes: segment %d has a bad TCP checksum", tc.name, size, i)
				}
			}
		}
	}
}

func TestPushGSOPartialBatchBackpressure(t *testing.T) {
	var calls atomic.Int32
	pt := newTun(func() { calls.Add(1) })
	gso1 := buildTCPv4(1000, 0x18, make([]byte, 2900))
	gso2 := buildTCPv4(3900, 0x18, make([]byte, 2900))
	bufs := make([][]byte, 4)
	for i := range bufs {
		bufs[i] = make([]byte, 4096)
	}
	sizes := make([]int, len(bufs))
	done := readingCount(pt, bufs, sizes, 0)
	waitReader(t, pt)
	if took := pt.push([][]byte{gso1, gso2}, []uint16{1200, 1200}); took != 1 {
		t.Fatalf("took %d into 4-buffer Read for two 3-seg GSO frames, want 1", took)
	}
	res := <-done
	if res.err != nil || res.n != 3 {
		t.Fatalf("first Read = (%d, %v), want (3, nil)", res.n, res.err)
	}
	// Caller can immediately queue remaining frames into the ring without waiting for writable.
	for i := range txRingSlots {
		if took := pt.push([][]byte{gso2}, []uint16{1200}); took != 1 {
			t.Fatalf("ring slot %d took %d, want 1", i, took)
		}
	}
	if calls.Load() != 0 {
		t.Fatalf("writable called %d times before ring filled, want 0", calls.Load())
	}
	if took := pt.push([][]byte{gso2}, []uint16{1200}); took != 0 {
		t.Fatalf("full ring took %d, want 0", took)
	}
	n, err := readBatch(pt, bufs, sizes, 0)
	if err != nil || n != 3 {
		t.Fatalf("ring Read = (%d, %v), want (3, nil)", n, err)
	}
	if calls.Load() != 1 {
		t.Fatalf("writable called %d times after full-ring Read, want 1", calls.Load())
	}
}

func buildTCPv4Pseudo(seq uint32, flags byte, payload []byte) []byte {
	pkt := buildTCPv4(seq, flags, payload)
	tcp := pkt[20:]
	pseudo := tun.PseudoHeaderChecksum(6, pkt[12:16], pkt[16:20], uint16(len(tcp)))
	binary.BigEndian.PutUint16(tcp[16:], pseudo)
	return pkt
}

func buildTCPv6Pseudo(seq uint32, flags byte, payload []byte) []byte {
	pkt := buildTCPv6(seq, flags, payload)
	tcp := pkt[40:]
	pseudo := tun.PseudoHeaderChecksum(6, pkt[8:24], pkt[24:40], uint16(len(tcp)))
	binary.BigEndian.PutUint16(tcp[16:], pseudo)
	return pkt
}

func TestPushReportsOversizedGSOFrame(t *testing.T) {
	var reported []string
	pt := newTun(func() {})
	pt.onLog = func(msg string) {
		reported = append(reported, msg)
	}
	// 5 segments of 100 B into a 4-buffer Read cannot fit even when out == 0.
	pkt := buildTCPv4Pseudo(1000, 0x18, make([]byte, 500))
	bufs := make([][]byte, 4)
	for i := range bufs {
		bufs[i] = make([]byte, 2048)
	}
	sizes := make([]int, len(bufs))
	done := readingCount(pt, bufs, sizes, 0)
	waitReader(t, pt)
	// Push 5 oversized frames: power-of-two rate limiting logs on #1, #2, #4 (3 logs total).
	for range 5 {
		if took := pt.push([][]byte{pkt}, []uint16{100}); took != 1 {
			t.Fatalf("took %d, want 1", took)
		}
	}
	if pt.gsoErrors.Load() != 5 {
		t.Fatalf("gsoErrors = %d, want 5", pt.gsoErrors.Load())
	}
	if len(reported) != 3 {
		t.Fatalf("reported logs = %v, want 3 (rate-limited at 1, 2, 4)", reported)
	}
	for i, want := range []string{"total=1", "total=2", "total=4"} {
		if !strings.Contains(reported[i], want) {
			t.Fatalf("reported[%d] = %q, want %q", i, reported[i], want)
		}
	}
	pt.Close()
	select {
	case res := <-done:
		if !errors.Is(res.err, os.ErrClosed) {
			t.Fatalf("Read after oversized drop + Close = (%d, %v), want os.ErrClosed", res.n, res.err)
		}
	case <-time.After(2 * time.Second):
		t.Fatal("Read deadlocked after out == 0 push and Close")
	}
}

func TestPushReportsMalformedGSOErrorsRateLimited(t *testing.T) {
	var reported []string
	pt := newTun(func() {})
	pt.onLog = func(msg string) {
		reported = append(reported, msg)
	}
	badIPv4IHL := make([]byte, 40)
	badIPv4IHL[0] = 0x41 // IHL = 4 < 20
	badIPv6Short := make([]byte, 50)
	badIPv6Short[0] = 0x60 // 40 + 20 > 50
	badTCPDataOff := make([]byte, 40)
	badTCPDataOff[0] = 0x45
	badTCPDataOff[20+12] = 0x30 // TCP data offset 12 < 20
	badVer := make([]byte, 40)
	badVer[0] = 0x30

	bad := [][]byte{
		{0x45}, // short IP packet
		badIPv4IHL,
		badIPv6Short,
		badTCPDataOff,
		badVer,
	}
	bufs := [][]byte{make([]byte, 2048)}
	sizes := make([]int, 1)
	done := readingCount(pt, bufs, sizes, 0)
	waitReader(t, pt)
	if took := pt.push(bad, []uint16{100, 100, 100, 100, 100}); took != len(bad) {
		t.Fatalf("took %d, want %d", took, len(bad))
	}
	if pt.gsoErrors.Load() != 5 {
		t.Fatalf("gsoErrors = %d, want 5", pt.gsoErrors.Load())
	}
	if len(reported) != 3 {
		t.Fatalf("reported logs = %v, want 3 (rate-limited at 1, 2, 4)", reported)
	}
	for i, want := range []string{"total=1", "total=2", "total=4"} {
		if !strings.Contains(reported[i], want) {
			t.Fatalf("reported[%d] = %q, want %q", i, reported[i], want)
		}
	}
	pt.Close()
	if res := <-done; !errors.Is(res.err, os.ErrClosed) {
		t.Fatalf("Read after malformed GSO + Close = (%d, %v), want os.ErrClosed", res.n, res.err)
	}
}

func TestCloseUnblocksReadWhenDirectPushProducesZeroFrames(t *testing.T) {
	entered := make(chan struct{})
	release := make(chan struct{})
	pt := newTun(func() {})
	pt.onLog = func(string) {
		close(entered)
		<-release
	}
	bufs := [][]byte{make([]byte, 64)}
	sizes := make([]int, 1)
	done := readingCount(pt, bufs, sizes, 0)
	waitReader(t, pt)
	// A malformed GSO packet triggers onError and produces out == 0.
	pushed := make(chan int, 1)
	go func() {
		pushed <- pt.push([][]byte{{0x45}}, []uint16{100})
	}()
	<-entered
	pt.Close()
	// Give Read a chance to wake on <-t.closed and observe t.reader != r while fillBatch is running.
	time.Sleep(10 * time.Millisecond)
	close(release)
	if took := <-pushed; took != 1 {
		t.Fatalf("took %d, want 1", took)
	}
	select {
	case res := <-done:
		if !errors.Is(res.err, os.ErrClosed) {
			t.Fatalf("Read = (%d, %v), want (0, os.ErrClosed)", res.n, res.err)
		}
	case <-time.After(2 * time.Second):
		t.Fatal("Read deadlocked when Close raced with zero-output pushDirect")
	}
}

func TestARingSlotLargerThanTheReadSlabIsDrainedInOrder(t *testing.T) {
	var calls atomic.Int32
	pt := newTun(func() { calls.Add(1) })
	for slot := range txRingSlots {
		packets := make([][]byte, tunBatch)
		for i := range packets {
			packets[i] = bytes.Repeat([]byte{byte(slot*tunBatch + i)}, tunMTU)
		}
		if took := pt.push(packets, nil); took != tunBatch {
			t.Fatalf("slot %d took %d, want %d", slot, took, tunBatch)
		}
	}
	if took := pt.push([][]byte{{1}}, nil); took != 0 {
		t.Fatalf("took %d with a full ring, want 0", took)
	}
	slab, entries := make([]byte, 2*65535), make([]tun.ReadPacket, tunBatch)
	read := 0
	for reads := 0; read < txRingSlots*tunBatch; reads++ {
		n, err := pt.Read(slab, entries)
		if err != nil || n == 0 {
			t.Fatalf("Read %d = (%d, %v)", reads, n, err)
		}
		end := 0
		for _, p := range entries[:n] {
			if p.Offset < end+tun.ReadPacketSpacing || p.Offset+p.Size+tun.ReadPacketSpacing > len(slab) {
				t.Fatalf("Read %d placed %+v after %d in a slab of %d", reads, p, end, len(slab))
			}
			if !bytes.Equal(slab[p.Offset:p.Offset+p.Size], bytes.Repeat([]byte{byte(read)}, tunMTU)) {
				t.Fatalf("packet %d is out of order or damaged", read)
			}
			end = p.Offset + p.Size
			read++
		}
		if read < tunBatch && calls.Load() != 0 {
			t.Fatalf("writable before the first slot was free, after %d packets", read)
		}
	}
	if calls.Load() != 1 {
		t.Fatalf("writable called %d times, want 1", calls.Load())
	}
}
