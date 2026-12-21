package engine

import (
	"bufio"
	"bytes"
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"sort"
	"strings"
	"sync"
	"time"

	"github.com/yuuuki-creation/po0-clash/core-go/internal/config"
	"github.com/yuuuki-creation/po0-clash/core-go/internal/model"
)

const (
	maxLogEntries     = 500
	maxTrafficHistory = 60
)

type Engine struct {
	dataDir  string
	onChange func(string)

	mu            sync.RWMutex
	mihomoPath    string
	state         model.EngineState
	cmd           *exec.Cmd
	socketPath    string
	baseURL       string
	secret        string
	direct        config.DirectListener
	routeMode     string
	mixedPort     uint16
	coreVersion   string
	httpClient    *http.Client
	streamCancel  context.CancelFunc
	traffic       model.Traffic
	history       []model.Traffic
	memory        uint64
	logs          []model.LogEntry
	intentional   bool
}

func New(dataDir, mihomoPath string, onChange func(string)) *Engine {
	return &Engine{
		dataDir:    dataDir,
		mihomoPath: mihomoPath,
		onChange:   onChange,
		state:      model.EngineState{State: "stopped"},
		history:    make([]model.Traffic, 0, maxTrafficHistory),
		logs:       make([]model.LogEntry, 0, maxLogEntries),
	}
}

func (e *Engine) SetMihomoPath(path string) {
	e.mu.Lock()
	e.mihomoPath = path
	e.mu.Unlock()
}

func (e *Engine) State() model.EngineState {
	e.mu.RLock()
	defer e.mu.RUnlock()
	return e.state
}

func (e *Engine) SocketPath() string {
	e.mu.RLock()
	defer e.mu.RUnlock()
	return e.socketPath
}

func (e *Engine) CoreVersion() string {
	e.mu.RLock()
	defer e.mu.RUnlock()
	return e.coreVersion
}

func (e *Engine) DirectProxyURL() string {
	e.mu.RLock()
	defer e.mu.RUnlock()
	if e.state.State != "running" || e.direct.Port == 0 {
		return ""
	}
	return e.direct.ProxyURL()
}

func (e *Engine) Traffic() model.Traffic {
	e.mu.RLock()
	defer e.mu.RUnlock()
	return e.traffic
}

func (e *Engine) TrafficHistory() []model.Traffic {
	e.mu.RLock()
	defer e.mu.RUnlock()
	out := make([]model.Traffic, len(e.history))
	copy(out, e.history)
	return out
}

func (e *Engine) Memory() uint64 {
	e.mu.RLock()
	defer e.mu.RUnlock()
	return e.memory
}

func (e *Engine) Logs() []model.LogEntry {
	e.mu.RLock()
	defer e.mu.RUnlock()
	out := make([]model.LogEntry, len(e.logs))
	copy(out, e.logs)
	return out
}

func (e *Engine) ClearLogs() {
	e.mu.Lock()
	e.logs = e.logs[:0]
	e.mu.Unlock()
}

func (e *Engine) AppendLog(level, message string) {
	e.mu.Lock()
	e.logs = append(e.logs, model.LogEntry{
		Type:    level,
		Payload: message,
		At:      time.Now().Unix(),
	})
	if len(e.logs) > maxLogEntries {
		e.logs = e.logs[len(e.logs)-maxLogEntries:]
	}
	e.mu.Unlock()
}

