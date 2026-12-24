//go:build ctstest

package main

import (
	"context"
	"encoding/json"
	"errors"
	"slices"
	"sync"
	"sync/atomic"
	"testing"
	"testing/synctest"
	"time"

	"github.com/sagernet/tailscale/ipn"
	"github.com/sagernet/tailscale/ipn/ipnstate"
	"github.com/sagernet/tailscale/net/dns"
	"github.com/sagernet/tailscale/tsnet"
)

type trackedLogin struct {
	*loginTracker
	requests  atomic.Int64
	mu        sync.Mutex
	published []loginEvent
	// fail is what the next requests return; lastErr is what the control client reports.
	fail    error
	lastErr string
}

func trackLogin(t *testing.T) *trackedLogin {
	t.Helper()
	ctx, cancel := context.WithCancel(context.Background())
	tr := &trackedLogin{}
	tr.loginTracker = newLoginTracker(ctx,
		func(context.Context, bool) error {
			tr.requests.Add(1)
			tr.mu.Lock()
			defer tr.mu.Unlock()
			return tr.fail
		},
		func() string {
			tr.mu.Lock()
			defer tr.mu.Unlock()
			return tr.lastErr
		},
		func(event loginEvent) {
			tr.mu.Lock()
			defer tr.mu.Unlock()
			tr.published = append(tr.published, event)
		})
	t.Cleanup(func() {
		cancel()
		tr.wait()
	})
	return tr
}

func (tr *trackedLogin) last() loginEvent {
	tr.mu.Lock()
	defer tr.mu.Unlock()
	if len(tr.published) == 0 {
		return loginEvent{Phase: loginIdle}
	}
	return tr.published[len(tr.published)-1]
}

func eventually(t *testing.T, what string, met func() bool) {
	t.Helper()
	deadline := time.Now().Add(5 * time.Second)
	for !met() {
		if time.Now().After(deadline) {
			t.Fatalf("timed out waiting for %s", what)
		}
		time.Sleep(time.Millisecond)
	}
}

func (tr *trackedLogin) wantPhase(t *testing.T, want loginEvent) {
	t.Helper()
	if got := tr.last(); got != want {
		t.Fatalf("login = %+v, want %+v", got, want)
	}
}

func (tr *trackedLogin) wantRequests(t *testing.T, want int64) {
	t.Helper()
	eventually(t, "the request", func() bool { return tr.requests.Load() >= want })
	if got := tr.requests.Load(); got != want {
		t.Fatalf("%d login requests, want %d", got, want)
	}
}

var (
	fetching = loginEvent{Phase: loginFetching}
	idle     = loginEvent{Phase: loginIdle}
)

func ready(url string) loginEvent  { return loginEvent{Phase: loginReady, URL: url} }
func failed(why string) loginEvent { return loginEvent{Phase: loginFailed, Error: why} }

func TestANodeThatFirstNeedsALoginAsksForALink(t *testing.T) {
	tr := trackLogin(t)
	tr.onState(ipn.NoState)
	tr.onState(ipn.NeedsLogin)
	tr.wantPhase(t, fetching)
	tr.wantRequests(t, 1)
	tr.onState(ipn.NeedsLogin)
	tr.onURL("https://login.test/a")
	tr.wantPhase(t, ready("https://login.test/a"))
	tr.onState(ipn.NeedsLogin)
	tr.wantRequests(t, 1)
}

func TestANodeThatNeedsALoginWhileStartingAsksForALink(t *testing.T) {
	tr := trackLogin(t)
	tr.onState(ipn.Starting)
	tr.onState(ipn.NeedsLogin)
	tr.wantPhase(t, fetching)
	tr.wantRequests(t, 1)
}

func TestALinkThatComesBeforeNeedsLoginIsNotAskedForAgain(t *testing.T) {
	tr := trackLogin(t)
	tr.onURL("https://login.test/a")
	tr.onState(ipn.NeedsLogin)
	tr.wantPhase(t, ready("https://login.test/a"))
	tr.wantRequests(t, 0)
}

func TestARequestThatBringsNoLinkInTimeFailsAndIsNotRepeated(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		tr := trackLogin(t)
		tr.lastErr = "fetch control key: connection refused"
		tr.onState(ipn.NeedsLogin)
		time.Sleep(loginTimeout)
		synctest.Wait()
		tr.wantPhase(t, failed("fetch control key: connection refused"))
		tr.onState(ipn.NoState)
		tr.onState(ipn.NeedsLogin)
		time.Sleep(loginTimeout)
		synctest.Wait()
		tr.wantRequests(t, 1)

		tr.mu.Lock()
		tr.lastErr = ""
		tr.mu.Unlock()
		if err := tr.login(); err != nil {
			t.Fatal(err)
		}
		time.Sleep(loginTimeout)
		synctest.Wait()
		tr.wantPhase(t, failed("the control server sent no login link within 30s"))
		tr.wantRequests(t, 2)
		tr.onURL("https://login.test/late")
		tr.wantPhase(t, ready("https://login.test/late"))
	})
}

