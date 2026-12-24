//go:build ctstest

package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"net"
	"net/netip"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/sagernet/tailscale/hostinfo"
	"github.com/sagernet/tailscale/ipn"
	"github.com/sagernet/tailscale/ipn/ipnstate"
	"github.com/sagernet/tailscale/ipn/store/mem"
	"github.com/sagernet/tailscale/net/dns"
	"github.com/sagernet/tailscale/tailcfg"
	"github.com/sagernet/tailscale/tsnet"
	"github.com/sagernet/tailscale/types/key"
	"github.com/sagernet/tailscale/types/logger"
	"github.com/sagernet/tailscale/util/dnsname"
	"github.com/sagernet/tailscale/wgengine/router"
	"golang.org/x/net/dns/dnsmessage"
)

// A control server nobody listens on: the node keeps trying, so it is busy when stopped.
const deadControl = "http://127.0.0.1:9"

func nodeJSON(t *testing.T, stateDir string, inMemory bool) string {
	t.Helper()
	raw, err := json.Marshal(map[string]any{
		"hostname":        "test",
		"control_url":     deadControl,
		"state_dir":       stateDir,
		"state_in_memory": inMemory,
		"ephemeral":       inMemory,
	})
	if err != nil {
		t.Fatal(err)
	}
	return string(raw)
}

func startNode(t *testing.T, config string) int64 {
	t.Helper()
	h, why := testStart(config)
	if h <= 0 {
		t.Fatalf("cts_start refused the node: %s", why)
	}
	return h
}

// stopAndWatch stops the node and fails the test if a callback arrives after cts_stop returned.
func stopAndWatch(t *testing.T, h int64) {
	t.Helper()
	testStop(h)
	testMarkStopped()
	time.Sleep(500 * time.Millisecond)
	if late := testLateCalls(); late != 0 {
		t.Fatalf("%d callbacks ran after cts_stop returned", late)
	}
}

func TestStoppingANodeWhoseStartFailedDoesNotCrash(t *testing.T) {
	testReset()
	file := filepath.Join(t.TempDir(), "state")
	if err := os.WriteFile(file, nil, 0o600); err != nil {
		t.Fatal(err)
	}
	h := startNode(t, nodeJSON(t, file, false))
	deadline := time.Now().Add(10 * time.Second)
	for testFailedEvents() == 0 && time.Now().Before(deadline) {
		time.Sleep(10 * time.Millisecond)
	}
	if testFailedEvents() == 0 {
		t.Fatal("a state directory that is a file did not fail the start")
	}
	stopAndWatch(t, h)
}

func TestNoCallbackRunsAfterANodeStoppedWhileStarting(t *testing.T) {
	for _, after := range []time.Duration{0, time.Millisecond, 10 * time.Millisecond, 50 * time.Millisecond, 300 * time.Millisecond} {
		testReset()
		h := startNode(t, nodeJSON(t, t.TempDir(), true))
		time.Sleep(after)
		stopAndWatch(t, h)
	}
}

func TestStopWaitsForTheInFlightReadableCallback(t *testing.T) {
	testReset()
	ctx, cancel := context.WithCancel(context.Background())
	n := &node{cb: testCallbacks(), gate: newGate(), ctx: ctx, cancel: cancel, startDone: make(chan struct{})}
	close(n.startDone)
	n.logins = n.newLogins()
	n.backend = serverBackend{n}
	n.tun = newPacketTun(n.cb, n.gate, func(string) {})
	if n.tun == nil {
		t.Fatal("newPacketTun failed")
	}
	id := nextID.Add(1)
	nodesMu.Lock()
	nodes[id] = n
	nodesMu.Unlock()

	entered := make(chan struct{})
	release := make(chan struct{})
	resume := sync.OnceFunc(func() { close(release) })
	callbackReturned := make(chan struct{})
	stopReturned := make(chan struct{})
	setTestViaOps(&testViaOps{readable: func() {
		close(entered)
		<-release
	}})
	defer setTestViaOps(nil)
	defer resume()
	go func() {
		n.tun.readable()
		close(callbackReturned)
	}()
	select {
	case <-entered:
	case <-time.After(2 * time.Second):
		t.Fatal("readable callback did not enter")
	}

	go func() {
		testStop(id)
		close(stopReturned)
	}()
	select {
	case <-n.tun.closed:
	case <-time.After(2 * time.Second):
		t.Fatal("cts_stop did not close the tunnel")
	}
	select {
	case <-stopReturned:
		t.Fatal("cts_stop returned while the foreign callback still held the context")
	case <-time.After(25 * time.Millisecond):
	}

	resume()
	select {
	case <-callbackReturned:
	case <-time.After(2 * time.Second):
		t.Fatal("readable callback did not return")
	}
	select {
	case <-stopReturned:
	case <-time.After(2 * time.Second):
		t.Fatal("cts_stop did not finish after the callback returned")
	}
}

func dnsQuery(t *testing.T) []byte {
	t.Helper()
	msg := dnsmessage.Message{
		Header: dnsmessage.Header{ID: 7, RecursionDesired: true},
		Questions: []dnsmessage.Question{{
			Name:  dnsmessage.MustNewName("peer.tailnet.test."),
			Type:  dnsmessage.TypeA,
			Class: dnsmessage.ClassINET,
		}},
	}
	raw, err := msg.Pack()
	if err != nil {
		t.Fatal(err)
	}
	return raw
}

func TestAQueryInFlightDoesNotAnswerAfterStop(t *testing.T) {
	testReset()
	h := startNode(t, nodeJSON(t, t.TempDir(), true))
	time.Sleep(200 * time.Millisecond)
	if testFailedEvents() != 0 {
		t.Fatalf("the node did not start: %s", testLastFailure())
	}
	if testQuery(h, 1, dnsQuery(t)) != 0 {
		t.Fatal("a running node refused a query")
	}
	stopAndWatch(t, h)
	if testQuery(h, 2, dnsQuery(t)) != -1 {
		t.Fatal("a stopped node took a query it will never answer")
	}
}

func TestALinkChangeBeforeOrDuringStopIsHarmless(t *testing.T) {
	for _, after := range []time.Duration{0, 300 * time.Millisecond} {
		testReset()
		h := startNode(t, nodeJSON(t, t.TempDir(), true))
		testLinkChanged(h)
		time.Sleep(after)
		if testFailedEvents() != 0 {
			t.Fatalf("the node did not start: %s", testLastFailure())
		}
		testLinkChanged(h)
		stopAndWatch(t, h)
		testLinkChanged(h)
	}
}

