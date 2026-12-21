package whitelist

import (
	"context"
	"crypto/tls"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/yuuuki-creation/po0-clash/core-go/internal/model"
	"github.com/yuuuki-creation/po0-clash/core-go/internal/store"
)

const (
	po0Prefix   = "pgnfw_"
	po0APIPath  = "/api/firewall/"
	ggyEndpoint = "https://www.guguyun.com/f/whitelist"
	ggyInterval = 11 * time.Second
)

var po0APIs = []string{
	"https://43.142.1.200/api/firewall",
	"https://124.221.69.228/api/firewall",
}

type Secret struct {
	Kind  string // po0, ggy
	Value string
	Slot  *uint8
}

func (s Secret) Label() string {
	r := []rune(s.Value)
	if len(r) > 12 {
		r = r[:12]
	}
	return string(r) + "…"
}

func (s Secret) Redact(text string) string {
	if s.Value == "" {
		return text
	}
	return strings.ReplaceAll(text, s.Value, s.Label())
}

func ParseInput(text string) ([]Secret, error) {
	parts := strings.FieldsFunc(text, func(r rune) bool {
		return r == ' ' || r == '\t' || r == '\n' || r == '\r' || r == ',' || r == '|' || r == ';' || r == '、'
	})
	var out []Secret
	seen := map[string]bool{}
	for _, p := range parts {
		sec, err := ParseOne(p)
		if err != nil {
			return nil, err
		}
		if sec == nil {
			continue
		}
		key := sec.Kind + ":" + sec.Value
		if !seen[key] {
			seen[key] = true
			out = append(out, *sec)
		}
	}
	if len(out) == 0 {
		return nil, errors.New("未识别到有效的 po0 或 ggy 加白 Token / 链接")
	}
	return out, nil
}

func ParseOne(part string) (*Secret, error) {
	part = strings.TrimSpace(part)
	if part == "" {
		return nil, nil
	}
	if sec, err := parsePo0URL(part); err != nil || sec != nil {
		return sec, err
	}
	if sec := parseGgyURL(part); sec != nil {
		return sec, nil
	}
	head, suffix, hasAt := strings.Cut(part, "@")
	if strings.HasPrefix(head, po0Prefix) && len(head) > len(po0Prefix) {
		var slot *uint8
		if hasAt && suffix != "" {
			if len(suffix) == 1 && suffix[0] >= '0' && suffix[0] <= '4' {
				v := uint8(suffix[0] - '0')
				slot = &v
			} else if isAllDigits(suffix) {
				return nil, errors.New("slot must be 0, 1, 2, 3, or 4")
			}
		}
		return &Secret{Kind: "po0", Value: head, Slot: slot}, nil
	}
	if !strings.Contains(part, "://") && !strings.ContainsAny(part, "?#/\\") {
		return &Secret{Kind: "ggy", Value: part}, nil
	}
	return nil, nil
}

func parsePo0URL(raw string) (*Secret, error) {
	u, err := url.Parse(raw)
	if err != nil || (u.Scheme != "http" && u.Scheme != "https") {
		return nil, nil
	}
	idx := strings.Index(u.Path, po0APIPath)
	if idx < 0 {
		return nil, nil
	}
	rest := strings.TrimSuffix(strings.TrimSuffix(u.Path[idx+len(po0APIPath):], "/"), "/add")
	if !strings.HasPrefix(rest, po0Prefix) || len(rest) <= len(po0Prefix) {
		return nil, nil
	}
	var slot *uint8
	if s := u.Query().Get("slot"); s != "" {
		n, err := strconv.Atoi(s)
		if err != nil || n < 0 || n > 4 {
			return nil, errors.New("slot must be 0, 1, 2, 3, or 4")
		}
		v := uint8(n)
		slot = &v
	}
	return &Secret{Kind: "po0", Value: rest, Slot: slot}, nil
}

func parseGgyURL(raw string) *Secret {
	u, err := url.Parse(raw)
	if err != nil || u.Scheme != "https" {
		return nil
	}
	host := strings.ToLower(u.Hostname())
	if host != "guguyun.com" && !strings.HasSuffix(host, ".guguyun.com") {
		return nil
	}
	tok := u.Query().Get("token")
	if tok == "" {
		return nil
	}
	return &Secret{Kind: "ggy", Value: tok}
}

func isAllDigits(s string) bool {
	for i := 0; i < len(s); i++ {
		if s[i] < '0' || s[i] > '9' {
			return false
		}
	}
	return len(s) > 0
}