func TestARequestTheBackendRefusesFailsWithItsReason(t *testing.T) {
	tr := trackLogin(t)
	tr.fail = errors.New("cannot log in when state store is unhealthy")
	tr.onState(ipn.NeedsLogin)
	eventually(t, "the failure", func() bool { return tr.last().Phase == loginFailed })
	tr.wantPhase(t, failed("cannot log in when state store is unhealthy"))
}

func TestAnErrorFromTheControlServerFailsTheRequestAtOnce(t *testing.T) {
	tr := trackLogin(t)
	tr.onState(ipn.NeedsLogin)
	tr.onError("invalid key")
	tr.wantPhase(t, failed("invalid key"))
	tr.onURL("https://login.test/a")
	tr.onError("unrelated")
	tr.wantPhase(t, ready("https://login.test/a"))
}

func TestARequestInFlightIsCancelledOnlyOnceItIsNoLongerWanted(t *testing.T) {
	for name, c := range map[string]struct {
		then func(*trackedLogin)
		want error
	}{
		"a refusal arrives": {func(tr *trackedLogin) { tr.onError("invalid key") }, nil},
		"a link arrives":    {func(tr *trackedLogin) { tr.onURL("https://login.test/a") }, nil},
		"the node gets in":  {func(tr *trackedLogin) { tr.onState(ipn.Starting) }, context.Canceled},
		"the host asks again": {func(tr *trackedLogin) {
			tr.onError("invalid key")
			_ = tr.login()
		}, context.Canceled},
	} {
		t.Run(name, func(t *testing.T) {
			tr := trackLogin(t)
			sent := make(chan context.Context, 2)
			tr.request = func(ctx context.Context, asked bool) error {
				if asked {
					sent <- ctx
				}
				return nil
			}
			tr.onState(ipn.NeedsLogin)
			tr.onError("invalid key")
			if err := tr.login(); err != nil {
				t.Fatal(err)
			}
			first := <-sent
			c.then(tr)
			if got := first.Err(); !errors.Is(got, c.want) {
				t.Fatalf("the request's context says %v, want %v", got, c.want)
			}
		})
	}
}

func TestAskingToLogInReplacesTheLinkTheNodeHas(t *testing.T) {
	tr := trackLogin(t)
	tr.onState(ipn.NeedsLogin)
	if err := tr.login(); err != nil {
		t.Fatal(err)
	}
	tr.wantRequests(t, 1)
	tr.onURL("https://login.test/old")
	if err := tr.login(); err != nil {
		t.Fatal(err)
	}
	tr.wantPhase(t, fetching)
	tr.wantRequests(t, 2)
}

func TestLoggingOutAsksForALinkAgain(t *testing.T) {
	tr := trackLogin(t)
	tr.onState(ipn.NeedsLogin)
	tr.onURL("https://login.test/a")
	tr.onState(ipn.Starting)
	tr.wantPhase(t, idle)
	tr.onState(ipn.Running)
	tr.wantPhase(t, idle)
	if err := tr.login(); !errors.Is(err, errNoLoginNeeded) {
		t.Fatalf("login while running = %v", err)
	}
	// What a logout walks through (ipnlocal resetForProfileChangeLocked).
	tr.onState(ipn.Stopped)
	tr.onState(ipn.NoState)
	tr.onState(ipn.NeedsLogin)
	tr.wantPhase(t, fetching)
	tr.wantRequests(t, 2)
}

func TestANodeThatRegisteredAndIsStillStartingDoesNotReportAFailedLogin(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		tr := trackLogin(t)
		tr.onState(ipn.NeedsLogin)
		tr.wantPhase(t, fetching)
		tr.onState(ipn.Starting)
		time.Sleep(loginTimeout)
		synctest.Wait()
		tr.wantPhase(t, idle)
	})
}

func TestALoginThatWaitsForApprovalIsOver(t *testing.T) {
	for _, state := range []ipn.State{ipn.NeedsMachineAuth, ipn.Stopped} {
		tr := trackLogin(t)
		tr.onState(ipn.NeedsLogin)
		tr.onState(state)
		tr.wantPhase(t, idle)
	}
}

