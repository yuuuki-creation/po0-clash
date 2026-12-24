//go:build ctstest

package main

import (
	"bytes"
	"net/netip"
	"testing"

	"github.com/sagernet/tailscale/net/packet"
	"github.com/sagernet/tailscale/net/tstun"
	"github.com/sagernet/tailscale/types/ipproto"
	"github.com/sagernet/tailscale/util/eventbus"
	"github.com/sagernet/tailscale/util/usermetric"
	"github.com/sagernet/wireguard-go/tun"
)

func TestARawPacketTheNodeInjectsReachesWireGuardWithoutNetstack(t *testing.T) {
	self4, peer4 := netip.MustParseAddr("100.64.0.1"), netip.MustParseAddr("100.64.0.2")
	self6, peer6 := netip.MustParseAddr("fd7a:115c:a1e0::1"), netip.MustParseAddr("fd7a:115c:a1e0::2")
	cases := map[string][]byte{
		"TSMP reject of an IPv4 SYN": packet.Generate(packet.TailscaleRejectedHeader{
			IPSrc:  self4,
			IPDst:  peer4,
			Src:    netip.AddrPortFrom(peer4, 40000),
			Dst:    netip.AddrPortFrom(self4, 22),
			Proto:  ipproto.TCP,
			Reason: packet.RejectedDueToACLs,
		}, nil),
		"TSMP ping over IPv6": packet.Generate(packet.IP6Header{
			IPProto: ipproto.TSMP,
			Src:     self6,
			Dst:     peer6,
		}, []byte{byte(packet.TSMPTypePing), 1, 2, 3, 4, 5, 6, 7, 8}),
	}
	for name, pkt := range cases {
		t.Run(name, func(t *testing.T) {
			bus := eventbus.New()
			t.Cleanup(bus.Close)
			dev := newStubTun()
			w := tstun.Wrap(t.Logf, dev, new(usermetric.Registry), bus)
			t.Cleanup(func() { w.Close() })
			w.Start()

			want := bytes.Clone(pkt)
			if err := w.InjectOutbound(pkt); err != nil {
				t.Fatalf("InjectOutbound: %v", err)
			}
			slab, packets := make([]byte, 2*65535), make([]tun.ReadPacket, 1)
			n, err := w.InjectionQueue().Read(slab, packets)
			if err != nil || n != 1 || packets[0].Size != len(want) {
				t.Fatalf("Read: n=%d, packet=%+v (want size %d), err=%v", n, packets[0], len(want), err)
			}
			if got := slab[packets[0].Offset : packets[0].Offset+packets[0].Size]; !bytes.Equal(got, want) {
				t.Fatalf("WireGuard read % x, want % x", got, want)
			}
		})
	}
}