type Manager struct {
	st          *store.Store
	directProxy func() string
	onChange    func()
	endpointIdx atomic.Uint64

	mu       sync.Mutex
	directIP *string
	stopCh   chan struct{}
	wakeCh   chan struct{}
	stopped  bool
}

func NewManager(st *store.Store, directProxy func() string, onChange func()) *Manager {
	m := &Manager{
		st:          st,
		directProxy: directProxy,
		onChange:    onChange,
		stopCh:      make(chan struct{}),
		wakeCh:      make(chan struct{}, 1),
	}
	go m.loop()
	return m
}

func (m *Manager) Stop() {
	m.mu.Lock()
	if !m.stopped {
		m.stopped = true
		close(m.stopCh)
	}
	m.mu.Unlock()
}

func (m *Manager) Wake() {
	select {
	case m.wakeCh <- struct{}{}:
	default:
	}
}

func (m *Manager) State() model.WhitelistState {
	snap := m.st.Snapshot()
	m.mu.Lock()
	ip := m.directIP
	m.mu.Unlock()
	entries := make([]model.WhitelistEntry, 0, len(snap.Whitelist.Entries))
	for _, r := range snap.Whitelist.Entries {
		sec := Secret{Kind: r.Kind, Value: r.Secret, Slot: r.Slot}
		interval := r.IntervalSecs
		if interval == 0 {
			interval = model.DefaultIntervalSecs
		}
		if r.Kind == "ggy" {
			interval = 11
		}
		entries = append(entries, model.WhitelistEntry{
			ID:           r.ID,
			Kind:         r.Kind,
			Name:         r.Name,
			Label:        sec.Label(),
			Enabled:      r.Enabled,
			Slot:         r.Slot,
			IntervalSecs: interval,
			Result:       r.Result,
		})
	}
	return model.WhitelistState{
		Enabled:  snap.Whitelist.Enabled,
		DirectIP: ip,
		Entries:  entries,
	}
}

func (m *Manager) RunAllNow(ctx context.Context) {
	snap := m.st.Snapshot()
	if !snap.Whitelist.Enabled {
		return
	}
	changed := false
	for _, rec := range snap.Whitelist.Entries {
		if !rec.Enabled {
			continue
		}
		res := m.whitelistRecord(ctx, rec, true)
		if res.IP != nil && *res.IP != "" {
			m.mu.Lock()
			v := *res.IP
			m.directIP = &v
			m.mu.Unlock()
		}
		_ = m.st.Mutate(func(st *store.PersistedState) error {
			for i := range st.Whitelist.Entries {
				if st.Whitelist.Entries[i].ID == rec.ID {
					st.Whitelist.Entries[i].Result = &res
					changed = true
					break
				}
			}
			return nil
		})
	}
	if changed && m.onChange != nil {
		m.onChange()
	}
}

func (m *Manager) loop() {
	lastRun := map[string]time.Time{}
	ticker := time.NewTicker(1 * time.Second)
	defer ticker.Stop()

	for {
		select {
		case <-m.stopCh:
			return
		case <-m.wakeCh:
			lastRun = map[string]time.Time{}
		case <-ticker.C:
		}

		snap := m.st.Snapshot()
		if !snap.Whitelist.Enabled {
			continue
		}
		now := time.Now()
		for _, rec := range snap.Whitelist.Entries {
			if !rec.Enabled {
				continue
			}
			interval := time.Duration(rec.IntervalSecs) * time.Second
			if rec.Kind == "ggy" {
				interval = ggyInterval
			} else if interval < 3*time.Second {
				interval = time.Duration(model.DefaultIntervalSecs) * time.Second
			}
			if prev, ok := lastRun[rec.ID]; ok && now.Sub(prev) < interval {
				continue
			}
			lastRun[rec.ID] = now
			ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
			res := m.whitelistRecord(ctx, rec, false)
			cancel()
			if res.IP != nil && *res.IP != "" {
				m.mu.Lock()
				v := *res.IP
				m.directIP = &v
				m.mu.Unlock()
			}
			_ = m.st.Mutate(func(st *store.PersistedState) error {
				for i := range st.Whitelist.Entries {
					if st.Whitelist.Entries[i].ID == rec.ID {
						st.Whitelist.Entries[i].Result = &res
						break
					}
				}
				return nil
			})
			if m.onChange != nil {
				m.onChange()
			}
		}
	}
}

