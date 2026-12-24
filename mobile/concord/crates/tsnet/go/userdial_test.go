package main

import (
	"context"
	"errors"
	"net"
	"testing"

	"github.com/sagernet/tailscale/net/tsdial"
)

func TestAUserDialWithoutARouteTableUsesTheHostsDialer(t *testing.T) {
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer listener.Close()
	host := errors.New("the host's dialer")
	var asked string
	dialer := new(tsdial.Dialer)
	dialer.SetSystemDialer(func(_ context.Context, _, address string) (net.Conn, error) {
		asked = address
		return nil, host
	})
	conn, err := dialer.UserDial(context.Background(), "tcp", listener.Addr().String())
	if conn != nil {
		conn.Close()
	}
	if !errors.Is(err, host) || asked != listener.Addr().String() {
		t.Fatalf("the address was not dialed through the host's dialer: asked for %q, error %v", asked, err)
	}
}
