//go:build ctstest

package main

import (
	"bytes"
	"encoding/json"
	"path/filepath"
	"testing"
	"time"

	"github.com/sagernet/tailscale/ipn"
	"github.com/sagernet/tailscale/tsnet"
)

type keyedNode struct {
	t        *testing.T
	control  *fakeControl
	stateDir string
	inMemory bool
	h        int64
	id       uint64
	before   int
}

func (k *keyedNode) start(authKey string) {
	k.t.Helper()
	testReset()
	k.before = len(k.control.keysSent())
	config, err := json.Marshal(map[string]any{
		"hostname":        "test",
		"control_url":     k.control.server.URL,
		"auth_key":        authKey,
		"state_dir":       k.stateDir,
		"state_in_memory": k.inMemory,
		"ephemeral":       k.inMemory,
	})
	if err != nil {
		k.t.Fatal(err)
	}
	k.h = startNode(k.t, string(config))
}

func (k *keyedNode) stop() {
	if k.h != 0 {
		testStop(k.h)
		k.h = 0
	}
}

func newKeyedNode(t *testing.T, control *fakeControl) *keyedNode {
	k := &keyedNode{t: t, control: control, stateDir: t.TempDir()}
	t.Cleanup(k.stop)
	return k
}

func (k *keyedNode) waitLogin(want loginPhase) loginEvent {
	k.t.Helper()
	var got loginEvent
	k.eventually("a "+string(want)+" login", func() bool {
		events := testLoginEvents()
		return len(events) > 0 &&
			json.Unmarshal([]byte(events[len(events)-1]), &got) == nil && got.Phase == want
	})
	return got
}

func (k *keyedNode) waitIn() {
	k.t.Helper()
	k.eventually("the node to get in", func() bool {
		var d digest
		return json.Unmarshal([]byte(testLastNetmap()), &d) == nil &&
			(d.State == "Starting" || d.State == "Running") && d.Self != nil
	})
}

func (k *keyedNode) eventually(what string, met func() bool) {
	k.t.Helper()
	deadline := time.Now().Add(20 * time.Second)
	for !met() {
		if time.Now().After(deadline) {
			k.t.Fatalf("timed out waiting for %s; keys sent %q, login events %q",
				what, k.control.keysSent(), testLoginEvents())
		}
		time.Sleep(5 * time.Millisecond)
	}
}

func (k *keyedNode) wantKey(want string) {
	k.t.Helper()
	k.eventually("a registration", func() bool { return len(k.control.keysSent()) > k.before })
	if got := k.control.keysSent()[k.before]; got != want {
		k.t.Fatalf("the node registered with key %q, want %q; keys sent %q", got, want, k.control.keysSent())
	}
}

func (k *keyedNode) request(id uint64, op string) {
	k.t.Helper()
	if reply, why := ask(k.t, k.h, id, `{"op":"`+op+`"}`); reply != "{}" || why != "" {
		k.t.Fatalf("%s: %q %q", op, reply, why)
	}
}

func TestAskingToLogInAfterARefusedKeyGivesALink(t *testing.T) {
	control := startFakeControl(t)
	n := newKeyedNode(t, control)
	n.start("tskey-refused")
	n.wantKey("tskey-refused")
	n.waitLogin(loginFailed)
	n.request(1, "login")
	n.waitLogin(loginReady)
	if sent := control.keysSent(); sent[len(sent)-1] != "" {
		t.Fatalf("the link was asked for with a key: %q", sent)
	}
}

func TestALinkTheControlServerRefusesFailsTheRequestWithItsReason(t *testing.T) {
	control := startFakeControl(t)
	control.noLink = "no new devices"
	n := newKeyedNode(t, control)
	n.start("")
	n.waitLogin(loginFailed)
	n.request(1, "login")
	if got := n.waitLogin(loginFailed); got.Error != control.noLink {
		t.Fatalf("the request failed with %q, want %q", got.Error, control.noLink)
	}
}

func TestAKeyIsNotSentAgainAfterALogout(t *testing.T) {
	control := startFakeControl(t, "tskey-first", "tskey-second")
	n := newKeyedNode(t, control)
	n.start("tskey-first")
	n.wantKey("tskey-first")
	n.waitIn()
	n.request(1, "logout")
	n.waitLogin(loginReady)
	n.stop()

	n.start("tskey-first")
	n.wantKey("")
	n.waitLogin(loginReady)
	n.stop()

	n.start("tskey-second")
	n.wantKey("tskey-second")
	n.waitIn()
}

func TestAKeyRetiresOnTheNextStateAfterAWriteFailure(t *testing.T) {
	const key = "tskey-spent"
	next := newKeyedNode(t, startFakeControl(t))
	next.stateDir = filepath.Join(next.stateDir, "node")
	s := openNodeStore(t, next.stateDir)
	n := &node{cb: testCallbacks(), gate: newGate(), server: &tsnet.Server{Store: s}, authKey: key}
	n.signingIn.Store(true)
	withStateDirOffline(t, next.stateDir, func() {
		n.retireAuthKeyOnceIn(ipn.Starting)
	})
	if _, err := s.ReadState(retiredAuthKey); err != ipn.ErrStateNotExist {
		t.Fatalf("failed write left a retirement record: %v", err)
	}
	n.retireAuthKeyOnceIn(ipn.Running)
	if n.signingIn.Load() {
		t.Error("retirement still pending after recovery")
	}
	if got, err := openNodeStore(t, next.stateDir).ReadState(retiredAuthKey); err != nil || !bytes.Equal(got, hashAuthKey(key)) {
		t.Errorf("retired key hash missing after recovery: %v", err)
	}
	next.start(key)
	next.wantKey("")
}

func TestARefusedKeyIsNotSentAgainAfterASignInByHand(t *testing.T) {
	control := startFakeControl(t)
	n := newKeyedNode(t, control)
	n.start("tskey-spent")
	n.waitLogin(loginFailed)
	n.request(1, "login")
	n.waitLogin(loginReady)
	control.approve()
	n.waitIn()
	n.stop()

	n.start("tskey-spent")
	n.wantKey("")
}

func TestAKeyNobodyTookOverFromIsSentAtEveryStartAndWhenTheNodeExpires(t *testing.T) {
	control := startFakeControl(t, "tskey-reusable")
	n := newKeyedNode(t, control)
	n.start("tskey-reusable")
	n.wantKey("tskey-reusable")
	n.waitIn()
	n.stop()

	n.start("tskey-reusable")
	n.wantKey("tskey-reusable")
	n.waitIn()
	before := len(control.keysSent())
	control.expire()
	n.eventually("the node to register again", func() bool { return len(control.keysSent()) > before })
	if got := control.keysSent()[before]; got != "tskey-reusable" {
		t.Fatalf("the expired node registered with key %q", got)
	}
}

func TestAnEphemeralNodeForgetsALogoutWithItsIdentity(t *testing.T) {
	control := startFakeControl(t, "tskey-ephemeral")
	n := newKeyedNode(t, control)
	n.inMemory = true
	n.start("tskey-ephemeral")
	n.waitIn()
	n.request(1, "logout")
	n.waitLogin(loginReady)
	n.stop()

	n.start("tskey-ephemeral")
	n.wantKey("tskey-ephemeral")
}