func (e *Engine) Start(baseYAML, mode, routeMode string, opts model.EngineOptions, ov model.ProfileOverride, tunFD *int) error {
	e.Stop()

	e.mu.Lock()
	bin := e.mihomoPath
	e.state = model.EngineState{State: "starting"}
	e.intentional = false
	e.mu.Unlock()
	e.emit("status")

	if bin == "" {
		return e.fail("未找到 mihomo 内核可执行文件")
	}
	if _, err := os.Stat(bin); err != nil {
		return e.fail(fmt.Sprintf("mihomo 内核不可用: %v", err))
	}

	var sockPath, ctrlAddr, baseURL string
	if runtime.GOOS == "windows" {
		ctrlAddr = fmt.Sprintf("127.0.0.1:%d", freePort())
		baseURL = "http://" + ctrlAddr
	} else {
		sockPath = filepath.Join(os.TempDir(), fmt.Sprintf("po0-clash-%d.sock", os.Getpid()))
		_ = os.Remove(sockPath)
		baseURL = "http://unix"
	}
	secret := randomHex(16)
	directPort := freePort()
	direct := config.DirectListener{
		Port:     directPort,
		Username: "po0",
		Password: randomHex(12),
	}

	assembled, err := config.Assemble(config.AssembleParams{
		BaseYAML:       baseYAML,
		Mode:           mode,
		RouteMode:      routeMode,
		TunFD:          tunFD,
		SocketPath:     sockPath,
		ControllerAddr: ctrlAddr,
		Secret:         secret,
		Direct:         direct,
		Options:        opts,
		Override:       ov,
	})
	if err != nil {
		return e.fail(err.Error())
	}

	cfgDir := filepath.Join(e.dataDir, "runtime")
	_ = os.MkdirAll(cfgDir, 0o755)
	cfgPath := filepath.Join(cfgDir, "config.yaml")
	if err := os.WriteFile(cfgPath, []byte(assembled), 0o600); err != nil {
		return e.fail(err.Error())
	}

	cmd := exec.Command(bin, "-d", e.dataDir, "-f", cfgPath)
	stderrPipe, _ := cmd.StderrPipe()
	if err := cmd.Start(); err != nil {
		return e.fail(fmt.Sprintf("启动 mihomo 失败: %v", err))
	}

	client := newControllerClient(sockPath, 10*time.Second)

	go func() {
		if stderrPipe == nil {
			return
		}
		sc := bufio.NewScanner(stderrPipe)
		for sc.Scan() {
			e.AppendLog("warning", sc.Text())
		}
	}()

	ready := false
	version := ""
	for i := 0; i < 40; i++ {
		if cmd.ProcessState != nil {
			break
		}
		if v, err := fetchVersion(client, baseURL, secret); err == nil {
			ready = true
			version = v
			break
		}
		time.Sleep(150 * time.Millisecond)
	}
	if !ready {
		_ = cmd.Process.Kill()
		_, _ = cmd.Process.Wait()
		return e.fail("mihomo 控制通道启动超时")
	}

	mixedPort := opts.MixedPort
	if mixedPort == 0 {
		mixedPort = model.DefaultMixedPort
	}
	if routeMode == "systemProxy" {
		if err := SetSystemProxy(mixedPort, opts.BypassDomains); err != nil {
			e.AppendLog("warning", "设置系统代理失败: "+err.Error())
		}
	} else {
		ClearSystemProxy()
	}

	streamCtx, streamCancel := context.WithCancel(context.Background())

	e.mu.Lock()
	e.cmd = cmd
	e.socketPath = sockPath
	if sockPath == "" {
		e.socketPath = ctrlAddr
	}
	e.baseURL = baseURL
	e.secret = secret
	e.direct = direct
	e.routeMode = routeMode
	e.mixedPort = mixedPort
	e.coreVersion = version
	e.httpClient = client
	e.streamCancel = streamCancel
	e.state = model.EngineState{State: "running"}
	e.mu.Unlock()

	e.AppendLog("info", fmt.Sprintf("[Core] mihomo %s started via %s", version, e.SocketPath()))
	e.emit("status")
	e.emit("groups")

	go e.watchProcess(cmd)
	go e.streamTraffic(streamCtx, sockPath, baseURL, secret)
	go e.streamLogs(streamCtx, sockPath, baseURL, secret, opts.LogLevel)
	go e.pollMemory(streamCtx, client, baseURL, secret)

	return nil
}

