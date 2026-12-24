//go:build ctstest

package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"net/netip"
	"slices"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/sagernet/tailscale/health"
	"github.com/sagernet/tailscale/ipn"
	"github.com/sagernet/tailscale/net/dns"
	"github.com/sagernet/tailscale/net/netmon"
	"github.com/sagernet/tailscale/net/tsdial"
	"github.com/sagernet/tailscale/types/dnstype"
	"github.com/sagernet/tailscale/util/dnsname"
	"github.com/sagernet/tailscale/util/eventbus"
	"golang.org/x/net/dns/dnsmessage"
)

const typeHTTPS = dnsmessage.Type(65)

// nameserver answers every question on a loopback port, an A question with `addr` and any
// other with a record of the type asked, and counts what it was asked.
func nameserver(t *testing.T, addr [4]byte) (string, *atomic.Int64) {
	t.Helper()
	conn, err := net.ListenUDP("udp4", &net.UDPAddr{IP: net.IPv4(127, 0, 0, 1)})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { conn.Close() })
	asked := new(atomic.Int64)
	go func() {
		buf := make([]byte, 1500)
		for {
			n, from, err := conn.ReadFromUDP(buf)
			if err != nil {
				return
			}
			var parser dnsmessage.Parser
			header, err := parser.Start(buf[:n])
			if err != nil {
				continue
			}
			q, err := parser.Question()
			if err != nil {
				continue
			}
			asked.Add(1)
			header.Response = true
			builder := dnsmessage.NewBuilder(nil, header)
			builder.StartQuestions()
			builder.Question(q)
			builder.StartAnswers()
			record := dnsmessage.ResourceHeader{Name: q.Name, Type: q.Type, Class: q.Class, TTL: 60}
			if q.Type == dnsmessage.TypeA {
				builder.AResource(record, dnsmessage.AResource{A: addr})
			} else {
				builder.UnknownResource(record, dnsmessage.UnknownResource{Type: q.Type, Data: []byte{0, 1, 0}})
			}
			if answer, err := builder.Finish(); err == nil {
				conn.WriteToUDP(answer, from)
			}
		}
	}()
	return conn.LocalAddr().String(), asked
}

func question(t *testing.T, name string, kind dnsmessage.Type) []byte {
	t.Helper()
	msg := dnsmessage.Message{
		Header:    dnsmessage.Header{ID: 0x1dea, RecursionDesired: true},
		Questions: []dnsmessage.Question{{Name: dnsmessage.MustNewName(name), Type: kind, Class: dnsmessage.ClassINET}},
	}
	raw, err := msg.Pack()
	if err != nil {
		t.Fatal(err)
	}
	return raw
}

func answerOf(t *testing.T, n *node, name string, kind dnsmessage.Type) dnsmessage.Message {
	t.Helper()
	raw, err := n.queryDNS(question(t, name, kind))
	if err != nil {
		t.Fatalf("%s: %v", name, err)
	}
	var answer dnsmessage.Message
	if err := answer.Unpack(raw); err != nil {
		t.Fatalf("%s: %v", name, err)
	}
	if answer.ID != 0x1dea {
		t.Fatalf("%s answered as %#x", name, answer.ID)
	}
	return answer
}