func (m *Manager) httpClient(timeout time.Duration) *http.Client {
	tr := &http.Transport{
		TLSClientConfig: &tls.Config{InsecureSkipVerify: true}, // po0 firewall APIs are served by raw IP
	}
	if m.directProxy != nil {
		if raw := m.directProxy(); raw != "" {
			if u, err := url.Parse(raw); err == nil {
				tr.Proxy = http.ProxyURL(u)
			}
		}
	}
	return &http.Client{Transport: tr, Timeout: timeout}
}

func (m *Manager) whitelistRecord(ctx context.Context, rec store.WhitelistRecord, forceAdd bool) model.WhitelistResult {
	sec := Secret{Kind: rec.Kind, Value: rec.Secret, Slot: rec.Slot}
	if rec.Kind == "ggy" {
		target := ggyEndpoint + "?token=" + url.QueryEscape(sec.Value)
		return m.doRequest(ctx, http.MethodGet, target, sec)
	}
	if !forceAdd {
		status := m.callPo0(ctx, http.MethodGet, sec, false)
		if status.Outcome != "notApplied" {
			return status
		}
	}
	return m.callPo0(ctx, http.MethodPost, sec, true)
}

func (m *Manager) callPo0(ctx context.Context, method string, sec Secret, add bool) model.WhitelistResult {
	start := int(m.endpointIdx.Load() % uint64(len(po0APIs)))
	var last model.WhitelistResult
	for i := 0; i < len(po0APIs); i++ {
		idx := (start + i) % len(po0APIs)
		endpoint := po0APIs[idx] + "/" + url.PathEscape(sec.Value)
		if add {
			endpoint += "/add"
			if sec.Slot != nil {
				endpoint += fmt.Sprintf("?slot=%d", *sec.Slot)
			}
		}
		res := m.doRequest(ctx, method, endpoint, sec)
		if res.Outcome != "error" {
			m.endpointIdx.Store(uint64(idx))
			return res
		}
		last = res
	}
	return last
}

func (m *Manager) doRequest(ctx context.Context, method, target string, sec Secret) model.WhitelistResult {
	now := time.Now().Unix()
	req, err := http.NewRequestWithContext(ctx, method, target, nil)
	if err != nil {
		msg := sec.Redact(err.Error())
		return model.WhitelistResult{Outcome: "error", Message: &msg, At: now}
	}
	resp, err := m.httpClient(8 * time.Second).Do(req)
	if err != nil {
		msg := sec.Redact(err.Error())
		return model.WhitelistResult{Outcome: "error", Message: &msg, At: now}
	}
	defer resp.Body.Close()
	bodyBytes, _ := io.ReadAll(io.LimitReader(resp.Body, 8192))
	body := strings.TrimSpace(string(bodyBytes))
	return parseResponse(resp.StatusCode, body, sec, now)
}

func parseResponse(status int, body string, sec Secret, at int64) model.WhitelistResult {
	var data map[string]any
	_ = json.Unmarshal([]byte(body), &data)

	var ip *string
	for _, key := range []string{"ip", "client_ip", "clientIp"} {
		if v, ok := data[key].(string); ok && v != "" {
			s := v
			ip = &s
			break
		}
	}
	var msg *string
	for _, key := range []string{"message", "msg", "error"} {
		if v, ok := data[key].(string); ok && v != "" {
			s := sec.Redact(v)
			msg = &s
			break
		}
	}

	if status == 401 || status == 403 {
		return model.WhitelistResult{Outcome: "rejected", IP: ip, Message: msg, At: at}
	}
	if status < 200 || status >= 300 {
		if msg == nil {
			s := fmt.Sprintf("HTTP %d", status)
			msg = &s
		}
		return model.WhitelistResult{Outcome: "error", IP: ip, Message: msg, At: at}
	}

	if whitelisted, ok := data["whitelisted"].(bool); ok {
		if whitelisted {
			return model.WhitelistResult{Outcome: "applied", IP: ip, Message: msg, At: at}
		}
		return model.WhitelistResult{Outcome: "notApplied", IP: ip, Message: msg, At: at}
	}
	if enabled, ok := data["enabled"].(bool); ok && !enabled {
		return model.WhitelistResult{Outcome: "disabled", IP: ip, Message: msg, At: at}
	}
	return model.WhitelistResult{Outcome: "applied", IP: ip, Message: msg, At: at}
}