func (e *Engine) Stop() {
	e.mu.Lock()
	e.intentional = true
	cmd := e.cmd
	cancel := e.streamCancel
	sock := e.socketPath
	e.cmd = nil
	e.streamCancel = nil
	e.httpClient = nil
	e.traffic = model.Traffic{}
	e.memory = 0
	e.state = model.EngineState{State: "stopped"}
	e.mu.Unlock()

	if cancel != nil {
		cancel()
	}
	ClearSystemProxy()
	if cmd != nil && cmd.Process != nil {
		_ = cmd.Process.Signal(os.Interrupt)
		done := make(chan struct{})
		go func() {
			_ = cmd.Wait()
			close(done)
		}()
		select {
		case <-done:
		case <-time.After(2 * time.Second):
			_ = cmd.Process.Kill()
			<-done
		}
	}
	if sock != "" && runtime.GOOS != "windows" {
		_ = os.Remove(sock)
	}
	e.emit("status")
}

func (e *Engine) CrashForTest() {
	e.mu.Lock()
	cmd := e.cmd
	e.intentional = false
	e.mu.Unlock()
	if cmd != nil && cmd.Process != nil {
		_ = cmd.Process.Kill()
	}
}

func (e *Engine) watchProcess(cmd *exec.Cmd) {
	err := cmd.Wait()
	e.mu.Lock()
	if e.cmd != cmd {
		e.mu.Unlock()
		return
	}
	intentional := e.intentional
	cancel := e.streamCancel
	e.cmd = nil
	e.streamCancel = nil
	e.httpClient = nil
	e.traffic = model.Traffic{}
	if intentional {
		e.state = model.EngineState{State: "stopped"}
	} else {
		msg := "mihomo 进程异常退出"
		if err != nil {
			msg = fmt.Sprintf("mihomo 进程异常退出: %v", err)
		}
		e.state = model.EngineState{State: "failed", Message: msg}
	}
	e.mu.Unlock()

	if cancel != nil {
		cancel()
	}
	if !intentional {
		ClearSystemProxy()
		e.AppendLog("error", "[Core] mihomo exited unexpectedly")
	}
	e.emit("status")
}

func (e *Engine) fail(msg string) error {
	e.mu.Lock()
	e.state = model.EngineState{State: "failed", Message: msg}
	e.mu.Unlock()
	e.AppendLog("error", "[Core] "+msg)
	e.emit("status")
	return errors.New(msg)
}

func (e *Engine) emit(kind string) {
	if e.onChange != nil {
		e.onChange(kind)
	}
}

func (e *Engine) apiDo(method, path string, body any) ([]byte, error) {
	e.mu.RLock()
	client := e.httpClient
	secret := e.secret
	baseURL := e.baseURL
	e.mu.RUnlock()
	if client == nil {
		return nil, errors.New("核心未运行")
	}
	var reader io.Reader
	if body != nil {
		raw, err := json.Marshal(body)
		if err != nil {
			return nil, err
		}
		reader = bytes.NewReader(raw)
	}
	req, err := http.NewRequest(method, baseURL+path, reader)
	if err != nil {
		return nil, err
	}
	if secret != "" {
		req.Header.Set("Authorization", "Bearer "+secret)
	}
	if body != nil {
		req.Header.Set("Content-Type", "application/json")
	}
	resp, err := client.Do(req)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()
	data, _ := io.ReadAll(resp.Body)
	if resp.StatusCode >= 300 {
		return nil, fmt.Errorf("mihomo API %s %s: HTTP %d %s", method, path, resp.StatusCode, strings.TrimSpace(string(data)))
	}
	return data, nil
}

func (e *Engine) PatchMode(mode string) error {
	_, err := e.apiDo(http.MethodPatch, "/configs", map[string]any{"mode": mode})
	return err
}

