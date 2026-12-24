//go:build ctstest

package main

import (
	"context"
	"encoding/json"
	"net"
	"net/netip"
	"net/url"
	"slices"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/sagernet/tailscale/net/netmon"
	"github.com/sagernet/tailscale/net/portmapper/portmappertype"
	"github.com/sagernet/tailscale/tailcfg"
	"github.com/sagernet/tailscale/types/logger"
	"github.com/sagernet/tailscale/util/eventbus"
)

// dialerProxy stands in for Concord with a dialer-proxy that reaches upstream and cannot open a
// UDP association: it carries streams to upstream, records every other request and refuses it.
type dialerProxy struct {
	// routes maps each destination the proxy reaches to the address that answers for it.
	routes map[string]string

	mu       sync.Mutex
	streams  []string
	sessions []string
	prepared []string
	conns    map[int64]*carriedConn
	nextID   int64
}

type carriedConn struct {
	conn net.Conn
	mu   sync.Mutex
	got  []byte
	eof  bool
}

func startDialerProxy(t *testing.T, upstream string) *dialerProxy {
	t.Helper()
	p := &dialerProxy{routes: map[string]string{upstream: upstream}, conns: map[int64]*carriedConn{}, nextID: 1 << 40}
	setTestViaOps(&testViaOps{
		prepare: func(addr string) bool {
			p.mu.Lock()
			defer p.mu.Unlock()
			p.prepared = append(p.prepared, addr)
			return false
		},
		open:  p.open,
		read:  p.read,
		write: p.write,
		close: p.close,
	})
	t.Cleanup(func() {
		setTestViaOps(nil)
		p.mu.Lock()
		defer p.mu.Unlock()
		for _, c := range p.conns {
			c.conn.Close()
		}
	})
	return p
}

func (p *dialerProxy) carry(addr, to string) {
	p.mu.Lock()
	defer p.mu.Unlock()
	p.routes[addr] = to
}

func (p *dialerProxy) open(flags int32, addr string, _ int64) int64 {
	p.mu.Lock()
	if flags != 0 {
		p.sessions = append(p.sessions, addr)
		p.mu.Unlock()
		return 0
	}
	p.streams = append(p.streams, addr)
	to, ok := p.routes[addr]
	p.mu.Unlock()
	if !ok {
		return 0
	}
	conn, err := net.Dial("tcp", to)
	if err != nil {
		return 0
	}
	c := &carriedConn{conn: conn}
	p.mu.Lock()
	p.nextID++
	id := p.nextID
	p.conns[id] = c
	p.mu.Unlock()
	go func() {
		buf := make([]byte, 4096)
		for {
			n, err := conn.Read(buf)
			c.mu.Lock()
			c.got = append(c.got, buf[:n]...)
			c.eof = err != nil
			c.mu.Unlock()
			testConnReady(id, true, false)
			if err != nil {
				return
			}
		}
	}()
	return id
}

func (p *dialerProxy) find(id int64) *carriedConn {
	p.mu.Lock()
	defer p.mu.Unlock()
	return p.conns[id]
}