func TestWriteDeliversInBatchesAndSkipsEmptyBuffers(t *testing.T) {
	testReset()
	tun := testTun()
	defer tun.free()
	testRxRingOpen(tun, true)
	bufs := make([][]byte, 300)
	want := 0
	for i := range bufs {
		if i%7 == 3 {
			bufs[i] = make([]byte, 4)
			continue
		}
		bufs[i] = make([]byte, 4+40)
		want++
	}
	n, err := tun.Write(bufs, 4)
	if err != nil || n != len(bufs) {
		t.Fatalf("Write = %d, %v", n, err)
	}
	if calls := testReadableCalls(); calls != 0 {
		t.Fatalf("readable called %d times while rust_parked=0, want 0", calls)
	}
	packets, batches := testRxRingDrain(tun)
	if len(packets) != want || batches != (want+tunBatch-1)/tunBatch {
		t.Fatalf("delivered %d packets in %d batches, want %d in %d", len(packets), batches, want, (want+tunBatch-1)/tunBatch)
	}
	if slots := testRxRingAllocatedSlots(tun); slots != batches {
		t.Fatalf("allocated %d slots lazily, want %d", slots, batches)
	}
}

func TestWriteAfterTheBuffersAreFreedIsClosed(t *testing.T) {
	tun := testTun()
	tun.free()
	if _, err := tun.Write([][]byte{make([]byte, 20)}, 0); !errors.Is(err, os.ErrClosed) {
		t.Fatalf("Write after free = %v", err)
	}
}

func TestRxRingLazyAllocationAndClosedDrop(t *testing.T) {
	pt := newTunWithReadable(func() {}, func() {})
	defer pt.free()
	if got := testRxRingAllocatedSlots(pt); got != 0 {
		t.Fatalf("initial allocated slots = %d, want 0", got)
	}
	// While open == 0, Write drops packets without allocating any C slab.
	if n, err := pt.Write([][]byte{make([]byte, 64)}, 0); err != nil || n != 1 {
		t.Fatalf("Write while closed = (%d, %v)", n, err)
	}
	if got := testRxRingAllocatedSlots(pt); got != 0 {
		t.Fatalf("slots after dropped Write = %d, want 0", got)
	}
	testRxRingOpen(pt, true)
	if n, err := pt.Write([][]byte{make([]byte, 64)}, 0); err != nil || n != 1 {
		t.Fatalf("Write after open = (%d, %v)", n, err)
	}
	if got := testRxRingAllocatedSlots(pt); got != 1 {
		t.Fatalf("slots after single warm Write = %d, want 1", got)
	}
}

func TestRxRingCloseUnblocksFullWriter(t *testing.T) {
	pt := newTunWithReadable(func() {}, func() {})
	defer pt.free()
	defer pt.Close()
	testRxRingOpen(pt, true)
	// Fill all 1024 packet slots (including verifying 1-packet Writes hold the full 1024-packet
	// capacity without stalling at 8 packets, as on Android where wireguard-go writes 1 pkt/call).
	batch := make([][]byte, tunBatch)
	for i := range batch {
		batch[i] = make([]byte, 40)
	}
	for range rxRingSlots {
		if _, err := pt.Write(batch, 0); err != nil {
			t.Fatalf("fill Write failed: %v", err)
		}
	}
	pkt := [][]byte{make([]byte, 40)}
	errCh := make(chan error, 1)
	go func() {
		_, err := pt.Write(pkt, 0)
		errCh <- err
	}()
	deadline := time.Now().Add(2 * time.Second)
	for !testRxRingGoParked(pt) {
		if time.Now().After(deadline) {
			t.Fatal("writer never parked on full RX ring")
		}
		time.Sleep(time.Millisecond)
	}
	pt.Close()
	select {
	case err := <-errCh:
		if !errors.Is(err, os.ErrClosed) {
			t.Fatalf("Write after Close = %v, want os.ErrClosed", err)
		}
	case <-time.After(2 * time.Second):
		t.Fatal("Close did not unblock writer parked on full RX ring")
	}
}

func TestRxRingConcurrentStress(t *testing.T) {
	wakeCh := make(chan struct{}, 1)
	pt := newTunWithReadable(func() {}, func() {
		select {
		case wakeCh <- struct{}{}:
		default:
		}
	})
	defer pt.free()
	testRxRingOpen(pt, true)

	const totalPackets = 4000
	errCh := make(chan error, 1)
	go func() {
		seq := uint32(0)
		batchSizes := []int{1, 3, 17, 64, 128, 150}
		for b := 0; seq < totalPackets; b++ {
			sz := batchSizes[b%len(batchSizes)]
			if int(seq)+sz > totalPackets {
				sz = totalPackets - int(seq)
			}
			bufs := make([][]byte, sz)
			for i := range sz {
				buf := make([]byte, 8+16)
				s := seq
				buf[8] = byte(s >> 24)
				buf[9] = byte(s >> 16)
				buf[10] = byte(s >> 8)
				buf[11] = byte(s)
				buf[12] = byte(s ^ 0x5a)
				bufs[i] = buf
				seq++
			}
			if _, err := pt.Write(bufs, 8); err != nil {
				errCh <- err
				return
			}
		}
		errCh <- nil
	}()

	gotSeq := uint32(0)
	deadline := time.After(10 * time.Second)
	for gotSeq < totalPackets {
		pkts, _ := testRxRingDrain(pt)
		for _, p := range pkts {
			if len(p) != 16 {
				t.Fatalf("seq %d: len=%d, want 16", gotSeq, len(p))
			}
			got := uint32(p[0])<<24 | uint32(p[1])<<16 | uint32(p[2])<<8 | uint32(p[3])
			if got != gotSeq || p[4] != byte(gotSeq^0x5a) {
				t.Fatalf("got seq %d (tag %x), want %d", got, p[4], gotSeq)
			}
			gotSeq++
		}
		if gotSeq >= totalPackets {
			break
		}
		if testRxRingSetRustParked(pt, true) {
			continue
		}
		select {
		case <-wakeCh:
			testRxRingSetRustParked(pt, false)
		case <-deadline:
			t.Fatalf("timed out at %d/%d packets (possible lost wakeup)", gotSeq, totalPackets)
		}
	}
	if err := <-errCh; err != nil {
		t.Fatalf("producer error: %v", err)
	}
}

func TestRxRingOversizedAndMixedBatch(t *testing.T) {
	pt := newTunWithReadable(func() {}, func() {})
	defer pt.free()
	testRxRingOpen(pt, true)

	makePkt := func(offset, length int, tag byte) []byte {
		b := make([]byte, offset+length)
		for i := range length {
			b[offset+i] = byte((int(tag) + i) & 0xff)
		}
		return b
	}

	const off = 4
	p100 := makePkt(off, 100, 0x11)
	p1536 := makePkt(off, rxStride, 0x22)
	p1537 := makePkt(off, rxStride+1, 0x33)
	p200 := makePkt(off, 200, 0x44)
	p4096 := makePkt(off, 4096, 0x55)

	// Mixed batch containing normal (100, 1536 B), oversized (1537, 4096 B), and trailing normal (200 B).
	bufs := [][]byte{p100, p1536, p1537, p200, p4096}
	if n, err := pt.Write(bufs, off); err != nil || n != len(bufs) {
		t.Fatalf("Write mixed batch = (%d, %v)", n, err)
	}
	got, batches := testRxRingDrain(pt)
	if batches != 1 {
		t.Fatalf("mixed batch drained in %d batches, want 1", batches)
	}
	want := [][]byte{p100[off:], p1536[off:], p1537[off:], p200[off:], p4096[off:]}
	if len(got) != len(want) {
		t.Fatalf("drained %d packets, want %d", len(got), len(want))
	}
	for i := range want {
		if !bytes.Equal(got[i], want[i]) {
			t.Fatalf("packet %d mismatch: len %d vs %d", i, len(got[i]), len(want[i]))
		}
	}

	// Reusing the oversized packet positions across full 1024-packet wraparound frees old buffers.
	chunkBatch := make([][]byte, tunBatch)
	for i := range chunkBatch {
		chunkBatch[i] = makePkt(off, 64, 0x77)
	}
	for range rxRingSlots + 2 {
		if _, err := pt.Write(chunkBatch, off); err != nil {
			t.Fatalf("wraparound Write failed: %v", err)
		}
		_, _ = testRxRingDrain(pt)
	}
	if testRxRingPacketOversized(pt, 2) || testRxRingPacketOversized(pt, 4) {
		t.Fatal("oversized buffers were not freed on wraparound reuse")
	}
}

