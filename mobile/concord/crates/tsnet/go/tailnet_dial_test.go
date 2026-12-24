//go:build ctstest

package main

import (
	"encoding/binary"
	"net/netip"
	"sync"
	"testing"

	"github.com/sagernet/tailscale/net/dns"
	"github.com/sagernet/tailscale/types/dnstype"
	"github.com/sagernet/tailscale/util/dnsname"
	"golang.org/x/net/dns/dnsmessage"
)

const (
	testConnDatagram = 1
	testConnTailnet  = 2
)

// tailnetResolver is Concord's side of the connections to a resolver in the tailnet, which
// answers over `transport` alone: UDP then refuses streams, TCP says nothing to datagrams.
type tailnetResolver struct {
	transport string
	at        netip.AddrPort

	mu    sync.Mutex
	next  int64
	conns map[int64]*resolverConn
}

type resolverConn struct {
	datagram bool
	replies  chan []byte
	// pending holds what a stream's writer sent so far, rest what its reader has yet to take.
	pending []byte
	rest    []byte
	closed  chan struct{}
	once    sync.Once
}

func (r *tailnetResolver) conn(id int64) *resolverConn {
	r.mu.Lock()
	defer r.mu.Unlock()
	return r.conns[id]
}

func (r *tailnetResolver) ops() *testViaOps {
	return &testViaOps{
		open: func(flags int32, addr string, timeout int64) int64 {
			datagram := flags&testConnDatagram != 0
			if flags&testConnTailnet == 0 || addr != r.at.String() || (r.transport == "udp" && !datagram) {
				return 0
			}
			r.mu.Lock()
			defer r.mu.Unlock()
			r.next++
			r.conns[r.next] = &resolverConn{datagram: datagram, replies: make(chan []byte, 1), closed: make(chan struct{})}
			return r.next
		},
		write: func(id int64, data []byte, to string) int64 {
			c := r.conn(id)
			if c == nil {
				return testIoClosed
			}
			query := data
			if !c.datagram {
				c.pending = append(c.pending, data...)
				if len(c.pending) < 2 || len(c.pending) < 2+int(binary.BigEndian.Uint16(c.pending)) {
					return int64(len(data))
				}
				query, c.pending = c.pending[2:], nil
			} else if r.transport != "udp" || to != r.at.String() {
				return int64(len(data))
			}
			var msg dnsmessage.Message
			if msg.Unpack(query) != nil {
				return int64(len(data))
			}
			q := msg.Questions[0]
			msg.Header.Response = true
			msg.Answers = []dnsmessage.Resource{{
				Header: dnsmessage.ResourceHeader{Name: q.Name, Type: q.Type, Class: q.Class, TTL: 60},
				Body:   &dnsmessage.AResource{A: [4]byte{10, 1, 0, 9}},
			}}
			msg.Additionals = nil
			reply, err := msg.Pack()
			if err != nil {
				return testIoFailed
			}
			if !c.datagram {
				reply = append(binary.BigEndian.AppendUint16(nil, uint16(len(reply))), reply...)
			}
			c.replies <- reply
			return int64(len(data))
		},
		read: func(id int64, buf []byte) (int64, string) {
			c := r.conn(id)
			if c == nil {
				return testIoClosed, ""
			}
			if c.datagram {
				select {
				case reply := <-c.replies:
					return int64(copy(buf, reply)), r.at.String()
				case <-c.closed:
					return testIoClosed, ""
				}
			}
			if len(c.rest) == 0 {
				select {
				case c.rest = <-c.replies:
				case <-c.closed:
					return testIoClosed, ""
				}
			}
			n := copy(buf, c.rest)
			c.rest = c.rest[n:]
			return int64(n), ""
		},
		close: func(id int64) {
			if c := r.conn(id); c != nil {
				c.once.Do(func() { close(c.closed) })
			}
		},
	}
}

func TestASplitResolverInTheTailnetIsAskedThroughConcord(t *testing.T) {
	for _, transport := range []string{"udp", "tcp"} {
		t.Run(transport, func(t *testing.T) {
			resolver := &tailnetResolver{
				transport: transport,
				at:        netip.MustParseAddrPort("100.64.0.9:53"),
				conns:     map[int64]*resolverConn{},
			}
			t.Cleanup(func() { setTestViaOps(nil) })
			_, n, manager := startDNSNode(t)
			setTestViaOps(resolver.ops())
			// A node without a control server has no peers to make this true.
			n.server.Sys().Dialer.Get().UseNetstackForIP = func(ip netip.Addr) bool {
				return ip == resolver.at.Addr()
			}
			if err := manager.Set(dns.Config{
				AcceptDNS: true,
				Routes: map[dnsname.FQDN][]*dnstype.Resolver{
					"corp.example.": {{Addr: resolver.at.String()}},
				},
			}); err != nil {
				t.Fatal(err)
			}
			answer := answerOf(t, n, "db.corp.example.", dnsmessage.TypeA)
			if len(answer.Answers) != 1 || answer.Answers[0].Body.(*dnsmessage.AResource).A != [4]byte{10, 1, 0, 9} {
				t.Fatalf("over %s: %+v", transport, answer)
			}
		})
	}
}
