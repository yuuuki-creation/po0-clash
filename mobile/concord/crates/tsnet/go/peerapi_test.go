//go:build ctstest && ts_omit_netstack

package main

import (
	"context"
	"net/netip"
	"reflect"
	"strings"
	"sync"
	"testing"
	"time"
	"unsafe"

	"github.com/sagernet/tailscale/ipn/store/mem"
	"github.com/sagernet/tailscale/tsnet"
)

func TestAPeersPeerAPIRequestIsServedOnTheConnectionConcordHandsIn(t *testing.T) {
	testReset()
	harness, err := startExitFilterHarness("dropped.test", "kept.test", "100.64.0.2")
	if err != nil {
		t.Fatal(err)
	}
	defer harness.close()
	self := netip.MustParseAddr("100.64.0.1")
	// The harness's backend could listen in the kernel, where no tailnet packet would arrive.
	var port uint16
	for deadline := time.Now().Add(5 * time.Second); port == 0 && time.Now().Before(deadline); time.Sleep(5 * time.Millisecond) {
		port, _ = harness.lb.GetPeerAPIPort(self)
	}
	if port != testPeerAPIPort {
		t.Fatalf("the node advertises PeerAPI port %d, and Concord listens on %d", port, testPeerAPIPort)
	}

	ctx, cancel := context.WithCancel(context.Background())
	g := newGate()
	n := &node{cb: testCallbacks(), gate: g, via: newVia(testCallbacks(), g), ctx: ctx, cancel: cancel, startDone: make(chan struct{}), started: true}
	close(n.startDone)
	n.server = &tsnet.Server{Dir: t.TempDir(), Store: new(mem.Store)}
	field := reflect.ValueOf(n.server).Elem().FieldByName("lb")
	reflect.NewAt(field.Type(), unsafe.Pointer(field.UnsafeAddr())).Elem().Set(reflect.ValueOf(harness.lb))
	h := nextID.Add(1)
	nodesMu.Lock()
	nodes[h] = n
	nodesMu.Unlock()
	defer func() {
		cancel()
		nodesMu.Lock()
		delete(nodes, h)
		nodesMu.Unlock()
	}()

	var mu sync.Mutex
	var once, parkedOnce sync.Once
	request := "GET / HTTP/1.1\r\nHost: peer\r\nConnection: close\r\n\r\n"
	var response strings.Builder
	closed, parked := make(chan struct{}), make(chan struct{})
	arrived, registered := false, false
	// The request arrives only after the node waits for it, and Concord's wake finds the end by
	// its conn id.
	go func() {
		<-parked
		_, found := ends.Load(int64(7))
		mu.Lock()
		arrived, registered = true, found
		mu.Unlock()
		testConnReady(7, true, false)
	}()
	setTestViaOps(&testViaOps{
		read: func(_ int64, buf []byte) (int64, string) {
			mu.Lock()
			defer mu.Unlock()
			if !arrived {
				parkedOnce.Do(func() { close(parked) })
				return testIoAgain, ""
			}
			sent := copy(buf, request)
			request = request[sent:]
			return int64(sent), ""
		},
		write: func(_ int64, data []byte, _ string) int64 {
			mu.Lock()
			defer mu.Unlock()
			response.Write(data)
			return int64(len(data))
		},
		close: func(int64) { once.Do(func() { close(closed) }) },
	})
	defer setTestViaOps(nil)

	if got := testServePeerAPI(h, 7, "100.64.0.2:50000", "100.64.0.1:1"); got != 0 {
		t.Fatalf("the node refused the connection: %d", got)
	}
	select {
	case <-closed:
	case <-time.After(10 * time.Second):
		t.Fatal("the connection was never closed")
	}
	mu.Lock()
	defer mu.Unlock()
	if !registered {
		t.Fatal("the PeerAPI connection's end was not registered while it waited for Concord")
	}
	if got := response.String(); !strings.Contains(got, "200 OK") || !strings.Contains(got, "The Peer") {
		t.Fatalf("PeerAPI did not answer the peer: %q", got)
	}
}