// The node's own query entry, over the DNS manager of a started node: what a split route
// holds is asked of its servers whatever the record type, what the node answers itself is
// answered, and a name of neither is not sent to the tailnet's default resolvers.
func TestAQueryStaysWithWhatTheTailnetHoldsAndNeverReachesItsDefaultResolvers(t *testing.T) {
	split, splitAsked := nameserver(t, [4]byte{10, 1, 0, 9})
	fallback, fallbackAsked := nameserver(t, [4]byte{203, 0, 113, 9})
	cfg := dns.Config{
		AcceptDNS:        true,
		DefaultResolvers: []*dnstype.Resolver{{Addr: fallback}},
		Routes: map[dnsname.FQDN][]*dnstype.Resolver{
			"corp.example.": {{Addr: split}},
			"tail.example.": nil,
		},
		SearchDomains: []dnsname.FQDN{"unheld.example.", "corp.example."},
		Hosts:         map[dnsname.FQDN][]netip.Addr{"phone.tail.example.": {netip.MustParseAddr("100.64.0.2")}},
	}

	testReset()
	h := startNode(t, nodeJSON(t, "", true))
	n := testNode(h)
	<-n.startDone
	manager, ok := n.server.Sys().DNSManager.GetOK()
	if !n.started || !ok {
		stopAndWatch(t, h)
		t.Fatalf("the node did not start: %s", testLastFailure())
	}
	if err := manager.Set(cfg); err != nil {
		stopAndWatch(t, h)
		t.Fatal(err)
	}

	https := answerOf(t, n, "svc.corp.example.", typeHTTPS)
	if len(https.Answers) != 1 || https.Answers[0].Header.Type != typeHTTPS {
		stopAndWatch(t, h)
		t.Fatalf("an HTTPS record under a split route: %+v", https)
	}
	routed := answerOf(t, n, "db.corp.example.", dnsmessage.TypeA)
	if len(routed.Answers) != 1 || routed.Answers[0].Body.(*dnsmessage.AResource).A != [4]byte{10, 1, 0, 9} {
		stopAndWatch(t, h)
		t.Fatalf("an address under a split route: %+v", routed)
	}
	if splitAsked.Load() != 2 {
		stopAndWatch(t, h)
		t.Fatalf("the split route's server was asked %d times", splitAsked.Load())
	}
	own := answerOf(t, n, "phone.tail.example.", dnsmessage.TypeA)
	if len(own.Answers) != 1 || own.Answers[0].Body.(*dnsmessage.AResource).A != [4]byte{100, 64, 0, 2} {
		stopAndWatch(t, h)
		t.Fatalf("a name the node answers itself: %+v", own)
	}
	for _, name := range []string{"db.unheld.example.", "example.com.", "gone.tail.example."} {
		if got := answerOf(t, n, name, dnsmessage.TypeA); got.RCode != dnsmessage.RCodeNameError || len(got.Answers) != 0 {
			stopAndWatch(t, h)
			t.Fatalf("%s: %+v", name, got)
		}
	}
	if fallbackAsked.Load() != 0 {
		stopAndWatch(t, h)
		t.Fatalf("the default resolvers were asked %d times", fallbackAsked.Load())
	}
	stopAndWatch(t, h)
}

func startDNSNode(t *testing.T) (int64, *node, *dns.Manager) {
	t.Helper()
	testReset()
	h := startNode(t, nodeJSON(t, "", true))
	t.Cleanup(func() { stopAndWatch(t, h) })
	n := testNode(h)
	<-n.startDone
	manager, ok := n.server.Sys().DNSManager.GetOK()
	if !n.started || !ok {
		t.Fatalf("the node did not start: %s", testLastFailure())
	}
	return h, n, manager
}

