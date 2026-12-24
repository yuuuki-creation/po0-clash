//go:build ctstest

package main

import (
	"context"
	"errors"
	"net"
	"net/netip"
	"os"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/sagernet/wireguard-go/tun"
)

type stubTun struct {
	events chan tun.Event
	closed chan struct{}
	once   sync.Once
}

func newStubTun() *stubTun {
	return &stubTun{
		events: make(chan tun.Event, 1),
		closed: make(chan struct{}),
	}
}

func (s *stubTun) File() *os.File { return nil }
func (s *stubTun) Read([]byte, []tun.ReadPacket) (int, error) {
	<-s.closed
	return 0, os.ErrClosed
}
func (s *stubTun) Write(bufs [][]byte, offset int) (int, error) { return len(bufs), nil }
func (s *stubTun) MTU() (int, error)                            { return 1280, nil }
func (s *stubTun) Name() (string, error)                        { return "stub", nil }
func (s *stubTun) Events() <-chan tun.Event                     { return s.events }
func (s *stubTun) BatchSize() int                               { return 1 }
func (s *stubTun) Close() error {
	s.once.Do(func() {
		close(s.closed)
		close(s.events)
	})
	return nil
}

func TestViaPacketConnHostClosedReturnsNetErrClosed(t *testing.T) {
	setTestViaOps(&testViaOps{
		open:  func(flags int32, addr string, timeout int64) int64 { return 1 },
		read:  func(conn int64, buf []byte) (int64, string) { return testIoClosed, "" },
		write: func(conn int64, data []byte, to string) int64 { return testIoClosed },
		close: func(conn int64) {},
	})
	defer setTestViaOps(nil)

	c, err := testVia().dialTailnet(context.Background(), "udp", netip.MustParseAddrPort("100.64.0.2:53"))
	if err != nil {
		t.Fatal(err)
	}
	defer c.Close()
	if _, err := c.Read(make([]byte, 64)); !errors.Is(err, net.ErrClosed) {
		t.Fatalf("Read on host close = %v, want net.ErrClosed", err)
	}
	if _, err := c.Write([]byte("x")); !errors.Is(err, net.ErrClosed) {
		t.Fatalf("Write on host close = %v, want net.ErrClosed", err)
	}
}

func waitFor(t *testing.T, what string, done <-chan error) error {
	t.Helper()
	select {
	case err := <-done:
		return err
	case <-time.After(2 * time.Second):
		t.Fatalf("%s still waits", what)
		return nil
	}
}

func TestADialEndsWithItsContextAndDropsTheConn(t *testing.T) {
	var closed atomic.Int64
	setTestViaOps(&testViaOps{
		open:   func(flags int32, addr string, timeout int64) int64 { return 41 },
		status: func(conn int64) int64 { return testIoAgain },
		close:  func(conn int64) { closed.Store(conn) },
	})
	defer setTestViaOps(nil)

	ctx, cancel := context.WithCancel(context.Background())
	done := make(chan error, 1)
	go func() {
		_, err := testVia().dial(ctx, "tcp", "192.0.2.1:443")
		done <- err
	}()
	time.Sleep(20 * time.Millisecond)
	cancel()
	if err := waitFor(t, "a cancelled dial", done); !errors.Is(err, context.Canceled) {
		t.Fatalf("dial after cancel = %v, want context.Canceled", err)
	}
	if closed.Load() != 41 {
		t.Fatalf("closed conn %d, want 41", closed.Load())
	}
	if _, found := ends.Load(int64(41)); found {
		t.Fatal("a cancelled dial stays registered")
	}
}

func TestAFailedDialLeavesNothingBehind(t *testing.T) {
	var closed atomic.Int64
	setTestViaOps(&testViaOps{
		open:   func(flags int32, addr string, timeout int64) int64 { return 42 },
		status: func(conn int64) int64 { return testIoFailed },
		close:  func(conn int64) { closed.Store(conn) },
	})
	defer setTestViaOps(nil)

	if _, err := testVia().dial(context.Background(), "tcp", "192.0.2.1:443"); !errors.Is(err, errViaFailed) {
		t.Fatalf("dial = %v, want errViaFailed", err)
	}
	if closed.Load() != 42 {
		t.Fatalf("closed conn %d, want 42", closed.Load())
	}
	if _, found := ends.Load(int64(42)); found {
		t.Fatal("a failed dial stays registered")
	}
}

func TestADialGoesOnWhenConcordSaysItOpened(t *testing.T) {
	var opened atomic.Bool
	setTestViaOps(&testViaOps{
		open: func(flags int32, addr string, timeout int64) int64 { return 43 },
		status: func(conn int64) int64 {
			if opened.Load() {
				return 0
			}
			return testIoAgain
		},
		close: func(conn int64) {},
	})
	defer setTestViaOps(nil)

	done := make(chan error, 1)
	go func() {
		c, err := testVia().dial(context.Background(), "tcp", "192.0.2.1:443")
		if c != nil {
			c.Close()
		}
		done <- err
	}()
	time.Sleep(20 * time.Millisecond)
	opened.Store(true)
	testConnReady(43, false, true)
	if err := waitFor(t, "an opened dial", done); err != nil {
		t.Fatalf("dial = %v", err)
	}
}

func TestADeadlineAndCloseEndAReadConcordCannotServe(t *testing.T) {
	setTestViaOps(&testViaOps{
		open:  func(flags int32, addr string, timeout int64) int64 { return 44 },
		read:  func(conn int64, buf []byte) (int64, string) { return testIoAgain, "" },
		close: func(conn int64) {},
	})
	defer setTestViaOps(nil)

	c, err := testVia().dial(context.Background(), "tcp", "192.0.2.1:443")
	if err != nil {
		t.Fatal(err)
	}
	c.SetReadDeadline(time.Now().Add(30 * time.Millisecond))
	done := make(chan error, 1)
	go func() {
		_, err := c.Read(make([]byte, 8))
		done <- err
	}()
	if err := waitFor(t, "a read past its deadline", done); !errors.Is(err, os.ErrDeadlineExceeded) {
		t.Fatalf("read past its deadline = %v, want os.ErrDeadlineExceeded", err)
	}
	c.SetReadDeadline(time.Time{})
	go func() {
		_, err := c.Read(make([]byte, 8))
		done <- err
	}()
	time.Sleep(20 * time.Millisecond)
	c.Close()
	if err := waitFor(t, "a read on a closed conn", done); !errors.Is(err, net.ErrClosed) {
		t.Fatalf("read after Close = %v, want net.ErrClosed", err)
	}
}
