//go:build ctstest

package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"github.com/sagernet/tailscale/client/local"
	"github.com/sagernet/tailscale/ipn/ipnauth"
	"github.com/sagernet/tailscale/ipn/localapi"
	"github.com/sagernet/tailscale/ipn/store/mem"
	"github.com/sagernet/tailscale/tsnet"
	"net"
	"net/http/httptest"
	"net/netip"
	"net/url"
	"reflect"
	"strings"
	"sync/atomic"
	"testing"
	"time"
	"unsafe"

	"github.com/sagernet/tailscale/ipn"
	"github.com/sagernet/tailscale/ipn/ipnstate"
	"github.com/sagernet/tailscale/net/dns"
	"github.com/sagernet/tailscale/types/dnstype"
	"github.com/sagernet/tailscale/types/key"
	"github.com/sagernet/tailscale/types/views"
	"github.com/sagernet/tailscale/util/dnsname"
)

func routes(prefixes ...string) *views.Slice[netip.Prefix] {
	parsed := make([]netip.Prefix, 0, len(prefixes))
	for _, prefix := range prefixes {
		parsed = append(parsed, netip.MustParsePrefix(prefix))
	}
	view := views.SliceOf(parsed)
	return &view
}

func tailnet() *ipnstate.Status {
	expiry := time.Date(2030, 1, 2, 3, 4, 5, 0, time.UTC)
	return &ipnstate.Status{
		BackendState:   "Running",
		MagicDNSSuffix: "tail.example",
		CurrentTailnet: &ipnstate.TailnetStatus{Name: "example.com"},
		Self: &ipnstate.PeerStatus{
			ID: "self", HostName: "laptop", DNSName: "laptop.tail.example.",
			TailscaleIPs: []netip.Addr{netip.MustParseAddr("100.64.0.1")},
		},
		Peer: map[key.NodePublic]*ipnstate.PeerStatus{
			key.NewNode().Public(): {
				ID: "b", HostName: "router", DNSName: "router.tail.example.", OS: "linux",
				TailscaleIPs:  []netip.Addr{netip.MustParseAddr("100.64.0.3")},
				PrimaryRoutes: routes("10.1.0.0/16", "0.0.0.0/0", "::/0", "100.64.0.3/32"),
				Online:        true, ExitNodeOption: true, ExitNode: true, RxBytes: 5, TxBytes: 7,
			},
			key.NewNode().Public(): {
				ID: "a", HostName: "phone", DNSName: "phone.tail.example.",
				TailscaleIPs: []netip.Addr{netip.MustParseAddr("100.64.0.2"), netip.MustParseAddr("fd7a::2")},
				LastSeen:     expiry, KeyExpiry: &expiry,
			},
		},
	}
}

func TestDigestListsPeersRoutesAndNamesInAStableOrder(t *testing.T) {
	eff := &dns.Config{
		AcceptDNS:     true,
		SearchDomains: []dnsname.FQDN{"tail.example."},
		Routes: map[dnsname.FQDN][]*dnstype.Resolver{
			"tail.example.": nil,
			"corp.example.": {{Addr: "10.1.0.53"}},
		},
		Hosts: map[dnsname.FQDN][]netip.Addr{
			"db.corp.example.":    {netip.MustParseAddr("10.1.0.9")},
			"phone.tail.example.": {netip.MustParseAddr("100.64.0.2")},
		},
	}
	got := buildDigest(tailnet(), eff, &ipn.Prefs{RouteAll: true, CorpDNS: true})
	if got.State != "Running" || got.Tailnet != "example.com" || got.MagicDNSSuffix != "tail.example" {
		t.Fatalf("header: %+v", got)
	}
	if got.Self == nil || got.Self.DNSName != "laptop.tail.example" || got.Self.Addrs[0] != "100.64.0.1" {
		t.Fatalf("self: %+v", got.Self)
	}
	if len(got.Peers) != 2 || got.Peers[0].ID != "a" || got.Peers[1].ID != "b" {
		t.Fatalf("peers are not ordered by ID: %+v", got.Peers)
	}
	phone, router := got.Peers[0], got.Peers[1]
	if phone.Online || phone.LastSeen != "2030-01-02T03:04:05Z" || phone.KeyExpiry != phone.LastSeen || len(phone.Addrs) != 2 {
		t.Fatalf("phone: %+v", phone)
	}
	if len(router.Routes) != 1 || router.Routes[0] != "10.1.0.0/16" {
		t.Fatalf("an exit node's default routes and its own address are not subnet routes: %v", router.Routes)
	}
	if !router.ExitOption || got.ExitNode != "b" {
		t.Fatalf("exit node: %+v %q", router, got.ExitNode)
	}
	if len(got.DNS.Local) != 1 || got.DNS.Local[0] != "tail.example" {
		t.Fatalf("suffixes answered locally: %v", got.DNS.Local)
	}
	if len(got.DNS.Forward) != 1 || got.DNS.Forward[0] != "corp.example" {
		t.Fatalf("suffixes forwarded: %v", got.DNS.Forward)
	}
	if len(got.DNS.Extra) != 1 || got.DNS.Extra[0].Name != "db.corp.example" || got.DNS.Search[0] != "tail.example" {
		t.Fatalf("DNS: %+v", got.DNS)
	}
}