func TestSplitRouteSharingDefaultServerAddressStaysIsolated(t *testing.T) {
	shared, sharedAsked := nameserver(t, [4]byte{10, 2, 0, 5})
	defaultSentinel, defaultSentinelAsked := nameserver(t, [4]byte{203, 0, 113, 99})
	_, n, manager := startDNSNode(t)
	var splitSchemeHits, defaultSchemeHits atomic.Int64
	if err := manager.Resolver().RegisterCustomScheme("splitobs", func(string) (string, error) {
		splitSchemeHits.Add(1)
		return shared, nil
	}); err != nil {
		t.Fatal(err)
	}
	if err := manager.Resolver().RegisterCustomScheme("defobs", func(string) (string, error) {
		defaultSchemeHits.Add(1)
		return shared, nil
	}); err != nil {
		t.Fatal(err)
	}

	// Part A1 (§13.2(b)(1)): identical single-server DefaultResolvers and split Routes ([shared] vs [shared])
	// must still serve the explicit split route and reject unheld domains without touching default resolvers.
	identicalCfg := dns.Config{
		AcceptDNS:        true,
		DefaultResolvers: []*dnstype.Resolver{{Addr: shared}},
		Routes: map[dnsname.FQDN][]*dnstype.Resolver{
			"corp.example.": {{Addr: shared}},
		},
	}
	if err := manager.Set(identicalCfg); err != nil {
		t.Fatal(err)
	}
	routedIdentical := answerOf(t, n, "svc.corp.example.", dnsmessage.TypeA)
	if len(routedIdentical.Answers) != 1 || routedIdentical.Answers[0].Body.(*dnsmessage.AResource).A != [4]byte{10, 2, 0, 5} {
		t.Fatalf("identical [shared] vs [shared] split route: %+v", routedIdentical)
	}
	if sharedAsked.Load() != 1 {
		t.Fatalf("identical split route sharedAsked=%d, want 1", sharedAsked.Load())
	}
	if got := answerOf(t, n, "example.com.", dnsmessage.TypeA); got.RCode != dnsmessage.RCodeNameError || len(got.Answers) != 0 {
		t.Fatalf("identical split route unheld name: %+v", got)
	}
	if sharedAsked.Load() != 1 {
		t.Fatalf("identical default resolver leaked: sharedAsked=%d, want 1", sharedAsked.Load())
	}

	// Part A2: DefaultResolvers puts a sentinel ahead of the shared address; if QueryTailnet
	// ever fell through to ".", defaultSentinel would answer [203,0,113,99] and increment its counter.
	cfg := dns.Config{
		AcceptDNS: true,
		DefaultResolvers: []*dnstype.Resolver{
			{Addr: defaultSentinel},
			{Addr: shared},
		},
		Routes: map[dnsname.FQDN][]*dnstype.Resolver{
			"corp.example.": {{Addr: shared}},
		},
	}
	if err := manager.Set(cfg); err != nil {
		t.Fatal(err)
	}
	routed := answerOf(t, n, "svc.corp.example.", dnsmessage.TypeA)
	if len(routed.Answers) != 1 || routed.Answers[0].Body.(*dnsmessage.AResource).A != [4]byte{10, 2, 0, 5} {
		t.Fatalf("split route sharing default server: %+v", routed)
	}
	if sharedAsked.Load() != 2 || defaultSentinelAsked.Load() != 0 {
		t.Fatalf("shared=%d defaultSentinel=%d, want 2 and 0", sharedAsked.Load(), defaultSentinelAsked.Load())
	}
	if got := answerOf(t, n, "example.com.", dnsmessage.TypeA); got.RCode != dnsmessage.RCodeNameError || len(got.Answers) != 0 {
		t.Fatalf("unheld name: %+v", got)
	}
	if sharedAsked.Load() != 2 || defaultSentinelAsked.Load() != 0 {
		t.Fatalf("default resolver path leaked: shared=%d defaultSentinel=%d", sharedAsked.Load(), defaultSentinelAsked.Load())
	}

	// Part B: Distinct custom schemes both resolving to the identical shared server address
	// prove at the forwarder resolution point that QueryTailnet only expands the split route.
	schemeCfg := dns.Config{
		AcceptDNS:        true,
		DefaultResolvers: []*dnstype.Resolver{{Addr: "defobs://shared"}},
		Routes: map[dnsname.FQDN][]*dnstype.Resolver{
			"corp.example.": {{Addr: "splitobs://shared"}},
		},
	}
	if err := manager.Set(schemeCfg); err != nil {
		t.Fatal(err)
	}
	splitBefore, defBefore := splitSchemeHits.Load(), defaultSchemeHits.Load()
	routed2 := answerOf(t, n, "svc.corp.example.", dnsmessage.TypeA)
	if len(routed2.Answers) != 1 || routed2.Answers[0].Body.(*dnsmessage.AResource).A != [4]byte{10, 2, 0, 5} {
		t.Fatalf("split scheme route: %+v", routed2)
	}
	if sharedAsked.Load() != 3 {
		t.Fatalf("shared server asked %d times, want 3", sharedAsked.Load())
	}
	if splitSchemeHits.Load() <= splitBefore || defaultSchemeHits.Load() != defBefore {
		t.Fatalf("scheme hits delta: split=%d default=%d", splitSchemeHits.Load()-splitBefore, defaultSchemeHits.Load()-defBefore)
	}

	// Part C: Dropping the split route while keeping the identical-address default resolver must
	// stop svc.corp.example. from reaching shared.
	onlyDefault := dns.Config{
		AcceptDNS:        true,
		DefaultResolvers: []*dnstype.Resolver{{Addr: shared}},
	}
	if err := manager.Set(onlyDefault); err != nil {
		t.Fatal(err)
	}
	if got := answerOf(t, n, "svc.corp.example.", dnsmessage.TypeA); got.RCode != dnsmessage.RCodeNameError || len(got.Answers) != 0 {
		t.Fatalf("after removing split route: %+v", got)
	}
	if sharedAsked.Load() != 3 {
		t.Fatalf("removing split route fell through to identical-address default resolver: %d queries", sharedAsked.Load())
	}
}

func blockingNameserver(t *testing.T, addr [4]byte) (string, *atomic.Int64, <-chan struct{}, chan struct{}) {
	t.Helper()
	conn, err := net.ListenUDP("udp4", &net.UDPAddr{IP: net.IPv4(127, 0, 0, 1)})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = conn.Close() })
	asked := new(atomic.Int64)
	entered := make(chan struct{})
	release := make(chan struct{})
	var enterOnce sync.Once
	go func() {
		buf := make([]byte, 4096)
		for {
			n, from, err := conn.ReadFromUDP(buf)
			if err != nil {
				return
			}
			asked.Add(1)
			enterOnce.Do(func() { close(entered) })
			<-release
			var msg dnsmessage.Message
			if msg.Unpack(buf[:n]) != nil || len(msg.Questions) == 0 {
				continue
			}
			q := msg.Questions[0]
			reply := dnsmessage.Message{
				Header:    dnsmessage.Header{ID: msg.ID, Response: true, RCode: dnsmessage.RCodeSuccess},
				Questions: msg.Questions,
				Answers: []dnsmessage.Resource{{
					Header: dnsmessage.ResourceHeader{Name: q.Name, Type: dnsmessage.TypeA, Class: dnsmessage.ClassINET, TTL: 60},
					Body:   &dnsmessage.AResource{A: addr},
				}},
			}
			if raw, err := reply.Pack(); err == nil {
				_, _ = conn.WriteToUDP(raw, from)
			}
		}
	}()
	return conn.LocalAddr().String(), asked, entered, release
}

