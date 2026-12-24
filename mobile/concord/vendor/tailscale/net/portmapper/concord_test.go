// Concord: what the port mapper's patches hold, against a gateway on loopback.

package portmapper

import (
	"context"
	"errors"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"net/netip"
	"slices"
	"strings"
	"sync"
	"sync/atomic"
	"syscall"
	"testing"
	"time"

	M "github.com/sagernet/sing/common/metadata"
	"github.com/sagernet/tailscale/net/netmon"
	"github.com/sagernet/tailscale/util/eventbus"
)

type recordedDials struct {
	mu    sync.Mutex
	addrs []string
}

func (r *recordedDials) add(addr string) {
	r.mu.Lock()
	defer r.mu.Unlock()
	r.addrs = append(r.addrs, addr)
}

func (r *recordedDials) get() []string {
	r.mu.Lock()
	defer r.mu.Unlock()
	return slices.Clone(r.addrs)
}

func (r *recordedDials) dial(ctx context.Context, network, addr string) (net.Conn, error) {
	r.add(addr)
	return new(net.Dialer).DialContext(ctx, network, addr)
}

// proxyDialer stands for a host's Dialer that goes through a proxy: it records and refuses.
type proxyDialer struct{ asked recordedDials }

func (p *proxyDialer) DialContext(_ context.Context, _ string, to M.Socksaddr) (net.Conn, error) {
	p.asked.add(to.String())
	return nil, errors.New("the gateway is not on the proxy's network")
}

func (p *proxyDialer) ListenPacket(context.Context, M.Socksaddr) (net.PacketConn, error) {
	return nil, errors.New("no UDP through the proxy")
}

func newMonitor(t *testing.T, hooks netmon.Hooks) (*eventbus.Bus, *netmon.Monitor) {
	t.Helper()
	bus := eventbus.New()
	t.Cleanup(bus.Close)
	mon, err := netmon.New(bus, func(string, ...any) {}, hooks)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { mon.Close() })
	return bus, mon
}

func clientBehindGateway(t *testing.T, location string, hooks netmon.Hooks) *Client {
	t.Helper()
	ssdp, err := net.ListenUDP("udp4", &net.UDPAddr{IP: net.IPv4(127, 0, 0, 1)})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { ssdp.Close() })
	go func() {
		reply := []byte("HTTP/1.1 200 OK\r\nLOCATION: " + location +
			"\r\nST: urn:schemas-upnp-org:device:InternetGatewayDevice:1\r\nUSN: uuid:test::urn:schemas-upnp-org:device:InternetGatewayDevice:1\r\n\r\n")
		buf := make([]byte, 1500)
		for {
			_, from, err := ssdp.ReadFromUDPAddrPort(buf)
			if err != nil {
				return
			}
			ssdp.WriteToUDPAddrPort(reply, from)
		}
	}()
	bus, mon := newMonitor(t, hooks)
	c := NewClient(Config{EventBus: bus, NetMon: mon})
	c.testUPnPPort = uint16(ssdp.LocalAddr().(*net.UDPAddr).Port)
	loopback := netip.MustParseAddr("127.0.0.1")
	c.SetGatewayLookupFunc(func() (gw, self netip.Addr, ok bool) { return loopback, loopback, true })
	c.SetLocalPort(41641)
	return c
}

func mapUntil(t *testing.T, c *Client, what string, met func() bool) {
	t.Helper()
	deadline := time.Now().Add(30 * time.Second)
	for !met() {
		if time.Now().After(deadline) {
			t.Fatalf("timed out waiting for %s", what)
		}
		if _, err := c.Probe(context.Background()); err != nil {
			t.Fatalf("probing the gateway: %v", err)
		}
		c.GetCachedMappingOrStartCreatingOne()
		time.Sleep(100 * time.Millisecond)
	}
}

const wanIPConnection = "urn:schemas-upnp-org:service:WANIPConnection:1"

func igdDescription(service, controlURL string) string {
	return `<?xml version="1.0"?><root xmlns="urn:schemas-upnp-org:device-1-0"><device>` +
		`<deviceType>urn:schemas-upnp-org:device:InternetGatewayDevice:1</deviceType><deviceList><device>` +
		`<deviceType>urn:schemas-upnp-org:device:WANDevice:1</deviceType><deviceList><device>` +
		`<deviceType>urn:schemas-upnp-org:device:WANConnectionDevice:1</deviceType><serviceList><service>` +
		`<serviceType>` + service + `</serviceType><serviceId>urn:upnp-org:serviceId:WANIPConn1</serviceId>` +
		`<controlURL>` + controlURL + `</controlURL><eventSubURL>/evt</eventSubURL><SCPDURL>/scpd.xml</SCPDURL>` +
		`</service></serviceList></device></deviceList></device></deviceList></device></root>`
}