func TestRxRingAcquireIsUnique(t *testing.T) {
	pt := newTunWithReadable(func() {}, func() {})
	defer pt.free()
	first := pt.acquireRxRing()
	if first == nil {
		t.Fatal("first acquireRxRing returned nil")
	}
	defer releaseRxRing(first)
	if second := pt.acquireRxRing(); second != nil {
		releaseRxRing(second)
		t.Fatal("second acquireRxRing must return nil to enforce single SPSC consumer")
	}
}

func TestRxRingLayoutMatchesHeader(t *testing.T) {
	l := testRxRingLayout()
	if l.head_offset != 0 || l.tail_gen_offset != 64 || l.rust_parked_offset != 128 ||
		l.go_parked_offset != 132 || l.refcount_offset != 136 || l.slots_offset != 144 {
		t.Fatalf("unexpected ring field offsets: %+v", l)
	}
	if l.rx_slots != rxRingSlots || l.rx_stride != rxStride || l.batch != tunBatch {
		t.Fatalf("unexpected ring constants: %+v", l)
	}
	if l.ring_size != 144+rxRingSlots*l.slot_size || l.ring_align < 8 {
		t.Fatalf("unexpected ring size/align: %+v", l)
	}
}

func TestRxRingGenerationRejectsStaleWriterAcrossStackSwap(t *testing.T) {
	for _, tc := range []struct {
		name string
		size int
	}{
		{"normal_batch", 64},
		{"oversized_packet", rxStride + 64},
	} {
		t.Run(tc.name, func(t *testing.T) {
			pt := newTunWithReadable(func() {}, func() {})
			defer pt.free()
			defer pt.Close()
			testRxRingOpen(pt, true)
			if gen := testRxRingGen(pt); gen != 1 {
				t.Fatalf("initial open generation = %d, want 1", gen)
			}

			entered := make(chan struct{}, 1)
			release := make(chan struct{})
			defer func() {
				select {
				case <-release:
				default:
					close(release)
				}
			}()
			restore := setRxHooks(nil, func() {
				select {
				case entered <- struct{}{}:
				default:
				}
				<-release
			}, nil)
			defer restore()

			oldPkt := bytes.Repeat([]byte{0xaa}, tc.size)
			done := make(chan error, 1)
			go func() {
				_, err := pt.Write([][]byte{oldPkt}, 0)
				done <- err
			}()

			select {
			case <-entered:
			case <-time.After(2 * time.Second):
				t.Fatal("producer never paused before publish CAS")
			}

			// Simulate a stack swap (close -> open) while the old Go writer is paused right before
			// publishing its slot.
			testRxRingOpen(pt, false)
			if gen := testRxRingGen(pt); gen != 2 {
				t.Fatalf("closed generation = %d, want 2", gen)
			}
			testRxRingOpen(pt, true)
			if gen := testRxRingGen(pt); gen != 3 {
				t.Fatalf("reopened generation = %d, want 3", gen)
			}

			// Unpause the stale writer: its publish CAS must fail and drop the stale packet.
			restore()
			close(release)
			select {
			case err := <-done:
				if err != nil {
					t.Fatalf("stale Write returned error %v, want nil drop", err)
				}
			case <-time.After(2 * time.Second):
				t.Fatal("stale Write did not finish after release")
			}

			got, batches := testRxRingDrain(pt)
			if len(got) != 0 || batches != 0 {
				t.Fatalf("new stack received %d stale packets (%d batches) across swap, want 0", len(got), batches)
			}
			if testRxRingPacketOversized(pt, 0) {
				t.Fatal("stale oversized buffer was not freed on failed publish CAS")
			}

			// Subsequent write in the new generation must be delivered intact.
			newPkt := bytes.Repeat([]byte{0x55}, tc.size)
			if n, err := pt.Write([][]byte{newPkt}, 0); err != nil || n != 1 {
				t.Fatalf("new-gen Write = (%d, %v)", n, err)
			}
			got, batches = testRxRingDrain(pt)
			if batches != 1 || len(got) != 1 || !bytes.Equal(got[0], newPkt) {
				t.Fatalf("new-gen drain got %d packets in %d batches, mismatch", len(got), batches)
			}
		})
	}
}