func TestConcurrentConfigRemovalNeverLeaksToDefaultResolvers(t *testing.T) {
	blockedSplit, blockedAsked, entered, release := blockingNameserver(t, [4]byte{10, 3, 0, 8})
	split, _ := nameserver(t, [4]byte{10, 3, 0, 9})
	fallback, fallbackAsked := nameserver(t, [4]byte{203, 0, 113, 19})
	_, n, manager := startDNSNode(t)

	withBlocked := dns.Config{
		AcceptDNS:        true,
		DefaultResolvers: []*dnstype.Resolver{{Addr: fallback}},
		Routes: map[dnsname.FQDN][]*dnstype.Resolver{
			"corp.example.": {{Addr: blockedSplit}},
			"tail.example.": nil,
		},
		Hosts: map[dnsname.FQDN][]netip.Addr{
			"phone.tail.example.": {netip.MustParseAddr("100.64.0.2")},
		},
	}
	onlyDefault := dns.Config{
		AcceptDNS:        true,
		DefaultResolvers: []*dnstype.Resolver{{Addr: fallback}},
	}
	if err := manager.Set(withBlocked); err != nil {
		t.Fatal(err)
	}

	// Barrier-synchronized in-flight removal: hold the split query at the upstream, remove the
	// split route while it is mid-flight, then release and confirm zero default-resolver hits.
	inFlightDone := make(chan struct {
		msg dnsmessage.Message
		err error
	}, 1)
	go func() {
		raw, err := n.queryDNS(question(t, "db.corp.example.", dnsmessage.TypeA))
		var msg dnsmessage.Message
		if err == nil {
			err = msg.Unpack(raw)
		}
		inFlightDone <- struct {
			msg dnsmessage.Message
			err error
		}{msg, err}
	}()
	select {
	case <-entered:
	case <-time.After(3 * time.Second):
		t.Fatal("in-flight split query never reached split nameserver")
	}
	if err := manager.Set(onlyDefault); err != nil {
		t.Fatal(err)
	}
	close(release)
	res := <-inFlightDone
	if res.err != nil || len(res.msg.Answers) != 1 || res.msg.Answers[0].Body.(*dnsmessage.AResource).A != [4]byte{10, 3, 0, 8} {
		t.Fatalf("in-flight query across removal: err=%v msg=%+v", res.err, res.msg)
	}
	if blockedAsked.Load() != 1 || fallbackAsked.Load() != 0 {
		t.Fatalf("in-flight removal counts: split=%d fallback=%d", blockedAsked.Load(), fallbackAsked.Load())
	}
	if after := answerOf(t, n, "db.corp.example.", dnsmessage.TypeA); after.RCode != dnsmessage.RCodeNameError || len(after.Answers) != 0 {
		t.Fatalf("query after removal: %+v", after)
	}

	withRoutes := dns.Config{
		AcceptDNS:        true,
		DefaultResolvers: []*dnstype.Resolver{{Addr: fallback}},
		Routes: map[dnsname.FQDN][]*dnstype.Resolver{
			"corp.example.": {{Addr: split}},
			"tail.example.": nil,
		},
		Hosts: map[dnsname.FQDN][]netip.Addr{
			"phone.tail.example.": {netip.MustParseAddr("100.64.0.2")},
		},
	}
	if err := manager.Set(withRoutes); err != nil {
		t.Fatal(err)
	}

	names := []string{"db.corp.example.", "phone.tail.example.", "gone.tail.example.", "example.com."}
	var started sync.WaitGroup
	started.Add(len(names))
	stop := make(chan struct{})
	errCh := make(chan error, len(names)+1)
	var wg sync.WaitGroup
	for _, target := range names {
		wg.Add(1)
		go func(qname string) {
			defer wg.Done()
			var startedOnce sync.Once
			defer startedOnce.Do(started.Done)
			q := question(t, qname, dnsmessage.TypeA)
			for {
				if _, err := n.queryDNS(q); err != nil {
					select {
					case errCh <- fmt.Errorf("%s: %w", qname, err):
					default:
					}
					return
				}
				startedOnce.Do(started.Done)
				select {
				case <-stop:
					return
				default:
				}
			}
		}(target)
	}
	started.Wait()
	for i := 0; i < 60; i++ {
		next := onlyDefault
		if i%2 == 1 {
			next = withRoutes
		}
		if err := manager.Set(next); err != nil {
			errCh <- err
			break
		}
	}
	close(stop)
	wg.Wait()
	select {
	case err := <-errCh:
		t.Fatalf("concurrent churn error: %v", err)
	default:
	}
	if fallbackAsked.Load() != 0 {
		t.Fatalf("default resolvers received %d queries during concurrent config churn", fallbackAsked.Load())
	}
}

