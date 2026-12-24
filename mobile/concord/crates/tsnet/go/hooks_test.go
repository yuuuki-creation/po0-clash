//go:build ctstest

package main

import (
	"context"
	"encoding/json"
	"net"
	"net/http"
	"net/http/httptest"
	"net/netip"
	"net/url"
	"strconv"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/sagernet/tailscale/health"
	"github.com/sagernet/tailscale/net/dns"
	"github.com/sagernet/tailscale/net/netmon"
	"github.com/sagernet/tailscale/net/tsdial"
	"github.com/sagernet/tailscale/tailcfg"
	"github.com/sagernet/tailscale/types/dnstype"
	"github.com/sagernet/tailscale/types/nettype"
	"github.com/sagernet/tailscale/util/dnsname"
	"github.com/sagernet/tailscale/util/eventbus"
	"golang.org/x/net/dns/dnsmessage"
)

// netcheck's HTTPS probe dials a relay as the session does, so only the upgrade tells them apart.
func TestADialerProxyCarriesTheDERPSession(t *testing.T) {
	const name, port = "derp.fake.invalid", "34443"
	for _, c := range []struct{ name, ipv4, ipv6, asked string }{
		{"by name when the map has no address", "", "", name},
		{"at the map's IPv4 address", "192.0.2.7", "none", "192.0.2.7"},
		{"at the map's IPv6 address", "none", "2001:db8::7", "2001:db8::7"},
	} {
		t.Run(c.name, func(t *testing.T) {
			upgraded := make(chan struct{}, 1)
			relay := httptest.NewTLSServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				if r.URL.Path == "/derp" && strings.EqualFold(r.Header.Get("Upgrade"), "DERP") {
					select {
					case upgraded <- struct{}{}:
					default:
					}
				}
				http.NotFound(w, r)
			}))
			t.Cleanup(func() {
				relay.CloseClientConnections()
				relay.Close()
			})
			number, err := strconv.Atoi(port)
			if err != nil {
				t.Fatal(err)
			}
			control := startFakeControl(t, "tskey-auth-test")
			control.derp = &tailcfg.DERPMap{
				OmitDefaultRegions: true,
				Regions: map[tailcfg.DERPRegionID]*tailcfg.DERPRegion{1: {
					RegionID:   1,
					RegionCode: "test",
					Nodes: []*tailcfg.DERPNode{{
						Name:             "1a",
						RegionID:         1,
						HostName:         name,
						IPv4:             c.ipv4,
						IPv6:             c.ipv6,
						STUNPort:         -1,
						DERPPort:         number,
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
			proxy.carry(net.JoinHostPort(c.asked, port), relay.Listener.Addr().String())
			h := startNode(t, viaNodeJSON(t, control.server.URL))
			defer stopAndWatch(t, h)

			select {
			case <-upgraded:
			case <-time.After(30 * time.Second):
				proxy.mu.Lock()
				defer proxy.mu.Unlock()
				t.Fatalf("the dialer-proxy carried no DERP upgrade to %s; streams it was asked for: %v", c.asked, proxy.streams)
			}
		})
	}
}

func TestTheTailnetsResolversAreQueriedThroughTheHostsUDPListener(t *testing.T) {
	server, err := net.ListenUDP("udp4", &net.UDPAddr{IP: net.IPv4(127, 0, 0, 1)})
	if err != nil {
		t.Fatal(err)
	}
	defer server.Close()
	answer := netip.MustParseAddr("192.0.2.7")
	var sources atomic.Value
	go func() {
		buf := make([]byte, 1500)
		for {
			n, from, err := server.ReadFromUDPAddrPort(buf)
			if err != nil {
				return
			}
			sources.Store(from.Port())
			var m dnsmessage.Message
			if m.Unpack(buf[:n]) != nil || len(m.Questions) != 1 {
				continue
			}
			m.Header.Response = true
			m.Additionals = nil
			m.Answers = []dnsmessage.Resource{{
				Header: dnsmessage.ResourceHeader{Name: m.Questions[0].Name, Type: dnsmessage.TypeA, Class: dnsmessage.ClassINET, TTL: 60},
				Body:   &dnsmessage.AResource{A: answer.As4()},
			}}
			if raw, err := m.Pack(); err == nil {
				server.WriteToUDPAddrPort(raw, from)
			}
		}
	}()

	var opened atomic.Value
	logf := func(string, ...any) {}
	bus := eventbus.New()
	t.Cleanup(bus.Close)
	monitor, err := netmon.New(bus, logf, netmon.Hooks{
		ListenPacket: func(context.Context, string, string) (nettype.PacketConn, error) {
			c, err := net.ListenUDP("udp4", &net.UDPAddr{IP: net.IPv4(127, 0, 0, 1)})
			if err != nil {
				return nil, err
			}
			opened.Store(uint16(c.LocalAddr().(*net.UDPAddr).Port))
			return c, nil
		},
	})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { monitor.Close() })
	dialer := tsdial.NewDialer(monitor)
	dialer.SetBus(bus)
	t.Cleanup(func() { dialer.Close() })
	manager := dns.NewManager(logf, &failingOSConfig{}, health.NewTracker(bus), dialer, nil, nil, "linux", bus)
	t.Cleanup(func() { manager.Down() })
	if err := manager.Set(dns.Config{
		AcceptDNS: true,
		Routes: map[dnsname.FQDN][]*dnstype.Resolver{
			"split.test.": {{Addr: server.LocalAddr().String()}},
		},
	}); err != nil {
		t.Fatal(err)
	}

	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	raw, err := manager.QueryTailnet(ctx, question(t, "host.split.test.", dnsmessage.TypeA), "udp", netip.MustParseAddrPort("100.64.0.1:5353"))
	if err != nil {
		t.Fatal(err)
	}
	var reply dnsmessage.Message
	if err := reply.Unpack(raw); err != nil || len(reply.Answers) != 1 {
		t.Fatalf("answer %+v, %v", reply, err)
	}
	port, _ := opened.Load().(uint16)
	if from, _ := sources.Load().(uint16); port == 0 || from != port {
		t.Fatalf("the query left from port %d, want the socket the host opened (%d)", from, port)
	}
}

func TestANodeTrustsTheRootsItIsGivenForItsControlServer(t *testing.T) {
	control := startFakeControl(t, "tskey-auth-test")
	secure := httptest.NewTLSServer(http.HandlerFunc(control.serve))
	t.Cleanup(func() {
		secure.CloseClientConnections()
		secure.Close()
	})
	config, err := json.Marshal(map[string]any{
		"hostname":        "test",
		"control_url":     secure.URL,
		"auth_key":        "tskey-auth-test",
		"state_dir":       t.TempDir(),
		"state_in_memory": true,
		"ephemeral":       true,
		"extra_root_cas":  [][]byte{secure.Certificate().Raw},
	})
	if err != nil {
		t.Fatal(err)
	}

	testReset()
	h := startNode(t, string(config))
	defer stopAndWatch(t, h)
	eventually(t, "the node to ask the control server for its netmap", func() bool {
		return !control.nodeKey().IsZero()
	})
}