func TestRxRingGenerationRejectsWriteBlockedOnMutexAcrossStackSwap(t *testing.T) {
	pt := newTunWithReadable(func() {}, func() {})
	defer pt.free()
	defer pt.Close()
	testRxRingOpen(pt, true)

	// Fill all 1024 packet slots in generation 1 so writer A enters the full-ring wait holding writeMu.
	fill := make([][]byte, tunBatch)
	for i := range fill {
		fill[i] = []byte{byte(i), 1, 2, 3}
	}
	for i := range rxRingSlots {
		if _, err := pt.Write(fill, 0); err != nil {
			t.Fatalf("fill Write %d failed: %v", i, err)
		}
	}

	aParked := make(chan struct{}, 1)
	releaseA := make(chan struct{})
	defer func() {
		select {
		case <-releaseA:
		default:
			close(releaseA)
		}
	}()
	restoreHooks := setRxHooks(func() {
		select {
		case aParked <- struct{}{}:
		default:
		}
		<-releaseA
	}, nil, nil)
	defer restoreHooks()

	doneA := make(chan error, 1)
	go func() {
		_, err := pt.Write([][]byte{bytes.Repeat([]byte{0xaa}, 64)}, 0)
		doneA <- err
	}()
	select {
	case <-aParked:
	case <-time.After(2 * time.Second):
		t.Fatal("writer A never parked while holding writeMu")
	}

	// Writer B enters Write with an old-generation packet, binds gen 1 before writeMu, and blocks
	// on writeMu behind writer A.
	bBound := make(chan struct{}, 1)
	restoreBind := setRxBindGenHook(func() {
		select {
		case bBound <- struct{}{}:
		default:
		}
	})
	defer restoreBind()

	oldB := bytes.Repeat([]byte{0xbb}, 64)
	doneB := make(chan error, 1)
	go func() {
		_, err := pt.Write([][]byte{oldB}, 0)
		doneB <- err
	}()
	select {
	case <-bBound:
	case <-time.After(2 * time.Second):
		t.Fatal("writer B never bound generation before writeMu")
	}
	restoreBind()
	// Give writer B a scheduling turn to enter writeMu.Lock() while A holds writeMu.
	time.Sleep(2 * time.Millisecond)

	// Complete close -> open (gen 1 -> 2 -> 3) while A still holds writeMu and B waits on writeMu.
	testRxRingOpen(pt, false)
	if gen := testRxRingGen(pt); gen != 2 {
		t.Fatalf("closed gen = %d, want 2", gen)
	}
	testRxRingOpen(pt, true)
	if gen := testRxRingGen(pt); gen != 3 {
		t.Fatalf("reopened gen = %d, want 3", gen)
	}

	// Release A: A sees gen mismatch and unlocks writeMu; B acquires writeMu already in gen 3 and
	// must drop its stale gen-1 packet rather than publishing into the new stack.
	restoreHooks()
	close(releaseA)
	for _, tc := range []struct {
		name string
		ch   chan error
	}{{"A", doneA}, {"B", doneB}} {
		select {
		case err := <-tc.ch:
			if err != nil {
				t.Fatalf("writer %s returned %v, want nil drop", tc.name, err)
			}
		case <-time.After(2 * time.Second):
			t.Fatalf("writer %s did not finish", tc.name)
		}
	}

	got, batches := testRxRingDrain(pt)
	if len(got) != 0 || batches != 0 {
		t.Fatalf("new stack received %d stale packets from writeMu-blocked writer across swap, want 0", len(got))
	}

	// A fresh writer C entering after reopen binds gen 3 and delivers cleanly.
	freshC := bytes.Repeat([]byte{0x55}, 64)
	if n, err := pt.Write([][]byte{freshC}, 0); err != nil || n != 1 {
		t.Fatalf("fresh writer C = (%d, %v)", n, err)
	}
	got, batches = testRxRingDrain(pt)
	if batches != 1 || len(got) != 1 || !bytes.Equal(got[0], freshC) {
		t.Fatalf("fresh writer C drain mismatch: batches=%d len=%d", batches, len(got))
	}
}

func TestRxRingGoFullParkRechecksGenOnClose(t *testing.T) {
	pt := newTunWithReadable(func() {}, func() {})
	defer pt.free()
	defer pt.Close()
	testRxRingOpen(pt, true)

	fill := make([][]byte, tunBatch)
	for i := range fill {
		fill[i] = []byte{byte(i), 1, 2, 3}
	}
	for i := range rxRingSlots {
		if _, err := pt.Write(fill, 0); err != nil {
			t.Fatalf("fill Write %d failed: %v", i, err)
		}
	}

	parkedSet := make(chan struct{}, 1)
	release := make(chan struct{})
	defer func() {
		select {
		case <-release:
		default:
			close(release)
		}
	}()
	restore := setRxHooks(func() {
		select {
		case parkedSet <- struct{}{}:
		default:
		}
		<-release
	}, nil, nil)
	defer restore()

	done := make(chan error, 1)
	go func() {
		_, err := pt.Write([][]byte{{0x77, 1, 2, 3}}, 0)
		done <- err
	}()
	select {
	case <-parkedSet:
	case <-time.After(2 * time.Second):
		t.Fatal("writer never set go_parked on full ring")
	}

	// Simulate close() having observed stale go_parked == 0: advance tail_gen to closed (gen 2)
	// without advancing head or sending rxSpace. Go's post-go_parked generation re-check must exit.
	testRxRingCloseNoWake(pt)
	restore()
	close(release)

	select {
	case err := <-done:
		if err != nil {
			t.Fatalf("Write after close returned %v, want nil drop", err)
		}
	case <-time.After(500 * time.Millisecond):
		t.Fatal("writer hung on rxSpace: missing or broken post-go_parked generation re-check")
	}
	if testRxRingGoParked(pt) {
		t.Fatal("go_parked remained set after close exit")
	}
}

func TestRxRingCrossChunkPartialOOMPublishesPrefixAndWakes(t *testing.T) {
	var wakes atomic.Int32
	pt := newTunWithReadable(func() {}, func() { wakes.Add(1) })
	defer pt.free()
	defer pt.Close()
	testRxRingOpen(pt, true)

	// Advance head == tail == 127 so chunk 0 is allocated and chunk 1 is still nil.
	prime := make([][]byte, tunBatch-1)
	for i := range prime {
		prime[i] = []byte{byte(i), 0x10, 0x20, 0x30}
	}
	if n, err := pt.Write(prime, 0); err != nil || n != tunBatch-1 {
		t.Fatalf("prime Write = (%d, %v)", n, err)
	}
	if got, _ := testRxRingDrain(pt); len(got) != tunBatch-1 {
		t.Fatalf("prime drain = %d, want %d", len(got), tunBatch-1)
	}
	if got := testRxRingTail(pt); got != tunBatch-1 {
		t.Fatalf("tail before cross-chunk OOM = %d, want %d", got, tunBatch-1)
	}

	// Mark Rust parked, then write 2 short packets spanning packet 127 (chunk 0) -> 128 (chunk 1)
	// while injecting partial OOM on chunk 1 (data succeeds, lens fails).
	testRxRingSetRustParkedRaw(pt, true)
	pkt0 := []byte{0xa1, 0xa2, 0xa3, 0xa4}
	pkt1 := []byte{0xb1, 0xb2, 0xb3, 0xb4}
	var err error
	testWithRxMallocFailAfter(1, func() {
		_, err = pt.Write([][]byte{pkt0, pkt1}, 0)
	})
	if err == nil || !strings.Contains(err.Error(), "allocating RX ring slot failed") {
		t.Fatalf("cross-chunk OOM Write = %v, want slot alloc error", err)
	}
	if got := testRxRingTail(pt); got != tunBatch {
		t.Fatalf("tail after cross-chunk OOM = %d, want %d (prefix published)", got, tunBatch)
	}
	if got := wakes.Load(); got != 1 {
		t.Fatalf("readable wakes after cross-chunk OOM prefix = %d, want 1", got)
	}
	if testRxRingRustParked(pt) {
		t.Fatal("rust_parked remained 1 after cross-chunk OOM prefix wake")
	}
	hasData, hasLens, hasOversized := testRxRingChunkState(pt, 1)
	if hasData || hasLens || hasOversized {
		t.Fatalf("chunk 1 leaked partial alloc: data=%v lens=%v oversized=%v", hasData, hasLens, hasOversized)
	}

	gotPrefix, batches := testRxRingDrain(pt)
	if batches != 1 || len(gotPrefix) != 1 || !bytes.Equal(gotPrefix[0], pkt0) {
		t.Fatalf("cross-chunk OOM prefix mismatch: batches=%d len=%d", batches, len(gotPrefix))
	}

	// Recovery: clearing OOM allows pkt1 to allocate chunk 1 and deliver cleanly.
	if n, err := pt.Write([][]byte{pkt1}, 0); err != nil || n != 1 {
		t.Fatalf("recovery Write after cross-chunk OOM = (%d, %v)", n, err)
	}
	gotRecover, batches := testRxRingDrain(pt)
	if batches != 1 || len(gotRecover) != 1 || !bytes.Equal(gotRecover[0], pkt1) {
		t.Fatalf("recovery drain after cross-chunk OOM mismatch: batches=%d len=%d", batches, len(gotRecover))
	}
}