func (e *Engine) Groups() ([]model.ProxyGroup, error) {
	data, err := e.apiDo(http.MethodGet, "/proxies", nil)
	if err != nil {
		return nil, err
	}
	var resp struct {
		Proxies map[string]struct {
			Name    string   `json:"name"`
			Type    string   `json:"type"`
			Now     string   `json:"now"`
			All     []string `json:"all"`
			Icon    string   `json:"icon"`
			History []struct {
				Delay uint32 `json:"delay"`
			} `json:"history"`
		} `json:"proxies"`
	}
	if err := json.Unmarshal(data, &resp); err != nil {
		return nil, err
	}
	groups := make([]model.ProxyGroup, 0)
	for name, p := range resp.Proxies {
		if len(p.All) == 0 || name == "GLOBAL" {
			continue
		}
		nodes := make([]model.Node, 0, len(p.All))
		for _, n := range p.All {
			info := resp.Proxies[n]
			var delay *uint32
			if len(info.History) > 0 {
				d := info.History[len(info.History)-1].Delay
				delay = &d
			}
			kind := info.Type
			if kind == "" {
				kind = "Proxy"
			}
			nodes = append(nodes, model.Node{Name: n, Kind: kind, Delay: delay})
		}
		var nowPtr *string
		if p.Now != "" {
			s := p.Now
			nowPtr = &s
		}
		var iconPtr *string
		if p.Icon != "" {
			s := p.Icon
			iconPtr = &s
		}
		groups = append(groups, model.ProxyGroup{
			Name:       name,
			Kind:       p.Type,
			Selectable: strings.EqualFold(p.Type, "Selector"),
			Now:        nowPtr,
			Nodes:      nodes,
			Icon:       iconPtr,
		})
	}
	sort.Slice(groups, func(i, j int) bool { return groups[i].Name < groups[j].Name })
	return groups, nil
}

func (e *Engine) SelectNode(group, node string) error {
	_, err := e.apiDo(http.MethodPut, "/proxies/"+url.PathEscape(group), map[string]string{"name": node})
	if err == nil {
		e.emit("groups")
		e.emit("status")
	}
	return err
}

func (e *Engine) TestNodeDelay(node, testURL string) (uint32, error) {
	if testURL == "" {
		testURL = model.DefaultDelayURL
	}
	q := fmt.Sprintf("/proxies/%s/delay?timeout=3000&url=%s", url.PathEscape(node), url.QueryEscape(testURL))
	data, err := e.apiDo(http.MethodGet, q, nil)
	if err != nil {
		return 0, nil
	}
	var resp struct {
		Delay uint32 `json:"delay"`
	}
	if err := json.Unmarshal(data, &resp); err != nil {
		return 0, nil
	}
	return resp.Delay, nil
}

func (e *Engine) Connections() (model.Connections, error) {
	data, err := e.apiDo(http.MethodGet, "/connections", nil)
	if err != nil {
		return model.Connections{Items: []model.Connection{}}, nil
	}
	var resp struct {
		UploadTotal   uint64 `json:"uploadTotal"`
		DownloadTotal uint64 `json:"downloadTotal"`
		Connections   []struct {
			ID       string   `json:"id"`
			Upload   uint64   `json:"upload"`
			Download uint64   `json:"download"`
			Start    string   `json:"start"`
			Chains   []string `json:"chains"`
			Rule     string   `json:"rule"`
			Payload  string   `json:"rulePayload"`
			Metadata struct {
				Network     string `json:"network"`
				Type        string `json:"type"`
				SourceIP    string `json:"sourceIP"`
				SourcePort  string `json:"sourcePort"`
				DestIP      string `json:"destinationIP"`
				DestPort    string `json:"destinationPort"`
				Host        string `json:"host"`
				Process     string `json:"process"`
				ProcessPath string `json:"processPath"`
			} `json:"metadata"`
		} `json:"connections"`
	}
	if err := json.Unmarshal(data, &resp); err != nil {
		return model.Connections{Items: []model.Connection{}}, err
	}
	items := make([]model.Connection, 0, len(resp.Connections))
	for _, c := range resp.Connections {
		host := c.Metadata.Host
		if host == "" {
			host = c.Metadata.DestIP
		}
		if c.Metadata.DestPort != "" {
			host = host + ":" + c.Metadata.DestPort
		}
		src := c.Metadata.SourceIP
		if c.Metadata.SourcePort != "" {
			src = src + ":" + c.Metadata.SourcePort
		}
		var proc, procPath *string
		if c.Metadata.Process != "" {
			s := c.Metadata.Process
			proc = &s
		}
		if c.Metadata.ProcessPath != "" {
			s := c.Metadata.ProcessPath
			procPath = &s
		}
		var startUnix int64
		if t, err := time.Parse(time.RFC3339Nano, c.Start); err == nil {
			startUnix = t.Unix()
		}
		items = append(items, model.Connection{
			ID:          c.ID,
			Network:     c.Metadata.Network,
			Inbound:     c.Metadata.Type,
			Host:        host,
			Destination: c.Metadata.DestIP,
			Source:      src,
			Process:     proc,
			ProcessPath: procPath,
			Rule:        c.Rule,
			RulePayload: c.Payload,
			Chains:      c.Chains,
			Upload:      c.Upload,
			Download:    c.Download,
			Start:       startUnix,
		})
	}
	return model.Connections{
		UploadTotal:   resp.UploadTotal,
		DownloadTotal: resp.DownloadTotal,
		Items:         items,
	}, nil
}

