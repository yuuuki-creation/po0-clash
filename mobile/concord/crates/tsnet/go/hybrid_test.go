//go:build ctstest

package main

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"net"
	"net/netip"
	"slices"
	"strconv"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/sagernet/tailscale/tailcfg"
	"github.com/sagernet/tailscale/tailcfg/nodecap"
	"github.com/sagernet/tailscale/types/key"
	"github.com/sagernet/wireguard-go/conn"
	"github.com/sagernet/wireguard-go/device"
)

// wireGuardPeer is a wireguard-go device reached through a relay that records the size of
// every handshake initiation sent to it.
type wireGuardPeer struct {
	key      key.NodePrivate
	endpoint netip.AddrPort
	dev      *device.Device

	mu          sync.Mutex
	initiations []int
	delivered   [][]byte
}

type deliveringTun struct {
	*stubTun
	peer *wireGuardPeer
}

func (d deliveringTun) Write(bufs [][]byte, offset int) (int, error) {
	d.peer.mu.Lock()
	defer d.peer.mu.Unlock()
	for _, b := range bufs {
		d.peer.delivered = append(d.peer.delivered, bytes.Clone(b[offset:]))
	}
	return len(bufs), nil
}

func startWireGuardPeer(t *testing.T) *wireGuardPeer {
	t.Helper()
	p := &wireGuardPeer{key: key.NewNode()}
	p.dev = device.NewDevice(context.Background(), deliveringTun{newStubTun(), p},
		conn.NewDefaultBind(nil), device.NewLogger(device.LogLevelSilent, ""), 1)
	t.Cleanup(p.dev.Close)
	if err := p.dev.IpcSet("private_key=" + p.key.UntypedHexString() + "\nlisten_port=0\n"); err != nil {
		t.Fatal(err)
	}
	if err := p.dev.Up(); err != nil {
		t.Fatal(err)
	}
	state, err := p.dev.IpcGet()
	if err != nil {
		t.Fatal(err)
	}
	port := 0
	for line := range strings.Lines(state) {
		if v, ok := strings.CutPrefix(strings.TrimSpace(line), "listen_port="); ok {
			port, _ = strconv.Atoi(v)
		}
	}
	loopback := net.IPv4(127, 0, 0, 1)
	front, err := net.ListenUDP("udp4", &net.UDPAddr{IP: loopback})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { front.Close() })
	back, err := net.DialUDP("udp4", nil, &net.UDPAddr{IP: loopback, Port: port})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { back.Close() })
	p.endpoint = front.LocalAddr().(*net.UDPAddr).AddrPort()

	var node netip.AddrPort
	go func() {
		buf := make([]byte, 4096)
		for {
			n, from, err := front.ReadFromUDPAddrPort(buf)
			if err != nil {
				return
			}
			p.mu.Lock()
			node = from
			if n >= 4 && bytes.Equal(buf[:4], []byte{device.MessageInitiationType, 0, 0, 0}) {
				p.initiations = append(p.initiations, n)
			}
			p.mu.Unlock()
			back.Write(buf[:n])
		}
	}()
	go func() {
		buf := make([]byte, 4096)
		for {
			n, err := back.Read(buf)
			if err != nil {
				return
			}
			p.mu.Lock()
			to := node
			p.mu.Unlock()
			front.WriteToUDPAddrPort(buf[:n], to)
		}
	}()
	return p
}

func TestANodeHandshakesHybridWithExactlyThePeersThatSupportIt(t *testing.T) {
	for _, c := range []struct {
		name       string
		version    tailcfg.CapabilityVersion
		caps       tailcfg.NodeCapMap
		hybrid     bool
		initiation int
	}{
		{"a peer with hybrid handshakes", 152, nil, true, 1348},
		{"a peer from before hybrid handshakes", 151, nil, false, 148},
		{"a peer with hybrid handshakes turned off", 152, tailcfg.NodeCapMap{nodecap.DisableHybridHandshakes: nil}, false, 148},
	} {
		t.Run(c.name, func(t *testing.T) {
			peer := startWireGuardPeer(t)
			control := startFakeControl(t, "tskey-auth-test")
			prefixes := []netip.Prefix{netip.MustParsePrefix("100.64.0.2/32")}
			control.peers = []*tailcfg.Node{{
				ID:                2,
				StableID:          "n2",
				User:              1,
				Name:              "peer.fake.test.",
				Key:               peer.key.Public(),
				Addresses:         prefixes,
				AllowedIPs:        prefixes,
				Endpoints:         []netip.AddrPort{peer.endpoint},
				IsWireGuardOnly:   true,
				MachineAuthorized: true,
				Cap:               c.version,
				CapMap:            c.caps,
			}}
			config, err := json.Marshal(map[string]any{
				"hostname":        "test",
				"control_url":     control.server.URL,
				"auth_key":        "tskey-auth-test",
				"state_dir":       t.TempDir(),
				"state_in_memory": true,
				"ephemeral":       true,
			})
			if err != nil {
				t.Fatal(err)
			}

			testReset()
			h := startNode(t, string(config))
			defer stopAndWatch(t, h)
			var nodeKey key.NodePublic
			eventually(t, "the node to ask for its netmap", func() bool {
				nodeKey = control.nodeKey()
				return !nodeKey.IsZero()
			})
			if err := peer.dev.IpcSet(fmt.Sprintf("public_key=%s\nallowed_ip=100.64.0.1/32\nhybrid=%t\n",
				nodeKey.UntypedHexString(), c.hybrid)); err != nil {
				t.Fatal(err)
			}

			// buildTCPv4 is from .2 to .1; the node is .1, and swapping them keeps both checksums.
			syn := buildTCPv4(1, 0x02, nil)
			syn[15], syn[19] = syn[19], syn[15]
			nodesMu.Lock()
			n := nodes[h]
			nodesMu.Unlock()
			deadline := time.Now().Add(60 * time.Second)
			for {
				peer.mu.Lock()
				delivered := slices.ContainsFunc(peer.delivered, func(p []byte) bool { return bytes.Equal(p, syn) })
				initiations := slices.Clone(peer.initiations)
				peer.mu.Unlock()
				for _, size := range initiations {
					if size != c.initiation {
						t.Fatalf("the node sent a %d-byte handshake initiation, want %d", size, c.initiation)
					}
				}
				if delivered && len(initiations) > 0 {
					return
				}
				if time.Now().After(deadline) {
					t.Fatalf("no packet crossed the tunnel; initiations %v (failure: %s)", initiations, testLastFailure())
				}
				n.tun.push([][]byte{syn}, nil)
				time.Sleep(100 * time.Millisecond)
			}
		})
	}
}
