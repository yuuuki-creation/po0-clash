//go:build ctstest

package main

import (
	"context"
	"errors"
	M "github.com/sagernet/sing/common/metadata"
	"net"
	"os"
	"runtime"
	"strings"
	"sync"
	"testing"
	"time"
)

func TestDirectSystemDialUsesLookup(t *testing.T) {
	testReset()
	h := startNode(t, nodeJSON(t, t.TempDir(), true))
	defer testStop(h)
	n := testNode(h)
	for _, tc := range []struct{ network, bind string }{{"tcp4", "127.0.0.1:0"}, {"tcp6", "[::1]:0"}} {
		ln, err := net.Listen(tc.network, tc.bind)
		if err != nil {
			t.Fatal(err)
		}
		defer ln.Close()
		_, port, _ := net.SplitHostPort(ln.Addr().String())
		ctx, cancel := context.WithTimeout(t.Context(), 3*time.Second)
		defer cancel()
		for _, host := range []string{"localhost", "relay.test", ""} {
			target := ln.Addr().String()
			before := testLookupCount()
			want := before
			if host != "" {
				target = net.JoinHostPort(host, port)
				want++
			}
			c, err := n.server.Dialer.DialContext(ctx, tc.network, M.ParseSocksaddr(target))
			if err != nil {
				t.Fatal(err)
			}
			c.Close()
			if got := testLookupCount(); got != want {
				t.Fatalf("%s lookup count = %d, want %d", target, got, want)
			}
			if c.RemoteAddr().String() != ln.Addr().String() {
				t.Fatalf("dialed %v", c.RemoteAddr())
			}
		}
		if tc.network == "tcp4" && testPrepared() != 3 {
			t.Fatalf("expected failed and successful IPv4 candidates, got %d", testPrepared())
		}
	}
	if testPrepared() != 7 {
		t.Fatalf("expected IPv6 socket preparation, got %d", testPrepared())
	}
}

func TestDirectSystemDialWaitsForFirstCandidate(t *testing.T) {
	testReset()
	network, first, second := "tcp4", "127.0.0.2", "127.0.0.1"
	if runtime.GOOS == "darwin" {
		// Darwin's loopback has only one IPv4 address by default.
		network, first, second = "tcp6", "::1", "fe80::1%lo0"
	}
	slow, err := net.Listen(network, net.JoinHostPort(first, "0"))
	if err != nil {
		t.Fatal(err)
	}
	defer slow.Close()
	_, port, _ := net.SplitHostPort(slow.Addr().String())
	fast, err := net.Listen(network, net.JoinHostPort(second, port))
	if err != nil {
		t.Fatal(err)
	}
	defer fast.Close()

	var mu sync.Mutex
	var attempts []string
	setTestViaOps(&testViaOps{prepare: func(addr string) bool {
		if addr != slow.Addr().String() && addr != fast.Addr().String() {
			return false
		}
		mu.Lock()
		attempts = append(attempts, addr)
		mu.Unlock()
		if addr == slow.Addr().String() {
			time.Sleep(600 * time.Millisecond)
		}
		return true
	}})
	defer setTestViaOps(nil)
	h := startNode(t, nodeJSON(t, t.TempDir(), true))
	defer testStop(h)
	ctx, cancel := context.WithTimeout(t.Context(), 1500*time.Millisecond)
	defer cancel()
	c, err := testNode(h).server.Dialer.DialContext(ctx, network, M.ParseSocksaddr(net.JoinHostPort("order.test", port)))
	if err != nil {
		t.Fatal(err)
	}
	defer c.Close()
	mu.Lock()
	defer mu.Unlock()
	got, want := c.RemoteAddr().String(), slow.Addr().String()
	if got != want || len(attempts) != 1 || attempts[0] != want {
		t.Fatalf("dialed %s, want only %s, attempts %v", got, want, attempts)
	}
}