func (e *Engine) CloseConnection(id string) error {
	_, err := e.apiDo(http.MethodDelete, "/connections/"+url.PathEscape(id), nil)
	return err
}

func (e *Engine) CloseAllConnections() error {
	_, err := e.apiDo(http.MethodDelete, "/connections", nil)
	return err
}

func (e *Engine) Rules() ([]model.Rule, error) {
	data, err := e.apiDo(http.MethodGet, "/rules", nil)
	if err != nil {
		return []model.Rule{}, nil
	}
	var resp struct {
		Rules []model.Rule `json:"rules"`
	}
	if err := json.Unmarshal(data, &resp); err != nil {
		return []model.Rule{}, err
	}
	if resp.Rules == nil {
		return []model.Rule{}, nil
	}
	return resp.Rules, nil
}

func (e *Engine) Providers() ([]model.Provider, error) {
	out := []model.Provider{}
	for _, spec := range []struct {
		kind string
		path string
	}{{"proxy", "/providers/proxies"}, {"rule", "/providers/rules"}} {
		data, err := e.apiDo(http.MethodGet, spec.path, nil)
		if err != nil {
			continue
		}
		var resp struct {
			Providers map[string]struct {
				Name        string `json:"name"`
				VehicleType string `json:"vehicleType"`
				Behavior    string `json:"behavior"`
				RuleCount   uint32 `json:"ruleCount"`
				Proxies     []any  `json:"proxies"`
				UpdatedAt   string `json:"updatedAt"`
			} `json:"providers"`
		}
		if json.Unmarshal(data, &resp) != nil {
			continue
		}
		for name, p := range resp.Providers {
			count := p.RuleCount
			if spec.kind == "proxy" {
				count = uint32(len(p.Proxies))
			}
			var beh *string
			if p.Behavior != "" {
				s := p.Behavior
				beh = &s
			}
			var upd *int64
			if t, err := time.Parse(time.RFC3339, p.UpdatedAt); err == nil {
				u := t.Unix()
				upd = &u
			}
			out = append(out, model.Provider{
				Name:      name,
				Kind:      spec.kind,
				Vehicle:   p.VehicleType,
				Behavior:  beh,
				Count:     count,
				UpdatedAt: upd,
			})
		}
	}
	sort.Slice(out, func(i, j int) bool { return out[i].Name < out[j].Name })
	return out, nil
}

func (e *Engine) UpdateProvider(kind, name string) error {
	base := "/providers/proxies/"
	if kind == "rule" {
		base = "/providers/rules/"
	}
	_, err := e.apiDo(http.MethodPut, base+url.PathEscape(name), nil)
	return err
}

func (e *Engine) FlushDNSCache() error {
	_, err := e.apiDo(http.MethodPost, "/cache/fakeip/flush", nil)
	return err
}

