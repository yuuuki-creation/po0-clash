//go:build ctstest

package main

import (
	"bufio"
	"context"
	"encoding/base64"
	"encoding/binary"
	"encoding/json"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"net/netip"
	"slices"
	"sync"
	"testing"
	"time"

	"github.com/sagernet/tailscale/control/controlbase"
	"github.com/sagernet/tailscale/control/controlhttp/controlhttpcommon"
	"github.com/sagernet/tailscale/tailcfg"
	"github.com/sagernet/tailscale/types/key"
	"github.com/sagernet/tailscale/util/zstdframe"
	"golang.org/x/net/http2"
)

const fakeUser = "test@fake.test"

// fakeControl speaks enough of the control protocol to register a node: it takes the auth keys
// in accepts, refuses any other, and gives a node without one a login link that approve answers.
type fakeControl struct {
	key    key.MachinePrivate
	server *httptest.Server
	done   chan struct{}
	// derp is the map every netmap carries; set before a node connects.
	derp *tailcfg.DERPMap
	// peers are the other nodes of every netmap; set before a node connects.
	peers []*tailcfg.Node

	mu sync.Mutex
	// mapped is the key of the node that last asked for a netmap.
	mapped  key.NodePublic
	accepts []string
	// sent is the auth key of each registration that was not a logout or a wait on a link.
	sent []string
	// noLink, if set, is why a node without an auth key is refused.
	noLink   string
	approved chan struct{}
	expired  bool
	changed  chan struct{}
}

func startFakeControl(t *testing.T, accepts ...string) *fakeControl {
	t.Helper()
	f := &fakeControl{
		key:      key.NewMachine(),
		done:     make(chan struct{}),
		accepts:  accepts,
		approved: make(chan struct{}),
		changed:  make(chan struct{}),
	}
	f.server = httptest.NewServer(http.HandlerFunc(f.serve))
	t.Cleanup(func() {
		close(f.done)
		f.server.CloseClientConnections()
		f.server.Close()
	})
	return f
}

func (f *fakeControl) serve(w http.ResponseWriter, r *http.Request) {
	switch r.URL.Path {
	case "/key":
		_ = json.NewEncoder(w).Encode(tailcfg.OverTLSPublicKeyResponse{PublicKey: f.key.Public()})
	case "/ts2021":
		init, err := base64.StdEncoding.DecodeString(r.Header.Get(controlhttpcommon.HandshakeHeaderName))
		if err != nil {
			http.Error(w, err.Error(), http.StatusBadRequest)
			return
		}
		w.Header().Set("Upgrade", controlhttpcommon.UpgradeHeaderValue)
		w.Header().Set("Connection", "upgrade")
		w.WriteHeader(http.StatusSwitchingProtocols)
		raw, buffered, err := w.(http.Hijacker).Hijack()
		if err != nil {
			return
		}
		defer raw.Close()
		ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
		defer cancel()
		conn, err := controlbase.Server(ctx, bufferedConn{raw, buffered.Reader}, f.key, init)
		if err != nil {
			return
		}
		go func() {
			<-f.done
			raw.Close()
		}()
		(&http2.Server{}).ServeConn(conn, &http2.ServeConnOpts{Handler: http.HandlerFunc(f.machine)})
	default:
		http.NotFound(w, r)
	}
}

type bufferedConn struct {
	net.Conn
	r *bufio.Reader
}

func (c bufferedConn) Read(b []byte) (int, error) { return c.r.Read(b) }

func (f *fakeControl) machine(w http.ResponseWriter, r *http.Request) {
	body, err := io.ReadAll(r.Body)
	if err != nil {
		return
	}
	switch r.URL.Path {
	case "/machine/register":
		var req tailcfg.RegisterRequest
		if json.Unmarshal(body, &req) != nil {
			return
		}
		_ = json.NewEncoder(w).Encode(f.register(r.Context(), &req))
	case "/machine/map":
		var req tailcfg.MapRequest
		if json.Unmarshal(body, &req) != nil {
			return
		}
		f.netmap(w, r, &req)
	}
}

func (f *fakeControl) register(ctx context.Context, req *tailcfg.RegisterRequest) tailcfg.RegisterResponse {
	in := tailcfg.RegisterResponse{
		MachineAuthorized: true,
		User:              tailcfg.User{ID: 1},
		Login:             tailcfg.Login{LoginName: fakeUser},
	}
	if !req.Expiry.IsZero() && req.Expiry.Before(time.Now()) {
		return tailcfg.RegisterResponse{}
	}
	if req.Followup != "" {
		select {
		case <-f.approved:
			return in
		case <-ctx.Done():
		case <-f.done:
		}
		return tailcfg.RegisterResponse{Error: "the link was abandoned"}
	}
	authKey := ""
	if req.Auth != nil {
		authKey = req.Auth.AuthKey
	}
	f.mu.Lock()
	defer f.mu.Unlock()
	f.sent = append(f.sent, authKey)
	f.expired = false
	switch {
	case slices.Contains(f.accepts, authKey):
		return in
	case authKey != "":
		return tailcfg.RegisterResponse{Error: "invalid key"}
	case f.noLink != "":
		return tailcfg.RegisterResponse{Error: f.noLink}
	default:
		return tailcfg.RegisterResponse{AuthURL: f.server.URL + "/register/link"}
	}
}

func (f *fakeControl) netmap(w http.ResponseWriter, r *http.Request, req *tailcfg.MapRequest) {
	for {
		f.mu.Lock()
		f.mapped = req.NodeKey
		expired, changed := f.expired, f.changed
		f.mu.Unlock()
		self := &tailcfg.Node{
			ID:                1,
			StableID:          "n1",
			User:              1,
			Name:              "test.fake.test.",
			Key:               req.NodeKey,
			Addresses:         []netip.Prefix{netip.MustParsePrefix("100.64.0.1/32")},
			AllowedIPs:        []netip.Prefix{netip.MustParsePrefix("100.64.0.1/32")},
			MachineAuthorized: true,
		}
		if expired {
			self.KeyExpiry = time.Now().Add(-time.Hour)
		}
		text, err := json.Marshal(tailcfg.MapResponse{
			Node:         self,
			DERPMap:      f.derp,
			Peers:        f.peers,
			Domain:       "fake.test",
			UserProfiles: []tailcfg.UserProfile{{ID: 1, LoginName: fakeUser}},
		})
		if err != nil {
			return
		}
		if req.Compress == "zstd" {
			text = zstdframe.AppendEncode(nil, text)
		}
		var size [4]byte
		binary.LittleEndian.PutUint32(size[:], uint32(len(text)))
		if _, err := w.Write(append(size[:], text...)); err != nil || !req.Stream {
			return
		}
		w.(http.Flusher).Flush()
		select {
		case <-changed:
		case <-r.Context().Done():
			return
		case <-f.done:
			return
		}
	}
}

func (f *fakeControl) expire() {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.expired = true
	close(f.changed)
	f.changed = make(chan struct{})
}

func (f *fakeControl) nodeKey() key.NodePublic {
	f.mu.Lock()
	defer f.mu.Unlock()
	return f.mapped
}

func (f *fakeControl) approve() { close(f.approved) }

func (f *fakeControl) keysSent() []string {
	f.mu.Lock()
	defer f.mu.Unlock()
	return slices.Clone(f.sent)
}