func TestRxRingSinglePacketWritesHoldFullCapacity(t *testing.T) {
	pt := newTunWithReadable(func() {}, func() {})
	defer pt.free()
	defer pt.Close()
	testRxRingOpen(pt, true)

	// 1-packet Writes (Android wireguard-go pattern) must buffer all 1024 packets without parking.
	for i := range rxRingPackets {
		pkt := []byte{byte(i >> 8), byte(i), 0xaa, 0xbb}
		if n, err := pt.Write([][]byte{pkt}, 0); err != nil || n != 1 {
			t.Fatalf("1-packet Write %d = (%d, %v)", i, n, err)
		}
	}
	if testRxRingGoParked(pt) {
		t.Fatal("writer parked before reaching 1024-packet capacity")
	}
	got, batches := testRxRingDrain(pt)
	if len(got) != rxRingPackets || batches != rxRingSlots {
		t.Fatalf("drained %d packets in %d batches, want %d in %d", len(got), batches, rxRingPackets, rxRingSlots)
	}
	for i := range rxRingPackets {
		if got[i][0] != byte(i>>8) || got[i][1] != byte(i) {
			t.Fatalf("packet %d mismatch: got %v", i, got[i])
		}
	}
}

func TestRxRingGoFullParkRechecksHead(t *testing.T) {
	pt := newTunWithReadable(func() {}, func() {})
	defer pt.free()
	defer pt.Close()
	testRxRingOpen(pt, true)

	fill := make([][]byte, tunBatch)
	for i := range fill {
		fill[i] = []byte{byte(i), 1, 2, 3}
	}
	for i := range rxRingSlots {
		if _, err := pt.Write(fill, 0); err != nil {
			t.Fatalf("fill Write %d failed: %v", i, err)
		}
	}

	parkedSet := make(chan struct{}, 1)
	release := make(chan struct{})
	defer func() {
		select {
		case <-release:
		default:
			close(release)
		}
	}()
	restore := setRxHooks(func() {
		select {
		case parkedSet <- struct{}{}:
		default:
		}
		<-release
	}, nil, nil)
	defer restore()

	done := make(chan error, 1)
	go func() {
		_, err := pt.Write([][]byte{[]byte{0x99, 4, 5, 6}}, 0)
		done <- err
	}()

	select {
	case <-parkedSet:
	case <-time.After(2 * time.Second):
		t.Fatal("writer never set go_parked on full ring")
	}

	// Simulate the Dekker race: consumer drains while observing stale go_parked == 0 (so no
	// signalRxSpace is sent). When the writer resumes, its post-store head re-read must detect the
	// freed slots and publish without waiting on rxSpace.
	_, batches := testRxRingDrainWithWake(pt, false)
	if batches != rxRingSlots {
		t.Fatalf("drained %d batches, want %d", batches, rxRingSlots)
	}

	restore()
	close(release)
	select {
	case err := <-done:
		if err != nil {
			t.Fatalf("Write after re-checking head returned %v", err)
		}
	case <-time.After(500 * time.Millisecond):
		t.Fatal("writer hung on rxSpace: missing or broken post-go_parked head re-read")
	}
	if testRxRingGoParked(pt) {
		t.Fatal("go_parked remained set after unblocking")
	}
	got, _ := testRxRingDrain(pt)
	if len(got) != 1 || got[0][0] != 0x99 {
		t.Fatalf("expected 1025th packet 0x99, got %v", got)
	}
}

func TestRxRingGoPublishWakesParkedRust(t *testing.T) {
	for _, tc := range []struct {
		name string
		size int
	}{
		{"normal_batch", 64},
		{"oversized_packet", rxStride + 64},
	} {
		t.Run(tc.name, func(t *testing.T) {
			woke := make(chan struct{}, 4)
			pt := newTunWithReadable(func() {}, func() {
				select {
				case woke <- struct{}{}:
				default:
				}
			})
			defer pt.free()
			defer pt.Close()
			testRxRingOpen(pt, true)

			published := make(chan struct{}, 1)
			release := make(chan struct{})
			defer func() {
				select {
				case <-release:
				default:
					close(release)
				}
			}()
			restore := setRxHooks(nil, nil, func() {
				select {
				case published <- struct{}{}:
				default:
				}
				<-release
			})
			defer restore()

			done := make(chan error, 1)
			go func() {
				_, err := pt.Write([][]byte{make([]byte, tc.size)}, 0)
				done <- err
			}()

			select {
			case <-published:
			case <-time.After(2 * time.Second):
				t.Fatal("writer never reached post-publish hook")
			}

			// Simulate Rust setting rust_parked = 1 concurrently right after publish CAS (having
			// missed the new tail before parking): Go's post-publish rust_parked load must wake it.
			testRxRingSetRustParkedRaw(pt, true)
			restore()
			close(release)

			select {
			case err := <-done:
				if err != nil {
					t.Fatalf("Write failed: %v", err)
				}
			case <-time.After(2 * time.Second):
				t.Fatal("Write did not finish")
			}

			select {
			case <-woke:
			case <-time.After(500 * time.Millisecond):
				t.Fatal("writer did not call readable after publishing while rust_parked == 1")
			}
			if testRxRingRustParked(pt) {
				t.Fatal("edge-triggered wake must clear rust_parked to 0")
			}
		})
	}
}

func TestRxRingEdgeTriggeredWakeCoalescesBeforeUnpark(t *testing.T) {
	var wakes int
	pt := newTunWithReadable(func() {}, func() { wakes++ })
	defer pt.free()
	defer pt.Close()
	testRxRingOpen(pt, true)

	testRxRingSetRustParkedRaw(pt, true)
	for i := range 5 {
		if n, err := pt.Write([][]byte{{byte(i), 1, 2, 3}}, 0); err != nil || n != 1 {
			t.Fatalf("Write %d = (%d, %v)", i, n, err)
		}
	}
	if wakes != 1 {
		t.Fatalf("readable called %d times across 5 1-packet Writes before unpark, want 1", wakes)
	}
	if testRxRingRustParked(pt) {
		t.Fatal("rust_parked remained 1 after edge-triggered wake")
	}
	got, _ := testRxRingDrain(pt)
	if len(got) != 5 {
		t.Fatalf("drained %d packets, want 5", len(got))
	}
}