func TestDigestNamesOnlyTheSuffixesInEffectiveDNSConfig(t *testing.T) {
	off := buildDigest(tailnet(), &dns.Config{
		AcceptDNS:     true,
		SearchDomains: []dnsname.FQDN{"tail.example.", "corp.example."},
		Routes: map[dnsname.FQDN][]*dnstype.Resolver{
			"corp.example.": {{Addr: "10.1.0.53"}},
		},
		Hosts: map[dnsname.FQDN][]netip.Addr{
			"db.corp.example.": {netip.MustParseAddr("10.1.0.9")},
		},
	}, &ipn.Prefs{CorpDNS: true})
	if len(off.DNS.Local) != 0 || len(off.DNS.Forward) != 1 || off.MagicDNSSuffix != "tail.example" {
		t.Fatalf("with MagicDNS off its suffix is no local route: %+v", off.DNS)
	}

	on := buildDigest(tailnet(), &dns.Config{
		AcceptDNS:     true,
		SearchDomains: []dnsname.FQDN{"tail.example.", "corp.example."},
		Routes: map[dnsname.FQDN][]*dnstype.Resolver{
			"tail.example.": nil,
			"corp.example.": {{Addr: "10.1.0.53"}},
		},
		Hosts: map[dnsname.FQDN][]netip.Addr{
			"db.corp.example.": {netip.MustParseAddr("10.1.0.9")},
		},
	}, &ipn.Prefs{CorpDNS: true})
	if len(on.DNS.Local) != 1 || on.DNS.Local[0] != "tail.example" {
		t.Fatalf("with MagicDNS on: %+v", on.DNS)
	}

	declined := buildDigest(tailnet(), &dns.Config{
		Hosts: map[dnsname.FQDN][]netip.Addr{
			"db.corp.example.": {netip.MustParseAddr("10.1.0.9")},
		},
	}, &ipn.Prefs{})
	if len(declined.DNS.Local)+len(declined.DNS.Forward)+len(declined.DNS.Search) != 0 || len(declined.DNS.Extra) != 1 {
		t.Fatalf("a node that does not take the tailnet's DNS: %+v", declined.DNS)
	}
}

func TestDigestLeavesOutRoutesTheNodeDoesNotAccept(t *testing.T) {
	for _, prefs := range []*ipn.Prefs{nil, {RouteAll: false}} {
		got := buildDigest(tailnet(), nil, prefs)
		for _, peer := range got.Peers {
			if len(peer.Routes) != 0 {
				t.Fatalf("routes without accept-routes: %v", peer.Routes)
			}
		}
	}
}

func TestDigestOfAnUnchangedTailnetHasTheSameBytes(t *testing.T) {
	first, _ := json.Marshal(buildDigest(tailnet(), nil, &ipn.Prefs{RouteAll: true}))
	busier := tailnet()
	for _, peer := range busier.Peer {
		peer.RxBytes += 1000
		peer.TxBytes += 1000
		peer.CurAddr = "192.0.2.1:41641"
	}
	again, _ := json.Marshal(buildDigest(busier, nil, &ipn.Prefs{RouteAll: true}))
	if string(first) != string(again) {
		t.Fatalf("traffic changed the digest:\n%s\n%s", first, again)
	}
}

func TestDigestBeforeLoginHasNoSelf(t *testing.T) {
	got := buildDigest(&ipnstate.Status{BackendState: "NeedsLogin"}, nil, nil)
	if got.Self != nil || got.Peers == nil {
		t.Fatalf("%+v", got)
	}
}

func TestControlOnANodeThatIsGoneIsRefused(t *testing.T) {
	if testControl(1<<40, 1, `{"op":"logout"}`) != -1 {
		t.Fatal("a request for no node was taken")
	}
}