func TestTheBackendIsRestartedOnlyWhenAskedForAFreshLinkOrAfterALogout(t *testing.T) {
	yes := true
	n := &node{cfg: nodeConfig{AuthKey: "tskey-auth-k", AcceptRoutes: &yes, ExitNode: "auto:any"}}
	n.server = &tsnet.Server{Hostname: "laptop", ControlURL: "https://hs.test"}
	for _, c := range []struct {
		name      string
		asked     bool
		heldURL   string
		loggedOut bool
		restart   bool
	}{
		{name: "a registration under way"},
		{name: "the host asks", asked: true, restart: true},
		{name: "a link already held", heldURL: "https://hs.test/register/a", restart: true},
		{name: "after a logout", loggedOut: true, restart: true},
	} {
		current := ipn.NewPrefs()
		current.LoggedOut = c.loggedOut
		current.RouteAll = false
		options, restart := n.restartOptions(c.asked, c.heldURL, current)
		if restart != c.restart {
			t.Fatalf("%s: restart = %v", c.name, restart)
		}
		if !restart {
			continue
		}
		if options.AuthKey != "" {
			t.Fatalf("%s: the node would join with the key, without asking", c.name)
		}
		prefs := options.UpdatePrefs
		if prefs.ControlURL != "https://hs.test" || prefs.Hostname != "laptop" || !prefs.WantRunning {
			t.Fatalf("%s: %v", c.name, prefs.Pretty())
		}
		if restored := prefs.RouteAll && prefs.AutoExitNode == "any"; restored != c.loggedOut {
			t.Fatalf("%s: configured preferences restored = %v: %v", c.name, restored, prefs.Pretty())
		}
	}
}

func TestTheExitNodeLastChosenComesBackAfterALogout(t *testing.T) {
	testReset()
	ctx, cancel := context.WithCancel(context.Background())
	var mu sync.Mutex
	state, loggedOut := ipn.Running, false
	var applied []string
	fake := &fakeBackend{
		readStatus: func(context.Context) (*ipnstate.Status, error) {
			mu.Lock()
			defer mu.Unlock()
			return &ipnstate.Status{BackendState: state.String()}, nil
		},
		readPrefs: func(context.Context) (*ipn.Prefs, error) {
			mu.Lock()
			defer mu.Unlock()
			return &ipn.Prefs{LoggedOut: loggedOut}, nil
		},
		edit: func(_ context.Context, exit string) error {
			mu.Lock()
			defer mu.Unlock()
			applied = append(applied, exit)
			return nil
		},
	}
	n := &node{
		cb:        testCallbacks(),
		gate:      newGate(),
		cfg:       nodeConfig{ExitNode: "100.64.0.10"},
		ctx:       ctx,
		cancel:    cancel,
		startDone: make(chan struct{}),
		started:   true,
		digestDue: make(chan struct{}, 1),
		backend:   fake,
	}
	close(n.startDone)
	n.effectiveDNS.Store(&dns.Config{})
	n.wg.Add(1)
	go n.digestLoop(n.startExit())
	t.Cleanup(func() {
		cancel()
		n.wg.Wait()
		n.gate.close()
	})
	becomes := func(next ipn.State, out bool) {
		t.Helper()
		mu.Lock()
		state, loggedOut = next, out
		mu.Unlock()
		n.digestChanged()
		waitNetmap(t, "a "+next.String()+" digest", func() bool {
			var d digest
			return json.Unmarshal([]byte(testLastNetmap()), &d) == nil && d.State == next.String()
		})
	}
	expect := func(want ...string) {
		t.Helper()
		mu.Lock()
		defer mu.Unlock()
		if !slices.Equal(applied, want) {
			t.Fatalf("applied exit nodes = %q, want %q", applied, want)
		}
	}

	becomes(ipn.Running, false)
	expect("100.64.0.10")
	if _, err := n.request([]byte(`{"op":"set_exit_node","exit_node":"100.64.0.11"}`)); err != nil {
		t.Fatal(err)
	}
	becomes(ipn.NeedsLogin, true)
	expect("100.64.0.10", "100.64.0.11")
	becomes(ipn.Running, false)
	expect("100.64.0.10", "100.64.0.11", "100.64.0.11")
}

// The forms concord_mesh's `login_report` reads.
func TestALoginEventIsWrittenAsTheHostReadsIt(t *testing.T) {
	for _, c := range []struct {
		event loginEvent
		want  string
	}{
		{loginEvent{Phase: loginIdle}, `{"state":"idle"}`},
		{loginEvent{Phase: loginFetching}, `{"state":"fetching"}`},
		{loginEvent{Phase: loginReady, URL: "https://login.test/a"}, `{"state":"ready","url":"https://login.test/a"}`},
		{loginEvent{Phase: loginFailed, Error: "invalid key"}, `{"state":"failed","error":"invalid key"}`},
	} {
		got, err := json.Marshal(c.event)
		if err != nil || string(got) != c.want {
			t.Errorf("%+v is written as %s (%v), want %s", c.event, got, err, c.want)
		}
	}
}

func TestANodeThatNeedsALoginSaysItIsAskingForOne(t *testing.T) {
	testReset()
	h := startNode(t, nodeJSON(t, "", true))
	defer stopAndWatch(t, h)
	eventually(t, "a login event", func() bool { return len(testLoginEvents()) > 0 })
	var first loginEvent
	if err := json.Unmarshal([]byte(testLoginEvents()[0]), &first); err != nil || first != fetching {
		t.Fatalf("the first login event was %s (%v)", testLoginEvents()[0], err)
	}
	if reply, why := ask(t, h, 51, `{"op":"login"}`); reply != "{}" || why != "" {
		t.Fatalf("login: %q %q", reply, why)
	}
}