func TestRxRingAllocationFailureRefusesStartAndReturnsError(t *testing.T) {
	// 1. Ring header cts_calloc failure refuses cts_start with an explicit reason.
	var handle int64
	var why string
	testWithRxCallocFailAfter(0, func() {
		handle, why = testStart(nodeJSON(t, t.TempDir(), true))
	})
	if handle > 0 {
		testStop(handle)
		t.Fatalf("cts_start succeeded despite ring header allocation failure (handle=%d)", handle)
	}
	if !strings.Contains(why, "allocating RX ring failed") {
		t.Fatalf("cts_start refusal reason = %q, want 'allocating RX ring failed'", why)
	}

	// 2. Partial chunk allocation failure (chunk 0 full with 128 packets; chunk 1's first
	// cts_malloc for data succeeds, second for lens fails) frees partial data, leaves chunk 1
	// unallocated and unpublished, preserves chunk 0 prefix, and allows subsequent writes.
	pt := newTunWithReadable(func() {}, func() {})
	defer pt.free()
	defer pt.Close()
	testRxRingOpen(pt, true)

	prefixBatch := make([][]byte, tunBatch)
	for i := range prefixBatch {
		p := make([]byte, 64)
		p[0] = byte(i)
		prefixBatch[i] = p
	}
	if n, err := pt.Write(prefixBatch, 0); err != nil || n != tunBatch {
		t.Fatalf("prefix Write = (%d, %v)", n, err)
	}
	if got := testRxRingTail(pt); got != tunBatch {
		t.Fatalf("tail after prefix = %d, want %d", got, tunBatch)
	}

	var err error
	testWithRxMallocFailAfter(1, func() {
		_, err = pt.Write([][]byte{make([]byte, 64)}, 0)
	})
	if err == nil || !strings.Contains(err.Error(), "allocating RX ring slot failed") {
		t.Fatalf("Write on partial slot alloc failure = %v, want slot alloc error", err)
	}
	if got := testRxRingTail(pt); got != tunBatch {
		t.Fatalf("tail advanced on partial slot alloc failure: %d, want %d", got, tunBatch)
	}
	hasData, hasLens, hasOversized := testRxRingChunkState(pt, 1)
	if hasData || hasLens || hasOversized {
		t.Fatalf("partial chunk alloc leaked state: data=%v lens=%v oversized=%v",
			hasData, hasLens, hasOversized)
	}
	gotPrefix, batches := testRxRingDrain(pt)
	if batches != 1 || len(gotPrefix) != tunBatch || gotPrefix[0][0] != 0 || gotPrefix[tunBatch-1][0] != byte(tunBatch-1) {
		t.Fatalf("prefix batch corrupted after partial chunk OOM: batches=%d len=%d", batches, len(gotPrefix))
	}
	after := make([]byte, 64)
	after[0] = 0x22
	if n, err := pt.Write([][]byte{after}, 0); err != nil || n != 1 {
		t.Fatalf("Write after partial chunk OOM recovery = (%d, %v)", n, err)
	}
	gotAfter, batches := testRxRingDrain(pt)
	if batches != 1 || len(gotAfter) != 1 || !bytes.Equal(gotAfter[0], after) {
		t.Fatalf("recovery Write after partial chunk OOM failed: batches=%d len=%d", batches, len(gotAfter))
	}

	// 3. Oversized fallback cts_malloc failure mid-mixed-batch ([normal, oversized, trailing]):
	// earlier prefix batch stays published and drainable, failed oversized packet is not published,
	// and subsequent writes succeed.
	pt2 := newTunWithReadable(func() {}, func() {})
	defer pt2.free()
	defer pt2.Close()
	testRxRingOpen(pt2, true)
	norm := make([]byte, 64)
	norm[0] = 0x33
	over := make([]byte, rxStride+1)
	over[0] = 0x44
	trail := make([]byte, 64)
	trail[0] = 0x55
	// Chunk 0 needs 2 cts_mallocs (data + lens; oversized table uses cts_calloc) for `norm`,
	// then the 3rd cts_malloc (skip=2) fails for `over`.
	testWithRxMallocFailAfter(2, func() {
		_, err = pt2.Write([][]byte{norm, over, trail}, 0)
	})
	if err == nil || !strings.Contains(err.Error(), "allocating oversized RX buffer failed") {
		t.Fatalf("Write on oversized alloc failure = %v, want oversized alloc error", err)
	}
	if got := testRxRingTail(pt2); got != 1 {
		t.Fatalf("tail after mid-batch oversized OOM = %d, want 1 (prefix only)", got)
	}
	if testRxRingPacketOversized(pt2, 1) {
		t.Fatal("failed oversized packet polluted oversized table")
	}
	gotMixed, batches := testRxRingDrain(pt2)
	if batches != 1 || len(gotMixed) != 1 || !bytes.Equal(gotMixed[0], norm) {
		t.Fatalf("prefix from mixed batch not preserved: batches=%d len=%d", batches, len(gotMixed))
	}
	if n, err := pt2.Write([][]byte{over, trail}, 0); err != nil || n != 2 {
		t.Fatalf("subsequent Write after oversized OOM = (%d, %v)", n, err)
	}
	gotRecover, batches := testRxRingDrain(pt2)
	if batches != 1 || len(gotRecover) != 2 || !bytes.Equal(gotRecover[0], over) || !bytes.Equal(gotRecover[1], trail) {
		t.Fatalf("recovery after oversized OOM failed: batches=%d len=%d", batches, len(gotRecover))
	}
}

func TestCTSSendNullZeroAndGSO(t *testing.T) {
	if got := testABIVersion(); got != 13 {
		t.Fatalf("cts_abi_version() = %d, want 13", got)
	}
	pt := testTun()
	defer pt.free()
	id := nextID.Add(1)
	nodesMu.Lock()
	nodes[id] = &node{tun: pt}
	nodesMu.Unlock()
	defer func() {
		nodesMu.Lock()
		delete(nodes, id)
		nodesMu.Unlock()
		pt.Close()
	}()

	plain := buildTCPv4(10, 0x10, []byte("hi"))
	gsoPkt := buildTCPv4(2000, 0x18, make([]byte, 2500))
	cases := []struct {
		name      string
		packets   [][]byte
		gsoSizes  []uint16
		wantReads int
	}{
		{"null gso_sizes", [][]byte{plain}, nil, 1},
		{"zero gso_sizes", [][]byte{plain}, []uint16{0}, 1},
		{"gso > 0", [][]byte{gsoPkt}, []uint16{1200}, 3},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			bufs := make([][]byte, 8)
			for i := range bufs {
				bufs[i] = make([]byte, 4096)
			}
			sizes := make([]int, len(bufs))
			done := readingCount(pt, bufs, sizes, 0)
			waitReader(t, pt)
			if took := testSend(id, tc.packets, tc.gsoSizes); took != len(tc.packets) {
				t.Fatalf("cts_send took %d, want %d", took, len(tc.packets))
			}
			res := <-done
			if res.err != nil || res.n != tc.wantReads {
				t.Fatalf("Read = (%d, %v), want (%d, nil)", res.n, res.err, tc.wantReads)
			}
		})
	}
}

