// Copyright (c) Tailscale Inc & contributors
// SPDX-License-Identifier: BSD-3-Clause

// Concord: what tsnet needs of this package when netstack is left out. Nothing is intercepted and
// nothing can be dialed or listened on; tsnet.Server.TailnetDial makes the node's own dials.
//
//go:build ts_omit_netstack

package netstack

import (
	"context"
	"errors"
	"net"
	"net/netip"

	"github.com/sagernet/tailscale/net/dns"
	"github.com/sagernet/tailscale/net/tstun"
	"github.com/sagernet/tailscale/proxymap"
	"github.com/sagernet/tailscale/types/logger"
	"github.com/sagernet/tailscale/types/netmap"
	"github.com/sagernet/tailscale/types/nettype"
	"github.com/sagernet/tailscale/types/views"
)

var errOmitted = errors.New("netstack is left out of this build")

type Impl struct {
	ProcessLocalIPs              bool
	ProcessSubnets               bool
	CheckLocalTransportEndpoints bool
	Handler                      any
	HasListenerForDestination    func(protocol uint8, destination netip.AddrPort) bool
	GetTCPHandlerForFlow         func(src, dst netip.AddrPort) (handler func(net.Conn), intercept bool)
	GetUDPHandlerForFlow         func(src, dst netip.AddrPort) (handler func(nettype.ConnPacketConn), intercept bool)
}

func Create(logger.Logf, *tstun.Wrapper, *dns.Manager, *proxymap.Mapper, func() struct{}) (*Impl, error) {
	return &Impl{}, nil
}

func (*Impl) Start(any) error                                  { return nil }
func (*Impl) Close() error                                     { return nil }
func (*Impl) UpdateNetstackIPs(*netmap.NetworkMap)             {}
func (*Impl) UpdateIPServiceMappings(netmap.IPServiceMappings) {}
func (*Impl) UpdateActiveVIPServices(views.Slice[string])      {}

func (*Impl) DialContextTCPWithBind(context.Context, netip.Addr, netip.AddrPort) (net.Conn, error) {
	return nil, errOmitted
}

func (*Impl) DialContextUDPWithBind(context.Context, netip.Addr, netip.AddrPort) (net.Conn, error) {
	return nil, errOmitted
}

func (*Impl) ListenPacket(string, string) (net.PacketConn, error) { return nil, errOmitted }
func (*Impl) ListenTCP(string, string) (net.Listener, error)      { return nil, errOmitted }