func (p *dialerProxy) read(id int64, buf []byte) (int64, string) {
	c := p.find(id)
	if c == nil {
		return testIoClosed, ""
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	if len(c.got) == 0 {
		if c.eof {
			return 0, ""
		}
		return testIoAgain, ""
	}
	n := copy(buf, c.got)
	c.got = c.got[n:]
	return int64(n), ""
}

func (p *dialerProxy) write(id int64, data []byte, _ string) int64 {
	c := p.find(id)
	if c == nil {
		return testIoClosed
	}
	n, err := c.conn.Write(data)
	if err != nil {
		return testIoFailed
	}
	return int64(n)
}

func (p *dialerProxy) close(id int64) {
	p.mu.Lock()
	c := p.conns[id]
	delete(p.conns, id)
	p.mu.Unlock()
	if c != nil {
		c.conn.Close()
	}
}

func (p *dialerProxy) asked(addr string) bool {
	p.mu.Lock()
	defer p.mu.Unlock()
	return slices.Contains(p.streams, addr)
}

func (p *dialerProxy) preparedUnspecified() bool {
	p.mu.Lock()
	defer p.mu.Unlock()
	return slices.ContainsFunc(p.prepared, func(addr string) bool {
		host, _, err := net.SplitHostPort(addr)
		if err != nil {
			return false
		}
		if host == "" {
			return true
		}
		ip, err := netip.ParseAddr(host)
		return err == nil && ip.IsUnspecified()
	})
}

func countingListener(t *testing.T) (net.Listener, *atomic.Int64) {
	t.Helper()
	ln, err := net.Listen("tcp4", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { ln.Close() })
	accepted := new(atomic.Int64)
	go func() {
		for {
			c, err := ln.Accept()
			if err != nil {
				return
			}
			accepted.Add(1)
			c.Close()
		}
	}()
	return ln, accepted
}

func viaNodeJSON(t *testing.T, controlURL string) string {
	t.Helper()
	raw, err := json.Marshal(map[string]any{
		"hostname":        "test",
		"control_url":     controlURL,
		"auth_key":        "tskey-auth-test",
		"state_dir":       t.TempDir(),
		"state_in_memory": true,
		"ephemeral":       true,
		"via":             true,
	})
	if err != nil {
		t.Fatal(err)
	}
	return string(raw)
}

func TestADialerProxyCarriesControlAndDERPAndTheDeviceCarriesUDP(t *testing.T) {
	derp, direct := countingListener(t)
	derpAddr := derp.Addr().(*net.TCPAddr)
	control := startFakeControl(t, "tskey-auth-test")
	control.derp = &tailcfg.DERPMap{
		OmitDefaultRegions: true,
		Regions: map[tailcfg.DERPRegionID]*tailcfg.DERPRegion{1: {
			RegionID:   1,
			RegionCode: "test",
			Nodes: []*tailcfg.DERPNode{{
				Name:             "1a",
				RegionID:         1,
				HostName:         "derp.fake.test",
				IPv4:             "127.0.0.1",
				IPv6:             "none",
				STUNPort:         -1,
				DERPPort:         derpAddr.Port,
				InsecureForTests: true,
			}},
		}},
	}
	controlURL, err := url.Parse(control.server.URL)
	if err != nil {
		t.Fatal(err)
	}

	testReset()
	proxy := startDialerProxy(t, controlURL.Host)
	h := startNode(t, viaNodeJSON(t, control.server.URL))
	defer stopAndWatch(t, h)

	deadline := time.Now().Add(30 * time.Second)
	for !proxy.asked(controlURL.Host) || !proxy.asked(derpAddr.String()) {
		if testFailedEvents() != 0 {
			t.Fatalf("the node did not start: %s", testLastFailure())
		}
		if time.Now().After(deadline) {
			proxy.mu.Lock()
			t.Fatalf("streams asked of the dialer-proxy: %v, want control %s and DERP %s", proxy.streams, controlURL.Host, derpAddr)
		}
		time.Sleep(10 * time.Millisecond)
	}
	if !proxy.preparedUnspecified() {
		t.Errorf("no UDP socket was bound on the device; prepared %v", proxy.prepared)
	}
	proxy.mu.Lock()
	sessions := slices.Clone(proxy.sessions)
	proxy.mu.Unlock()
	if len(sessions) != 0 {
		t.Errorf("UDP sessions asked of the dialer-proxy: %v", sessions)
	}
	if n := direct.Load(); n != 0 {
		t.Errorf("%d connections reached DERP without the dialer-proxy", n)
	}
}

func TestPortMappingUnderADialerProxyDialsTheGatewayFromTheDevice(t *testing.T) {
	gateway, err := net.Listen("tcp4", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer gateway.Close()
	original, ok := portmappertype.HookNewPortMapper.GetOk()
	if !ok {
		t.Fatal("the portmapper is not linked")
	}
	monitors := make(chan *netmon.Monitor, 1)
	t.Cleanup(portmappertype.HookNewPortMapper.SetForTest(func(logf logger.Logf, bus *eventbus.Bus, mon *netmon.Monitor, disableUPnP, onlyTCP443 func() bool) portmappertype.Client {
		select {
		case monitors <- mon:
		default:
		}
		return original(logf, bus, mon, disableUPnP, onlyTCP443)
	}))

	testReset()
	proxy := startDialerProxy(t, "")
	h := startNode(t, viaNodeJSON(t, deadControl))
	defer stopAndWatch(t, h)

	var dial func(context.Context, string, string) (net.Conn, error)
	select {
	case mon := <-monitors:
		dial = mon.Hooks().PortMapDialer
	case <-time.After(10 * time.Second):
		t.Fatalf("the node made no portmapper (failure: %s)", testLastFailure())
	}
	if dial == nil {
		t.Fatal("the node gave its portmapper no dialer of its own")
	}
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	addr := gateway.Addr().String()
	conn, err := dial(ctx, "tcp", addr)
	if proxy.asked(addr) {
		t.Fatal("the gateway was dialed through the dialer-proxy")
	}
	if err != nil {
		t.Fatal(err)
	}
	conn.Close()
}