func TestQueryDNSDoesNotStartANodeWhoseStartWasSkipped(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	startDone := make(chan struct{})
	close(startDone)
	s := &tsnet.Server{
		Dir:        t.TempDir(),
		Hostname:   "test",
		ControlURL: deadControl,
		Ephemeral:  true,
		Store:      new(mem.Store),
		Logf:       func(string, ...any) {},
		UserLogf:   func(string, ...any) {},
	}
	defer func() {
		if s.Sys() != nil {
			_ = s.Close()
		}
	}()
	n := &node{
		server:    s,
		ctx:       ctx,
		cancel:    cancel,
		startDone: startDone,
		started:   false,
	}
	if _, err := n.queryDNS(dnsQuery(t)); !errors.Is(err, net.ErrClosed) {
		t.Fatalf("queryDNS on unstarted node = %v, want net.ErrClosed", err)
	}
	if s.Sys() != nil {
		t.Fatal("queryDNS implicitly started tsnet.Server when Start was skipped")
	}
}

func TestLinkChangeBeforeStartCompletesIsDeliveredOnceStarted(t *testing.T) {
	testReset()
	makeNode := func() (*node, int64) {
		ctx, cancel := context.WithCancel(context.Background())
		n := &node{
			cb:        testCallbacks(),
			gate:      newGate(),
			ctx:       ctx,
			cancel:    cancel,
			tun:       testTun(),
			startDone: make(chan struct{}),
		}
		n.server = &tsnet.Server{
			Dir:        t.TempDir(),
			Hostname:   "test",
			ControlURL: deadControl,
			Ephemeral:  true,
			Tun:        n.tun,
			Router:     router.NewFake(logger.Discard),
			Store:      new(mem.Store),
			UserLogf:   func(string, ...any) {},
			Logf:       func(string, ...any) {},
		}
		n.backend = serverBackend{n}
		n.logins = n.newLogins()
		id := nextID.Add(1)
		nodesMu.Lock()
		nodes[id] = n
		nodesMu.Unlock()
		return n, id
	}

	queued, qid := makeNode()
	var queuedChanges, quietChanges atomic.Int64
	queued.backend = countingBackend{queued.backend, &queuedChanges}
	defer stopAndWatch(t, qid)
	testLinkChanged(qid)
	testLinkChanged(qid)
	queued.wg.Add(1)
	go queued.run()

	deadline := time.Now().Add(3 * time.Second)
	for queuedChanges.Load() == 0 && time.Now().Before(deadline) {
		time.Sleep(10 * time.Millisecond)
	}
	time.Sleep(200 * time.Millisecond)
	if got := queuedChanges.Load(); got != 1 {
		t.Fatalf("queued link changes delivered = %d, want 1", got)
	}

	quiet, quietID := makeNode()
	quiet.backend = countingBackend{quiet.backend, &quietChanges}
	defer stopAndWatch(t, quietID)
	quiet.wg.Add(1)
	go quiet.run()
	<-quiet.startDone
	time.Sleep(200 * time.Millisecond)
	if got := quietChanges.Load(); got != 0 {
		t.Fatalf("unexpected link changes without cts_link_changed = %d", got)
	}
}

type countingBackend struct {
	localBackend
	changes *atomic.Int64
}

func (b countingBackend) linkChanged() {
	b.changes.Add(1)
	b.localBackend.linkChanged()
}

func TestAddrsTrackerTransitions(t *testing.T) {
	statePtr := func(s ipn.State) *ipn.State { return &s }
	v4a := netip.MustParseAddr("100.64.0.2")
	v4b := netip.MustParseAddr("100.64.0.3")

	steps := []struct {
		name           string
		loginURL       bool
		state          *ipn.State
		v4             netip.Addr
		wantCheckAddrs bool
		wantEmit       bool
		wantIPv4       string
	}{
		{
			name:  "startup NoState does nothing",
			state: statePtr(ipn.NoState),
		},
		{
			name:  "startup NeedsLogin does not check addrs",
			state: statePtr(ipn.NeedsLogin),
		},
		{
			name: "nil state while NeedsLogin does not check addrs",
		},
		{
			name:           "first Running emits initial address",
			state:          statePtr(ipn.Running),
			v4:             v4a,
			wantCheckAddrs: true,
			wantEmit:       true,
			wantIPv4:       "100.64.0.2",
		},
		{
			name:           "nil state while Running with unchanged IP suppresses duplicate",
			v4:             v4a,
			wantCheckAddrs: true,
		},
		{
			name:           "nil state while Running with new IP emits update",
			v4:             v4b,
			wantCheckAddrs: true,
			wantEmit:       true,
			wantIPv4:       "100.64.0.3",
		},
		{
			name:  "Running to NeedsLogin",
			state: statePtr(ipn.NeedsLogin),
		},
		{
			name:           "same-IP recovery after NeedsLogin re-emits ADDRS",
			state:          statePtr(ipn.Running),
			v4:             v4b,
			wantCheckAddrs: true,
			wantEmit:       true,
			wantIPv4:       "100.64.0.3",
		},
		{
			name:           "a login URL while Running re-emits ADDRS",
			loginURL:       true,
			v4:             v4b,
			wantCheckAddrs: true,
			wantEmit:       true,
			wantIPv4:       "100.64.0.3",
		},
	}

	var tr addrsTracker
	for _, step := range steps {
		if step.loginURL {
			tr.onLoginURL()
		}
		check := tr.onNotify(step.state)
		if check != step.wantCheckAddrs {
			t.Fatalf("%s: onNotify = %v, want %v", step.name, check, step.wantCheckAddrs)
		}
		if !check {
			continue
		}
		addrs, emit := tr.onAddrs(step.v4, netip.Addr{})
		if emit != step.wantEmit || addrs.IPv4 != step.wantIPv4 {
			t.Fatalf("%s: onAddrs = (%+v, %v), want (%q, %v)",
				step.name, addrs, emit, step.wantIPv4, step.wantEmit)
		}
	}
}

func TestResolveHostnameUsesSystemHostnameWhenUnset(t *testing.T) {
	if got := resolveHostname("laptop"); got != "laptop" {
		t.Fatalf("explicit hostname = %q, want %q", got, "laptop")
	}
	host, err := hostinfo.Hostname()
	if err != nil {
		t.Skipf("hostinfo.Hostname unavailable: %v", err)
	}
	want := dnsname.FirstLabel(host)
	if want == "" {
		t.Skip("hostinfo.Hostname returned empty label")
	}
	if got := resolveHostname(""); got != want {
		t.Fatalf("empty hostname = %q, want %q", got, want)
	}
}

func waitNetmap(t *testing.T, what string, met func() bool) {
	t.Helper()
	deadline := time.Now().Add(5 * time.Second)
	for !met() {
		if time.Now().After(deadline) {
			t.Fatalf("timed out waiting for %s (last=%s)", what, testLastNetmap())
		}
		time.Sleep(5 * time.Millisecond)
	}
}