func TestPTRQueriesStayLocalOrSplitAndNeverReachDefaultResolvers(t *testing.T) {
	split, splitAsked := nameserver(t, [4]byte{10, 4, 0, 9})
	fallback, fallbackAsked := nameserver(t, [4]byte{203, 0, 113, 29})
	_, n, manager := startDNSNode(t)

	cfg := dns.Config{
		AcceptDNS:        true,
		DefaultResolvers: []*dnstype.Resolver{{Addr: fallback}},
		Routes: map[dnsname.FQDN][]*dnstype.Resolver{
			"corp.example.":        {{Addr: split}},
			"tail.example.":        nil,
			"64.100.in-addr.arpa.": nil,
			"10.in-addr.arpa.":     {{Addr: split}},
		},
		Hosts: map[dnsname.FQDN][]netip.Addr{
			"phone.tail.example.": {netip.MustParseAddr("100.64.0.2")},
		},
	}
	if err := manager.Set(cfg); err != nil {
		t.Fatal(err)
	}

	for _, name := range []string{"phone.tail.example.", "gone.tail.example."} {
		if got := answerOf(t, n, name, dnsmessage.TypePTR); got.RCode != dnsmessage.RCodeNameError || len(got.Answers) != 0 {
			t.Fatalf("non-reverse PTR for %s: %+v", name, got)
		}
	}
	splitPTR := answerOf(t, n, "svc.corp.example.", dnsmessage.TypePTR)
	if splitPTR.RCode != dnsmessage.RCodeSuccess || len(splitPTR.Answers) != 1 || splitAsked.Load() != 1 {
		t.Fatalf("non-reverse PTR under split route: %+v (asked=%d)", splitPTR, splitAsked.Load())
	}
	unheldPTR := answerOf(t, n, "example.com.", dnsmessage.TypePTR)
	if unheldPTR.RCode != dnsmessage.RCodeNameError || len(unheldPTR.Answers) != 0 {
		t.Fatalf("non-reverse PTR for unheld domain: %+v", unheldPTR)
	}
	revHit := answerOf(t, n, ptrForIPv4(t, "100.64.0.2"), dnsmessage.TypePTR)
	if revHit.RCode != dnsmessage.RCodeSuccess || len(revHit.Answers) != 1 {
		t.Fatalf("reverse PTR for known tailnet IP: %+v", revHit)
	}
	if ptr := revHit.Answers[0].Body.(*dnsmessage.PTRResource).PTR.String(); ptr != "phone.tail.example." {
		t.Fatalf("reverse PTR target = %q", ptr)
	}
	revMiss := answerOf(t, n, "8.8.8.8.in-addr.arpa.", dnsmessage.TypePTR)
	if revMiss.RCode != dnsmessage.RCodeNameError || len(revMiss.Answers) != 0 {
		t.Fatalf("reverse PTR for unheld IP: %+v", revMiss)
	}
	bonjour := answerOf(t, n, "b._dns-sd._udp.0.0.10.in-addr.arpa.", dnsmessage.TypePTR)
	if bonjour.RCode != dnsmessage.RCodeNameError || len(bonjour.Answers) != 0 || splitAsked.Load() != 1 {
		t.Fatalf("bonjour PTR under a split route is not forwarded: %+v (asked=%d)", bonjour, splitAsked.Load())
	}
	if fallbackAsked.Load() != 0 {
		t.Fatalf("default resolvers received %d PTR queries", fallbackAsked.Load())
	}
}

func ptrForIPv4(t *testing.T, addr string) string {
	t.Helper()
	b := netip.MustParseAddr(addr).As4()
	return fmt.Sprintf("%d.%d.%d.%d.in-addr.arpa.", b[3], b[2], b[1], b[0])
}