func TestControlOnANodeWhoseStartFailedAnswersWithAnError(t *testing.T) {
	n := &node{startDone: make(chan struct{})}
	close(n.startDone)
	if _, err := n.request([]byte(`{"op":"traffic"}`)); err == nil {
		t.Fatal("a node that never started answered")
	}
	if _, err := n.request([]byte(`not json`)); err == nil {
		t.Fatal("a malformed request was taken")
	}
}

func TestDigestKeepsTheLastOneWhenARunningTailnetsDNSCannotBeRead(t *testing.T) {
	if read, err := checkedDigest(tailnet(), nil, &ipn.Prefs{}); err == nil {
		t.Fatalf("a digest without the tailnet's DNS was sent: %+v", read)
	}
	starting := &ipnstate.Status{BackendState: "Starting"}
	if _, err := checkedDigest(starting, nil, &ipn.Prefs{}); err != nil {
		t.Fatalf("a tailnet with no netmap yet has no DNS to read: %v", err)
	}
}

func ask(t *testing.T, h int64, id uint64, request string) (string, string) {
	t.Helper()
	before := testReplies()
	if testControl(h, id, request) != 0 {
		t.Fatalf("%s was refused", request)
	}
	deadline := time.Now().Add(30 * time.Second)
	for testReplies() == before {
		if time.Now().After(deadline) {
			t.Fatalf("no reply to %s", request)
		}
		time.Sleep(10 * time.Millisecond)
	}
	got, reply, why := testLastReply()
	if got != id {
		t.Fatalf("the reply to %d came as %d", id, got)
	}
	return reply, why
}

func TestControlSaysARequestThatRanOutOfTimeTimedOut(t *testing.T) {
	testReset()
	ctx, cancel := context.WithCancel(context.Background())
	n := &node{cb: testCallbacks(), gate: newGate(), ctx: ctx, cancel: cancel, startDone: make(chan struct{}), started: true}
	close(n.startDone)
	n.backend = &fakeBackend{edit: func(rctx context.Context, exit string) error {
		if exit == "slow" {
			<-rctx.Done()
		}
		return errors.New("backend failed")
	}}
	h := nextID.Add(1)
	nodesMu.Lock()
	nodes[h] = n
	nodesMu.Unlock()
	defer func() {
		cancel()
		nodesMu.Lock()
		delete(nodes, h)
		nodesMu.Unlock()
		n.gate.close()
	}()

	ask(t, h, 1, `{"op":"set_exit_node","exit_node":"slow","timeout_ms":10}`)
	if !testLastReplyTimedOut() {
		t.Fatal("an untyped error past the deadline was not marked as a timeout")
	}
	ask(t, h, 2, `{"op":"set_exit_node","exit_node":"fast","timeout_ms":60000}`)
	if testLastReplyTimedOut() {
		t.Fatal("an error within the deadline was marked as a timeout")
	}
}

func TestTimedOutLooksAtEveryWrappedCause(t *testing.T) {
	if !timedOut(fmt.Errorf("both ports: %w, %w", errors.New("refused"), context.DeadlineExceeded)) {
		t.Fatal("a timeout that is only the second cause was missed")
	}
}

func TestLogoutWhoseDialTimedOutSaysSo(t *testing.T) {
	testReset()
	harness, err := startExitFilterHarness("dropped.test", "kept.test", "100.64.0.2")
	if err != nil {
		t.Fatal(err)
	}
	defer harness.close()
	// What ts2021 returns when both ports time out, as net/http and the register request wrap it.
	cause := &url.Error{Op: "Post", URL: deadControl, Err: fmt.Errorf("all connection attempts failed: %w", context.DeadlineExceeded)}
	harness.control.logoutErr = fmt.Errorf("register request: %w", cause)

	ctx, cancel := context.WithCancel(context.Background())
	n := &node{cb: testCallbacks(), gate: newGate(), ctx: ctx, cancel: cancel, startDone: make(chan struct{}), started: true}
	close(n.startDone)
	// The production backend over a server whose LocalBackend only the test can build.
	n.server = &tsnet.Server{Dir: t.TempDir(), ControlURL: deadControl, Ephemeral: true, Store: new(mem.Store)}
	field := reflect.ValueOf(n.server).Elem().FieldByName("lb")
	reflect.NewAt(field.Type(), unsafe.Pointer(field.UnsafeAddr())).Elem().Set(reflect.ValueOf(harness.lb))
	n.backend = serverBackend{n}
	h := nextID.Add(1)
	nodesMu.Lock()
	nodes[h] = n
	nodesMu.Unlock()
	defer func() {
		cancel()
		nodesMu.Lock()
		delete(nodes, h)
		nodesMu.Unlock()
		n.gate.close()
	}()

	if _, why := ask(t, h, 1, `{"op":"logout"}`); !testLastReplyTimedOut() {
		t.Fatalf("a logout whose dial timed out was not marked as a timeout: %q", why)
	}
	// The same backend and fault through the LocalAPI, which keeps only the text.
	handler := localapi.NewHandler(localapi.HandlerConfig{
		Actor:    ipnauth.Self,
		Backend:  harness.lb,
		Logf:     func(string, ...any) {},
		EventBus: harness.bus,
	})
	handler.PermitRead, handler.PermitWrite = true, true
	api := httptest.NewServer(handler)
	defer api.Close()
	client := &local.Client{OmitAuth: true, Dial: func(ctx context.Context, _, _ string) (net.Conn, error) {
		return (&net.Dialer{}).DialContext(ctx, "tcp", api.Listener.Addr().String())
	}}
	err = client.Logout(context.Background())
	if err == nil || timedOut(err) || !strings.Contains(err.Error(), "deadline exceeded") {
		t.Fatalf("the LocalAPI answered %v", err)
	}
	if harness.control.logouts != 2 {
		t.Fatalf("the control client was asked to log out %d times, want 2", harness.control.logouts)
	}
}