func TestStartupExitNodeAppliesBeforeFirstRunningDigest(t *testing.T) {
	testReset()
	ctx, cancel := context.WithCancel(context.Background())
	var mu sync.Mutex
	backendState := ipn.NeedsLogin.String()
	activeExit := ""
	var applied []string

	n := &node{
		cb:        testCallbacks(),
		gate:      newGate(),
		cfg:       nodeConfig{ExitNode: "100.64.0.10"},
		ctx:       ctx,
		cancel:    cancel,
		startDone: make(chan struct{}),
		started:   true,
		digestDue: make(chan struct{}, 1),
	}
	close(n.startDone)
	eff := dns.Config{}
	n.effectiveDNS.Store(&eff)
	pk := key.NewNode().Public()
	fake := &fakeBackend{}
	n.backend = fake
	fake.readPrefs = func(context.Context) (*ipn.Prefs, error) { return &ipn.Prefs{}, nil }
	fake.readStatus = func(context.Context) (*ipnstate.Status, error) {
		mu.Lock()
		st, exit := backendState, activeExit
		mu.Unlock()
		return &ipnstate.Status{
			BackendState: st,
			Self: &ipnstate.PeerStatus{
				ID:           tailcfg.StableNodeID("self"),
				HostName:     "laptop",
				TailscaleIPs: []netip.Addr{netip.MustParseAddr("100.64.0.1")},
			},
			Peer: map[key.NodePublic]*ipnstate.PeerStatus{
				pk: {
					ID:           tailcfg.StableNodeID("p1"),
					HostName:     "exit-a",
					TailscaleIPs: []netip.Addr{netip.MustParseAddr("100.64.0.10")},
					ExitNode:     exit == "100.64.0.10",
				},
			},
		}, nil
	}
	fake.edit = func(_ context.Context, exit string) error {
		mu.Lock()
		defer mu.Unlock()
		applied = append(applied, exit)
		activeExit = exit
		return nil
	}

	n.wg.Add(1)
	go n.digestLoop(n.startExit())
	t.Cleanup(func() {
		cancel()
		n.wg.Wait()
		n.gate.close()
	})

	waitDigest := func(wantState string) (found digest) {
		t.Helper()
		waitNetmap(t, "digest state "+wantState, func() bool {
			for _, raw := range testNetmapEvents() {
				var d digest
				if json.Unmarshal([]byte(raw), &d) == nil && d.State == wantState {
					found = d
					return true
				}
			}
			return false
		})
		return found
	}

	// NeedsLogin digest must not apply startup exit node yet.
	n.digestChanged()
	waitDigest(ipn.NeedsLogin.String())
	mu.Lock()
	if len(applied) != 0 {
		t.Fatalf("startup exit node applied during NeedsLogin: %v", applied)
	}
	backendState = ipn.Running.String()
	mu.Unlock()

	// Transition to Running: startup exit node must apply BEFORE the first Running digest is emitted.
	n.digestChanged()
	firstRunning := waitDigest(ipn.Running.String())
	if firstRunning.ExitNode != "p1" {
		t.Fatalf("first Running digest exit_node = %q, want %q", firstRunning.ExitNode, "p1")
	}

	// A succeeding runtime clear followed by another digest must not re-apply startup exit node.
	if err := n.backend.setExitNode(context.Background(), ""); err != nil {
		t.Fatalf("runtime clear failed: %v", err)
	}
	n.digestChanged()
	waitNetmap(t, "the runtime clear", func() bool {
		var d digest
		return json.Unmarshal([]byte(testLastNetmap()), &d) == nil && d.State == ipn.Running.String() && d.ExitNode == ""
	})
	mu.Lock()
	defer mu.Unlock()
	if len(applied) != 2 || applied[0] != "100.64.0.10" || applied[1] != "" {
		t.Fatalf("applied exit nodes = %v, want [100.64.0.10 \"\"]", applied)
	}
}

func TestPrefsFailureStillClosesStartedServerOnStop(t *testing.T) {
	testReset()
	ctx, cancel := context.WithCancel(context.Background())
	accept := true
	n := &node{
		cb:        testCallbacks(),
		gate:      newGate(),
		cfg:       nodeConfig{AcceptRoutes: &accept},
		ctx:       ctx,
		cancel:    cancel,
		startDone: make(chan struct{}),
		digestDue: make(chan struct{}, 1),
	}
	n.logins = n.newLogins()
	n.backend = serverBackend{n}
	n.tun = newPacketTun(n.cb, n.gate, func(string) {})
	if n.tun == nil {
		t.Fatal("newPacketTun failed")
	}
	n.server = &tsnet.Server{
		Dir:              t.TempDir(),
		Hostname:         "prefs-fail",
		ControlURL:       deadControl,
		Ephemeral:        true,
		Store:            new(mem.Store),
		Tun:              n.tun,
		Router:           router.NewFake(logger.Discard),
		Dialer:           hostDialer(n.dial),
		ListenPacketFunc: n.listenPacket,
		Logf: func(string, ...any) {
			cancel()
		},
	}
	t.Cleanup(func() { _ = n.server.Close() })
	id := nextID.Add(1)
	nodesMu.Lock()
	nodes[id] = n
	nodesMu.Unlock()
	n.wg.Add(1)
	go n.run()
	<-n.startDone
	n.wg.Wait()
	testStop(id)
	if !n.started {
		t.Fatal("started must remain true after server.Start succeeded even when prefs failed")
	}
	if err := n.server.Close(); !errors.Is(err, net.ErrClosed) {
		t.Fatalf("server.Close after cts_stop = %v, want net.ErrClosed (server leaked on prefs failure)", err)
	}
}

func TestTrafficReadsTheStatusAloneWithinItsTimeout(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	n := &node{
		ctx:       ctx,
		cancel:    cancel,
		startDone: make(chan struct{}),
		started:   true,
	}
	close(n.startDone)

	fake := &fakeBackend{}
	n.backend = fake
	fake.readPrefs = func(context.Context) (*ipn.Prefs, error) { return nil, errors.New("no prefs") }
	fake.readStatus = func(context.Context) (*ipnstate.Status, error) {
		return &ipnstate.Status{Peer: map[key.NodePublic]*ipnstate.PeerStatus{
			key.NewNode().Public(): {ID: "p1", RxBytes: 3, TxBytes: 5},
		}}, nil
	}
	got, err := n.request([]byte(`{"op":"traffic"}`))
	if err != nil || string(got) != `[{"id":"p1","rx":3,"tx":5}]` {
		t.Fatalf("traffic = %s, %v", got, err)
	}

	fake.readStatus = func(rctx context.Context) (*ipnstate.Status, error) {
		<-rctx.Done()
		return nil, rctx.Err()
	}
	start := time.Now()
	_, err = n.request([]byte(`{"op":"traffic","timeout_ms":25}`))
	if !errors.Is(err, context.DeadlineExceeded) {
		t.Fatalf("traffic timeout err = %v, want context.DeadlineExceeded", err)
	}
	if elapsed := time.Since(start); elapsed > time.Second {
		t.Fatalf("traffic timeout took %v, expected prompt ctx cancel", elapsed)
	}
}