func TestExitNodeFilteredSplitRouteDropsFromDigestAndQueryTailnet(t *testing.T) {
	dropped, droppedAsked := nameserver(t, [4]byte{10, 5, 0, 1})
	kept, keptAsked := nameserver(t, [4]byte{10, 5, 0, 2})
	exitDNS, exitAsked := nameserver(t, [4]byte{203, 0, 113, 39})

	h, err := startExitFilterHarness(dropped, kept, exitDNS)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(h.close)

	testReset()
	ctx, cancel := context.WithCancel(context.Background())
	n := &node{
		cb:        testCallbacks(),
		gate:      newGate(),
		ctx:       ctx,
		cancel:    cancel,
		digestDue: make(chan struct{}, 1),
		backend:   harnessBackend{h},
	}
	n.attachDNSConfigHook(h.manager)
	n.wg.Add(1)
	go n.digestLoop(n.startExit())
	t.Cleanup(func() {
		cancel()
		n.wg.Wait()
		n.gate.close()
	})
	answerViaManager := func(name string, kind dnsmessage.Type) dnsmessage.Message {
		t.Helper()
		raw, err := askResolver(context.Background(), h.manager.QueryTailnet, question(t, name, kind))
		if err != nil {
			t.Fatalf("QueryTailnet(%s): %v", name, err)
		}
		var msg dnsmessage.Message
		if err := msg.Unpack(raw); err != nil {
			t.Fatalf("unpack %s: %v", name, err)
		}
		return msg
	}

	waitEmittedForward := func(want []string) {
		t.Helper()
		waitNetmap(t, fmt.Sprintf("Forward=%v", want), func() bool {
			var got digest
			return json.Unmarshal([]byte(testLastNetmap()), &got) == nil && slices.Equal(got.DNS.Forward, want)
		})
	}

	waitEmittedForward([]string{"corp.example", "keep.example"})
	if got := answerViaManager("db.corp.example.", dnsmessage.TypeA); len(got.Answers) != 1 || droppedAsked.Load() != 1 {
		t.Fatalf("before exit node: %+v (asked=%d)", got, droppedAsked.Load())
	}

	// Selecting the exit node runs real ipnlocal dnsConfigForNetmap + useWithExitNodeRoutes
	// and pushes the updated CTS_EVENT_NETMAP through the production hook + digestLoop goroutine.
	if _, err := h.lb.EditPrefs(&ipn.MaskedPrefs{
		Prefs:         ipn.Prefs{ExitNodeID: testExitNodeID},
		ExitNodeIDSet: true,
	}); err != nil {
		t.Fatal(err)
	}
	waitEmittedForward([]string{"keep.example"})
	if got := answerViaManager("db.corp.example.", dnsmessage.TypeA); got.RCode != dnsmessage.RCodeNameError || len(got.Answers) != 0 {
		t.Fatalf("filtered split route still resolved: %+v", got)
	}
	if droppedAsked.Load() != 1 {
		t.Fatalf("filtered split route was still queried after exit-node switch: asked=%d", droppedAsked.Load())
	}
	if got := answerViaManager("db.keep.example.", dnsmessage.TypeA); len(got.Answers) != 1 || keptAsked.Load() != 1 {
		t.Fatalf("kept split route failed: %+v (asked=%d)", got, keptAsked.Load())
	}
	if exitAsked.Load() != 0 {
		t.Fatalf("exit-node default resolver received %d queries", exitAsked.Load())
	}
}

// On a cloud host the routes hold the host's resolvers beside the tailnet's: ordinary queries
// reach them, a tailnet query reaches only what the tailnet's configuration names.
func TestATailnetQueryNeverReachesTheResolversOfACloudHost(t *testing.T) {
	fallback, fallbackAsked := nameserver(t, [4]byte{203, 0, 113, 49})
	cloud, cloudAsked := nameserver(t, [4]byte{10, 9, 0, 1})
	_, n, manager := startDNSNode(t)
	if err := manager.Resolver().RegisterCustomScheme("drop", func(string) (string, error) {
		return "", nil
	}); err != nil {
		t.Fatal(err)
	}
	if err := manager.Set(dns.Config{AcceptDNS: true}); err != nil {
		t.Fatal(err)
	}
	dropped := []*dnstype.Resolver{{Addr: "drop://unused"}}
	ordinaryReachesCloud := func(name string) {
		t.Helper()
		before := cloudAsked.Load()
		from := netip.MustParseAddrPort("100.64.0.1:5353")
		if _, err := manager.Query(context.Background(), question(t, name, dnsmessage.TypeA), "udp", from); err != nil || cloudAsked.Load() != before+1 {
			t.Fatalf("an ordinary query for %s did not reach the cloud resolver: %v", name, err)
		}
	}
	tailnetStaysOut := func(names ...string) {
		t.Helper()
		cloudBefore, fallbackBefore := cloudAsked.Load(), fallbackAsked.Load()
		for _, name := range names {
			if got := answerOf(t, n, name, dnsmessage.TypeA); got.RCode != dnsmessage.RCodeNameError || len(got.Answers) != 0 {
				t.Fatalf("%s: %+v", name, got)
			}
		}
		if cloudAsked.Load() != cloudBefore || fallbackAsked.Load() != fallbackBefore {
			t.Fatalf("%v reached the cloud resolver %d times and the default %d times",
				names, cloudAsked.Load()-cloudBefore, fallbackAsked.Load()-fallbackBefore)
		}
	}

	for _, defaults := range [][]*dnstype.Resolver{{{Addr: fallback}}, nil} {
		routes := map[dnsname.FQDN][]*dnstype.Resolver{"corp.example.": dropped, ".": defaults}
		manager.Resolver().TestOnlySetRoutesOnCloud(routes, cloud)
		ordinaryReachesCloud("metadata.internal.")
		tailnetStaysOut("db.corp.example.", "metadata.internal.", "db.metadata.internal.", "example.com.")
	}

	manager.Resolver().TestOnlySetRoutesOnCloud(map[dnsname.FQDN][]*dnstype.Resolver{"corp.example.": dropped}, cloud)
	ordinaryReachesCloud("example.com.")
	tailnetStaysOut("db.corp.example.", "example.com.")

	manager.Resolver().TestOnlySetRoutesOnCloud(map[dnsname.FQDN][]*dnstype.Resolver{"internal.": {{Addr: cloud}}}, cloud)
	before := cloudAsked.Load()
	if got := answerOf(t, n, "metadata.internal.", dnsmessage.TypeA); len(got.Answers) != 1 || cloudAsked.Load() != before+1 {
		t.Fatalf("a configured internal. route is a split route whatever its address: %+v", got)
	}
}