func TestAPortMapDialerDialsTheGatewayInPlaceOfTheDialer(t *testing.T) {
	var described atomic.Int64
	gateway := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		described.Add(1)
		http.NotFound(w, r)
	}))
	defer gateway.Close()
	proxy := new(proxyDialer)
	device := new(recordedDials)
	c := clientBehindGateway(t, gateway.URL+"/desc.xml", netmon.Hooks{Dialer: proxy, PortMapDialer: device.dial})
	defer c.Close()

	mapUntil(t, c, "a description request or a dial through the Dialer", func() bool {
		return described.Load() != 0 || len(proxy.asked.get()) != 0
	})
	if asked := proxy.asked.get(); len(asked) != 0 {
		t.Fatalf("the Dialer was asked for %v", asked)
	}
	if !slices.Contains(device.get(), gateway.Listener.Addr().String()) {
		t.Fatalf("the PortMapDialer was asked for %v, want %s", device.get(), gateway.Listener.Addr())
	}
}

func TestUPnPWithAPortMapDialerReachesOnlyTheGateway(t *testing.T) {
	for _, tt := range []struct {
		name, service string
		redirect      bool
	}{
		{"a control URL on another host", wanIPConnection, false},
		{"a legacy control URL on another host", "urn:dslforum-org:service:WANIPConnection:1", false},
		{"a redirect to another host", wanIPConnection, true},
	} {
		t.Run(tt.name, func(t *testing.T) {
			other, err := net.Listen("tcp6", "[::1]:0")
			if err != nil {
				t.Fatal(err)
			}
			defer other.Close()
			var reached atomic.Int64
			go func() {
				for {
					conn, err := other.Accept()
					if err != nil {
						return
					}
					reached.Add(1)
					conn.Close()
				}
			}()
			elsewhere := "http://" + other.Addr().String()
			var described atomic.Int64
			gateway := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				if r.URL.Path != "/desc.xml" {
					http.NotFound(w, r)
					return
				}
				described.Add(1)
				if tt.redirect {
					http.Redirect(w, r, elsewhere+"/desc.xml", http.StatusFound)
					return
				}
				io.WriteString(w, igdDescription(tt.service, elsewhere+"/ctl"))
			}))
			defer gateway.Close()
			device := new(recordedDials)
			c := clientBehindGateway(t, gateway.URL+"/desc.xml", netmon.Hooks{PortMapDialer: device.dial})
			defer c.Close()

			// A second description request means the first mapping attempt has ended.
			mapUntil(t, c, "two description requests", func() bool { return described.Load() >= 2 })
			if n := reached.Load(); n != 0 {
				t.Fatalf("%d connections left the device for a host other than the gateway", n)
			}
			for _, addr := range device.get() {
				if addr != gateway.Listener.Addr().String() {
					t.Fatalf("the PortMapDialer was asked for %s", addr)
				}
			}
		})
	}
}

func TestClosingEndsWhileTheGatewayHoldsItsAnswerToADeletion(t *testing.T) {
	deleting := make(chan struct{}, 1)
	answer := make(chan struct{})
	reply := func(w http.ResponseWriter, action, body string) {
		io.WriteString(w, `<?xml version="1.0"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body><u:`+
			action+`Response xmlns:u="`+wanIPConnection+`">`+body+`</u:`+action+`Response></s:Body></s:Envelope>`)
	}
	gateway := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		io.Copy(io.Discard, r.Body)
		action := r.Header.Get("SOAPACTION")
		switch {
		case r.URL.Path == "/desc.xml":
			io.WriteString(w, igdDescription(wanIPConnection, "/ctl"))
		case strings.Contains(action, "#AddPortMapping"):
			reply(w, "AddPortMapping", "")
		case strings.Contains(action, "#GetExternalIPAddress"):
			reply(w, "GetExternalIPAddress", "<NewExternalIPAddress>203.0.113.7</NewExternalIPAddress>")
		case strings.Contains(action, "#DeletePortMapping"):
			select {
			case deleting <- struct{}{}:
			default:
			}
			<-answer
		default:
			http.NotFound(w, r)
		}
	}))
	defer gateway.Close()
	c := clientBehindGateway(t, gateway.URL+"/desc.xml", netmon.Hooks{PortMapDialer: new(recordedDials).dial})
	closed := make(chan struct{})
	closing := false
	shut := func() {
		closing = true
		go func() {
			defer close(closed)
			c.Close()
		}()
	}
	defer func() {
		close(answer)
		if !closing {
			shut()
		}
		<-closed
	}()

	mapUntil(t, c, "a mapping", c.HaveMapping)
	select {
	case <-deleting:
		t.Fatal("the mapping was released before the client was closed")
	default:
	}
	shut()
	select {
	case <-deleting:
	case <-closed:
		t.Fatal("the client closed without asking the gateway to delete its mapping")
	case <-time.After(10 * time.Second):
		t.Fatal("closing the client did not ask the gateway to delete its mapping")
	}
	select {
	case <-closed:
	case <-time.After(15 * time.Second):
		t.Fatal("the client did not close while the gateway held its answer to DeletePortMapping")
	}
}

func TestThePortMappersSocketsPassTheHostsControl(t *testing.T) {
	var opened recordedDials
	bus, mon := newMonitor(t, netmon.Hooks{Control: func(network, _ string, _ syscall.RawConn) error {
		opened.add(network)
		return nil
	}})
	c := NewClient(Config{EventBus: bus, NetMon: mon})
	defer c.Close()
	socket, err := c.listenPacket(context.Background(), "udp4", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	socket.Close()
	if !slices.Contains(opened.get(), "udp4") {
		t.Fatalf("the host's Control saw %v, want the port mapper's udp4 socket", opened.get())
	}
}