func newControllerClient(sockPath string, timeout time.Duration) *http.Client {
	tr := &http.Transport{}
	if sockPath != "" {
		tr.DialContext = func(ctx context.Context, _, _ string) (net.Conn, error) {
			var d net.Dialer
			return d.DialContext(ctx, "unix", sockPath)
		}
	}
	return &http.Client{Transport: tr, Timeout: timeout}
}

func (e *Engine) streamTraffic(ctx context.Context, sockPath, baseURL, secret string) {
	client := newControllerClient(sockPath, 0)
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, baseURL+"/traffic", nil)
	if err != nil {
		return
	}
	if secret != "" {
		req.Header.Set("Authorization", "Bearer "+secret)
	}
	resp, err := client.Do(req)
	if err != nil {
		return
	}
	defer resp.Body.Close()
	sc := bufio.NewScanner(resp.Body)
	for sc.Scan() {
		var t model.Traffic
		if json.Unmarshal(sc.Bytes(), &t) == nil {
			e.mu.Lock()
			e.traffic = t
			e.history = append(e.history, t)
			if len(e.history) > maxTrafficHistory {
				e.history = e.history[len(e.history)-maxTrafficHistory:]
			}
			e.mu.Unlock()
		}
	}
}

func (e *Engine) streamLogs(ctx context.Context, sockPath, baseURL, secret, level string) {
	if level == "" {
		level = "info"
	}
	client := newControllerClient(sockPath, 0)
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, baseURL+"/logs?level="+url.QueryEscape(level), nil)
	if err != nil {
		return
	}
	if secret != "" {
		req.Header.Set("Authorization", "Bearer "+secret)
	}
	resp, err := client.Do(req)
	if err != nil {
		return
	}
	defer resp.Body.Close()
	sc := bufio.NewScanner(resp.Body)
	for sc.Scan() {
		var entry struct {
			Type    string `json:"type"`
			Payload string `json:"payload"`
		}
		if json.Unmarshal(sc.Bytes(), &entry) == nil && entry.Payload != "" {
			e.AppendLog(entry.Type, entry.Payload)
		}
	}
}

func (e *Engine) pollMemory(ctx context.Context, client *http.Client, baseURL, secret string) {
	ticker := time.NewTicker(3 * time.Second)
	defer ticker.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
			req, _ := http.NewRequestWithContext(ctx, http.MethodGet, baseURL+"/memory", nil)
			if secret != "" {
				req.Header.Set("Authorization", "Bearer "+secret)
			}
			resp, err := client.Do(req)
			if err != nil {
				continue
			}
			sc := bufio.NewScanner(resp.Body)
			if sc.Scan() {
				var m struct {
					Inuse uint64 `json:"inuse"`
				}
				if json.Unmarshal(sc.Bytes(), &m) == nil {
					e.mu.Lock()
					e.memory = m.Inuse
					e.mu.Unlock()
				}
			}
			_ = resp.Body.Close()
		}
	}
}

func fetchVersion(client *http.Client, baseURL, secret string) (string, error) {
	req, err := http.NewRequest(http.MethodGet, baseURL+"/version", nil)
	if err != nil {
		return "", err
	}
	if secret != "" {
		req.Header.Set("Authorization", "Bearer "+secret)
	}
	resp, err := client.Do(req)
	if err != nil {
		return "", err
	}
	defer resp.Body.Close()
	if resp.StatusCode != 200 {
		return "", fmt.Errorf("status %d", resp.StatusCode)
	}
	var v struct {
		Version string `json:"version"`
	}
	_ = json.NewDecoder(resp.Body).Decode(&v)
	return v.Version, nil
}

func randomHex(n int) string {
	b := make([]byte, n)
	_, _ = rand.Read(b)
	return hex.EncodeToString(b)
}

func freePort() uint16 {
	l, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		return 17895
	}
	defer l.Close()
	return uint16(l.Addr().(*net.TCPAddr).Port)
}