func TestShortNameSearchDomainsMissFirstHitSecondWithoutDefaultLeak(t *testing.T) {
	fallback, fallbackAsked := nameserver(t, [4]byte{203, 0, 113, 59})
	_, n, manager := startDNSNode(t)
	cfg := dns.Config{
		AcceptDNS:     true,
		SearchDomains: []dnsname.FQDN{"first.example.", "second.example."},
		DefaultResolvers: []*dnstype.Resolver{
			{Addr: fallback},
		},
		Routes: map[dnsname.FQDN][]*dnstype.Resolver{
			"first.example.":  nil,
			"second.example.": nil,
		},
		Hosts: map[dnsname.FQDN][]netip.Addr{
			"app.second.example.": {netip.MustParseAddr("100.64.0.9")},
		},
	}
	if err := manager.Set(cfg); err != nil {
		t.Fatal(err)
	}
	miss := answerOf(t, n, "app.first.example.", dnsmessage.TypeA)
	if miss.RCode != dnsmessage.RCodeNameError || len(miss.Answers) != 0 {
		t.Fatalf("first search domain should miss locally: %+v", miss)
	}
	hit := answerOf(t, n, "app.second.example.", dnsmessage.TypeA)
	if hit.RCode != dnsmessage.RCodeSuccess || len(hit.Answers) != 1 || hit.Answers[0].Body.(*dnsmessage.AResource).A != [4]byte{100, 64, 0, 9} {
		t.Fatalf("second search domain should hit locally: %+v", hit)
	}
	if fallbackAsked.Load() != 0 {
		t.Fatalf("default resolvers received %d queries during search-domain lookup", fallbackAsked.Load())
	}

	// Unclaimed first search domain (absent from Routes): must return NXDOMAIN locally without
	// touching default resolvers, while the claimed second search domain answers.
	unclaimedFirst := dns.Config{
		AcceptDNS:     true,
		SearchDomains: []dnsname.FQDN{"unclaimed.example.", "second.example."},
		DefaultResolvers: []*dnstype.Resolver{
			{Addr: fallback},
		},
		Routes: map[dnsname.FQDN][]*dnstype.Resolver{
			"second.example.": nil,
		},
		Hosts: map[dnsname.FQDN][]netip.Addr{
			"app.second.example.": {netip.MustParseAddr("100.64.0.9")},
		},
	}
	if err := manager.Set(unclaimedFirst); err != nil {
		t.Fatal(err)
	}
	missUnclaimed := answerOf(t, n, "app.unclaimed.example.", dnsmessage.TypeA)
	if missUnclaimed.RCode != dnsmessage.RCodeNameError || len(missUnclaimed.Answers) != 0 {
		t.Fatalf("unclaimed first search domain should return NXDOMAIN locally: %+v", missUnclaimed)
	}
	hitSecond := answerOf(t, n, "app.second.example.", dnsmessage.TypeA)
	if hitSecond.RCode != dnsmessage.RCodeSuccess || len(hitSecond.Answers) != 1 || hitSecond.Answers[0].Body.(*dnsmessage.AResource).A != [4]byte{100, 64, 0, 9} {
		t.Fatalf("second search domain after unclaimed first failed: %+v", hitSecond)
	}
	if fallbackAsked.Load() != 0 {
		t.Fatalf("default resolvers received %d queries when first search domain is unclaimed", fallbackAsked.Load())
	}
}

