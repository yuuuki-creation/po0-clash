//go:build ctstest

package main

import (
	"bytes"
	"net"
	"net/url"
	"os"
	"os/exec"
	"testing"
)

func TestControlRequestsDoNotGoToTheEnvironmentsProxy(t *testing.T) {
	const envProxy = "192.0.2.99:3128"
	if os.Getenv("CONCORD_TEST_ENV_PROXY") == "" {
		// net/http reads the proxy variables once in a process.
		cmd := exec.Command(os.Args[0], "-test.run=^"+t.Name()+"$", "-test.count=1", "-test.v", "-test.timeout=90s")
		cmd.Env = append(os.Environ(), "CONCORD_TEST_ENV_PROXY=1",
			"HTTP_PROXY=http://"+envProxy, "http_proxy=http://"+envProxy,
			"HTTPS_PROXY=http://"+envProxy, "https_proxy=http://"+envProxy,
			"NO_PROXY=", "no_proxy=", "REQUEST_METHOD=")
		out, err := cmd.CombinedOutput()
		if err != nil || !bytes.Contains(out, []byte("--- PASS: "+t.Name())) {
			t.Fatalf("with a proxy in the environment: %v\n%s", err, out)
		}
		return
	}

	control := startFakeControl(t, "tskey-auth-test")
	controlURL, err := url.Parse(control.server.URL)
	if err != nil {
		t.Fatal(err)
	}
	// net/http never proxies a loopback address, so the control server needs another one.
	host := net.JoinHostPort("192.0.2.10", controlURL.Port())

	testReset()
	proxy := startDialerProxy(t, "")
	proxy.carry(host, controlURL.Host)
	h := startNode(t, viaNodeJSON(t, "http://"+host))
	defer stopAndWatch(t, h)

	eventually(t, "the node to reach the control server or the environment's proxy", func() bool {
		return proxy.asked(envProxy) || !control.nodeKey().IsZero()
	})
	if proxy.asked(envProxy) {
		proxy.mu.Lock()
		defer proxy.mu.Unlock()
		t.Fatalf("the host's dialer was asked for the environment's proxy: %v", proxy.streams)
	}
}