func TestDirectSystemDialAndLookupHookKeepUnspecifiedFamily(t *testing.T) {
	testReset()
	ln, err := net.Listen("tcp4", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer ln.Close()
	_, port, _ := net.SplitHostPort(ln.Addr().String())
	h := startNode(t, nodeJSON(t, t.TempDir(), true))
	defer testStop(h)
	n := testNode(h)
	ctx, cancel := context.WithTimeout(t.Context(), 3*time.Second)
	defer cancel()
	checkDualHook(t, n)
	c, err := n.server.Dialer.DialContext(ctx, "tcp", M.ParseSocksaddr(net.JoinHostPort("dual.test", port)))
	if err != nil {
		t.Fatal(err)
	}
	c.Close()
}

func checkDualHook(t *testing.T, n *node) {
	t.Helper()
	before := testLookupCount()
	ips, err := n.server.LookupHook(t.Context(), "dual.test")
	if err != nil || len(ips) != 1 || !ips[0].IsLoopback() || testLookupCount() != before+1 {
		t.Fatalf("dual lookup = %v, %v, count %d", ips, err, testLookupCount()-before)
	}
}

func TestDirectSystemDialZonedIP(t *testing.T) {
	testReset()
	n := &node{cb: testCallbacks(), gate: newGate()}
	ctx, cancel := context.WithTimeout(t.Context(), time.Second)
	defer cancel()
	if c, _ := n.dial(ctx, "tcp6", "[::1%1]:0"); c != nil {
		c.Close()
	}
	if testLookupCount() != 0 {
		t.Fatal("scoped IP went through lookup")
	}
}

func TestDirectSystemDialFailureAndCancellation(t *testing.T) {
	testReset()
	n := &node{cb: testCallbacks(), gate: newGate()}
	for _, tc := range []struct{ network, target string }{{"tcp4", "missing.test:443"}, {"tcp6", "v4.test:443"}} {
		before := testLookupCount()
		if _, err := n.dial(t.Context(), tc.network, tc.target); err == nil || testLookupCount() != before+1 {
			t.Fatalf("%s returned %v, lookups %d", tc.target, err, testLookupCount()-before)
		}
	}
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	before := testLookupCount()
	if _, err := n.dial(ctx, "tcp", "relay.test:443"); !errors.Is(err, context.Canceled) || testLookupCount() != before {
		t.Fatalf("cancelled dial = %v", err)
	}
	if _, err := n.dial(t.Context(), "tcp", "invalid"); err == nil || testLookupCount() != before {
		t.Fatalf("malformed dial = %v", err)
	}
}

func TestViaSystemDialPreservesNamesAndRefusals(t *testing.T) {
	testReset()
	raw := strings.Replace(nodeJSON(t, t.TempDir(), true), "{", "{\"via\":true,", 1)
	ln, err := net.ListenTCP("tcp4", &net.TCPAddr{IP: net.IPv4(127, 0, 0, 1)})
	if err != nil {
		t.Fatal(err)
	}
	defer ln.Close()
	_, port, _ := net.SplitHostPort(ln.Addr().String())
	opened := make(chan string, 2)
	setTestViaOps(&testViaOps{open: func(_ int32, target string, _ int64) int64 {
		if strings.HasSuffix(target, ":"+port) {
			opened <- target
		}
		return -1
	}})
	defer setTestViaOps(nil)
	h := startNode(t, raw)
	defer testStop(h)
	n := testNode(h)
	checkDualHook(t, n)
	ctx, cancel := context.WithTimeout(t.Context(), 3*time.Second)
	defer cancel()
	for _, target := range []string{net.JoinHostPort("relay.test", port), ln.Addr().String()} {
		if _, err := n.server.Dialer.DialContext(ctx, "tcp", M.ParseSocksaddr(target)); !errors.Is(err, errViaFailed) {
			t.Fatalf("via dial = %v", err)
		}
		select {
		case got := <-opened:
			if got != target {
				t.Fatalf("via opened %q, want %q", got, target)
			}
		default:
			t.Fatal("via callback was bypassed")
		}
	}
	if err := ln.SetDeadline(time.Now().Add(50 * time.Millisecond)); err != nil {
		t.Fatal(err)
	}
	if c, err := ln.Accept(); err == nil {
		c.Close()
		t.Fatal("direct fallback after via refusal")
	} else if !errors.Is(err, os.ErrDeadlineExceeded) {
		t.Fatal(err)
	}
}