type failingOSConfig struct {
	failBase atomic.Bool
}

func (f *failingOSConfig) SetDNS(dns.OSConfig) error { return nil }
func (f *failingOSConfig) SupportsSplitDNS() bool    { return false }
func (f *failingOSConfig) Close() error              { return nil }
func (f *failingOSConfig) GetBaseConfig() (dns.OSConfig, error) {
	if f.failBase.Load() {
		return dns.OSConfig{}, errors.New("base config unavailable")
	}
	return dns.OSConfig{Nameservers: []netip.Addr{netip.MustParseAddr("192.0.2.53")}}, nil
}

func TestSetConfigHookPublishesOnlyInstalledConfigs(t *testing.T) {
	oscfg := &failingOSConfig{}
	oscfg.failBase.Store(true)
	bus := eventbus.New()
	t.Cleanup(bus.Close)
	ht := health.NewTracker(bus)
	dialer := tsdial.NewDialer(netmon.NewStatic())
	m := dns.NewManager(func(string, ...any) {}, oscfg, ht, dialer, nil, nil, "linux", bus)
	t.Cleanup(func() { m.Down() })

	var received []dns.Config
	m.SetConfigHook(func(cfg dns.Config) { received = append(received, cfg) })

	pending := dns.Config{
		AcceptDNS: true,
		Routes: map[dnsname.FQDN][]*dnstype.Resolver{
			"pending.example.": {{Addr: "192.0.2.10"}},
		},
	}
	if err := m.Set(pending); err == nil {
		t.Fatal("expected compileConfig failure while GetBaseConfig fails")
	}
	if len(received) != 0 {
		t.Fatalf("SetConfigHook fired %d times on failed compileConfig", len(received))
	}

	var late []dns.Config
	m.SetConfigHook(func(cfg dns.Config) { late = append(late, cfg) })
	if len(late) != 0 {
		t.Fatalf("late SetConfigHook received uncompiled pending m.config: %+v", late)
	}

	oscfg.failBase.Store(false)
	installed := dns.Config{
		AcceptDNS: true,
		Routes: map[dnsname.FQDN][]*dnstype.Resolver{
			"installed.example.": {{Addr: "192.0.2.11"}},
		},
	}
	if err := m.Set(installed); err != nil {
		t.Fatal(err)
	}
	if len(late) != 1 || len(late[0].Routes["installed.example."]) != 1 {
		t.Fatalf("SetConfigHook did not receive installed config: %+v", late)
	}

	oscfg.failBase.Store(true)
	if err := m.Set(pending); err == nil {
		t.Fatal("expected second compileConfig failure")
	}
	var afterFail []dns.Config
	m.SetConfigHook(func(cfg dns.Config) { afterFail = append(afterFail, cfg) })
	if len(afterFail) != 1 || len(afterFail[0].Routes["installed.example."]) != 1 || len(afterFail[0].Routes["pending.example."]) != 0 {
		t.Fatalf("SetConfigHook after failed retry should keep installed config, got %+v", afterFail)
	}

	m.SetConfigHook(nil)
	oscfg.failBase.Store(false)
	if err := m.Set(installed); err != nil {
		t.Fatal(err)
	}
	if len(afterFail) != 1 {
		t.Fatalf("a revoked hook still fired: %d", len(afterFail))
	}
}

func TestAPeerGetsAtMost256QueriesInFlightAndTheRestAreRefusedAtOnce(t *testing.T) {
	const inFlight = 256
	_, _, manager := startDNSNode(t)
	r := manager.Resolver()
	q := question(t, "example.com.", dnsmessage.TypeA)
	from := netip.MustParseAddrPort("100.64.0.2:5353")
	release := make(chan struct{})
	var parked, ended sync.WaitGroup
	parked.Add(inFlight)
	for range inFlight {
		ended.Add(1)
		go func() {
			defer ended.Done()
			r.HandlePeerDNSQuery(context.Background(), q, from, func(string) bool {
				parked.Done()
				<-release
				return false
			})
		}()
	}
	parked.Wait()
	reached := false
	_, err := r.HandlePeerDNSQuery(context.Background(), q, from, func(string) bool {
		reached = true
		return false
	})
	close(release)
	ended.Wait()
	if err == nil || reached {
		t.Fatalf("query %d was taken (reached=%v, err=%v)", inFlight+1, reached, err)
	}
	if _, err := r.HandlePeerDNSQuery(context.Background(), q, from, func(string) bool {
		reached = true
		return false
	}); err != nil || !reached {
		t.Fatalf("a query after the others ended was refused: %v", err)
	}
}