// blockedLogout holds a logout until the node cancels it, then records that it returned.
type blockedLogout struct {
	localBackend
	entered  chan struct{}
	returned *atomic.Bool
}

func (b blockedLogout) logout(ctx context.Context) error {
	close(b.entered)
	<-ctx.Done()
	time.Sleep(50 * time.Millisecond)
	b.returned.Store(true)
	return ctx.Err()
}

func TestStopCancelsAndWaitsForAControlRequestInFlight(t *testing.T) {
	testReset()
	ctx, cancel := context.WithCancel(context.Background())
	n := &node{cb: testCallbacks(), gate: newGate(), ctx: ctx, cancel: cancel, startDone: make(chan struct{}), started: true, tun: testTun()}
	close(n.startDone)
	var returned atomic.Bool
	blocked := blockedLogout{&fakeBackend{}, make(chan struct{}), &returned}
	n.logins = n.newLogins()
	n.backend = blocked
	h := nextID.Add(1)
	nodesMu.Lock()
	nodes[h] = n
	nodesMu.Unlock()
	if testControl(h, 1, `{"op":"logout"}`) != 0 {
		t.Fatal("logout was refused")
	}
	<-blocked.entered
	before := testReplies()
	testStop(h)
	if !returned.Load() || testReplies() != before+1 {
		t.Fatal("cts_stop returned with a control request still running or unanswered")
	}
}

func TestControlAnswersThroughTheCallbackWithTheRequestsID(t *testing.T) {
	testReset()
	h := startNode(t, nodeJSON(t, "", true))
	defer stopAndWatch(t, h)
	autoExit := func() string {
		lc, err := testNode(h).server.LocalClient()
		if err != nil {
			t.Fatal(err)
		}
		prefs, err := lc.GetPrefs(context.Background())
		if err != nil {
			t.Fatal(err)
		}
		return string(prefs.AutoExitNode)
	}

	if reply, why := ask(t, h, 41, `{"op":"set_exit_node","exit_node":"auto:any"}`); reply != "{}" || why != "" {
		t.Fatalf("set_exit_node: %q %q", reply, why)
	}
	if got := autoExit(); got != "any" {
		t.Fatalf("the node's exit node preference is %q", got)
	}
	if reply, why := ask(t, h, 42, `{"op":"traffic"}`); reply != "[]" || why != "" {
		t.Fatalf("traffic with no peers: %q %q", reply, why)
	}
	if reply, why := ask(t, h, 45, `{"op":"set_exit_node","exit_node":"nonexistent"}`); reply != "" || why == "" {
		t.Fatalf("selecting an unknown exit node: %q %q", reply, why)
	}
	if got := autoExit(); got != "any" {
		t.Fatalf("failed selection changed the running exit node preference to %q", got)
	}
	if reply, why := ask(t, h, 43, `{"op":"set_exit_node","exit_node":""}`); reply != "{}" || why != "" {
		t.Fatalf("clearing the exit node: %q %q", reply, why)
	}
	if got := autoExit(); got != "" {
		t.Fatalf("the exit node preference was left at %q", got)
	}
	if reply, why := ask(t, h, 44, `{"op":"fly"}`); reply != "" || why == "" {
		t.Fatalf("an unknown request: %q %q", reply, why)
	}
}
