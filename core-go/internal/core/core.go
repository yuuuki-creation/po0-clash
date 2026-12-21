package core

import (
	"bytes"
	"context"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/yuuuki-creation/po0-clash/core-go/internal/config"
	"github.com/yuuuki-creation/po0-clash/core-go/internal/engine"
	"github.com/yuuuki-creation/po0-clash/core-go/internal/model"
	"github.com/yuuuki-creation/po0-clash/core-go/internal/store"
	"github.com/yuuuki-creation/po0-clash/core-go/internal/whitelist"
)

type Core struct {
	st         *store.Store
	eng        *engine.Engine
	wl         *whitelist.Manager
	appVersion string

	mu       sync.RWMutex
	onChange func(string)
}

func Open(opts model.CoreOptions, onChange func(string)) (*Core, error) {
	if opts.DataDir == "" {
		return nil, errors.New("dataDir is required")
	}
	st, err := store.Open(opts.DataDir)
	if err != nil {
		return nil, err
	}
	c := &Core{
		st:         st,
		appVersion: opts.AppVersion,
		onChange:   onChange,
	}
	c.eng = engine.New(opts.DataDir, opts.MihomoPath, func(kind string) {
		c.emit(kind)
	})
	c.wl = whitelist.NewManager(st, c.eng.DirectProxyURL, func() {
		c.emit("whitelist")
	})
	return c, nil
}

func (c *Core) emit(kind string) {
	c.mu.RLock()
	cb := c.onChange
	c.mu.RUnlock()
	if cb != nil {
		cb(kind)
	}
}

func (c *Core) Shutdown() {
	c.st.LaunchFinished()
	c.wl.Stop()
	c.eng.Stop()
}

func (c *Core) Status() model.Status {
	snap := c.st.Snapshot()
	var pid *string
	if snap.SelectedID != "" {
		s := snap.SelectedID
		pid = &s
	}
	var currentNode *string
	if c.eng.State().State == "running" {
		if groups, err := c.eng.Groups(); err == nil {
			for _, g := range groups {
				if g.Selectable && g.Now != nil && *g.Now != "" {
					currentNode = g.Now
					break
				}
			}
		}
	}
	return model.Status{
		Engine:      c.eng.State(),
		Mode:        snap.Mode,
		RouteMode:   snap.RouteMode,
		ProfileID:   pid,
		CurrentNode: currentNode,
		Controller:  c.eng.SocketPath(),
		CoreVersion: c.eng.CoreVersion(),
	}
}

func (c *Core) Start() error {
	return c.StartWithTunFD(nil)
}

func (c *Core) StartWithTunFD(tunFD *int) error {
	snap := c.st.Snapshot()
	var baseYAML string
	var ov model.ProfileOverride
	if snap.SelectedID != "" {
		if y, err := c.st.ReadProfileYAML(snap.SelectedID); err == nil {
			baseYAML = y
		}
		ov = c.st.ReadOverride(snap.SelectedID)
	}
	if err := c.eng.Start(baseYAML, snap.Mode, snap.RouteMode, snap.EngineOptions, ov, tunFD); err != nil {
		return err
	}
	_ = c.st.Mutate(func(st *store.PersistedState) error {
		st.WasConnected = true
		return nil
	})
	c.wl.Wake()
	return nil
}

func (c *Core) Stop() {
	c.eng.Stop()
	_ = c.st.Mutate(func(st *store.PersistedState) error {
		st.WasConnected = false
		return nil
	})
}

func (c *Core) SetMode(mode string) error {
	if mode != "rule" && mode != "global" && mode != "direct" {
		return fmt.Errorf("invalid mode: %s", mode)
	}
	if err := c.st.Mutate(func(st *store.PersistedState) error {
		st.Mode = mode
		return nil
	}); err != nil {
		return err
	}
	if c.eng.State().State == "running" {
		if err := c.eng.PatchMode(mode); err != nil {
			return err
		}
	}
	c.emit("status")
	return nil
}

func (c *Core) SetRouteMode(routeMode string) error {
	if routeMode != "systemProxy" && routeMode != "tun" {
		return fmt.Errorf("invalid route mode: %s", routeMode)
	}
	if err := c.st.Mutate(func(st *store.PersistedState) error {
		st.RouteMode = routeMode
		return nil
	}); err != nil {
		return err
	}
	if c.eng.State().State == "running" {
		return c.Start()
	}
	c.emit("status")
	return nil
}

func (c *Core) SetMihomoPath(path string) {
	c.eng.SetMihomoPath(path)
}

func (c *Core) MixedProxyPort() uint16 {
	p := c.st.Snapshot().EngineOptions.MixedPort
	if p == 0 {
		return model.DefaultMixedPort
	}
	return p
}

func (c *Core) Profiles() []model.Profile {
	snap := c.st.Snapshot()
	for i := range snap.Profiles {
		snap.Profiles[i].Selected = snap.Profiles[i].ID == snap.SelectedID
	}
	return snap.Profiles
}

func (c *Core) AddSubscription(rawURL string) (model.Profile, error) {
	u, err := url.Parse(strings.TrimSpace(rawURL))
	if err != nil || (u.Scheme != "http" && u.Scheme != "https") {
		return model.Profile{}, errors.New("请输入有效的 http/https 订阅链接")
	}
	body, usage, name, err := c.fetchSubscription(rawURL, false)
	if err != nil {
		return model.Profile{}, err
	}
	if name == "" {
		name = u.Hostname()
	}
	id := store.NewID()
	if err := c.st.WriteProfileYAML(id, body); err != nil {
		return model.Profile{}, err
	}
	now := time.Now().Unix()
	prof := model.Profile{
		ID:          id,
		Name:        name,
		Kind:        "subscription",
		URL:         strings.TrimSpace(rawURL),
		UpdatedAt:   &now,
		Usage:       usage,
		AutoUpdate:  true,
		UpdateHours: 12,
	}
	if err := c.st.Mutate(func(st *store.PersistedState) error {
		st.Profiles = append(st.Profiles, prof)
		if st.SelectedID == "" {
			st.SelectedID = id
		}
		return nil
	}); err != nil {
		return model.Profile{}, err
	}
	prof.Selected = c.st.Snapshot().SelectedID == id
	c.emit("profiles")
	return prof, nil
}

func (c *Core) UpdateProfile(id string) (model.Profile, error) {
	snap := c.st.Snapshot()
	var target *model.Profile
	for i := range snap.Profiles {
		if snap.Profiles[i].ID == id {
			p := snap.Profiles[i]
			target = &p
			break
		}
	}
	if target == nil {
		return model.Profile{}, errors.New("订阅不存在")
	}
	if target.Kind != "subscription" || target.URL == "" {
		return *target, nil
	}
	body, usage, _, err := c.fetchSubscription(target.URL, target.UpdateViaProxy)
	if err != nil {
		return model.Profile{}, err
	}
	if err := c.st.WriteProfileYAML(id, body); err != nil {
		return model.Profile{}, err
	}
	now := time.Now().Unix()
	var updated model.Profile
	if err := c.st.Mutate(func(st *store.PersistedState) error {
		for i := range st.Profiles {
			if st.Profiles[i].ID == id {
				st.Profiles[i].UpdatedAt = &now
				if usage != nil {
					st.Profiles[i].Usage = usage
				}
				updated = st.Profiles[i]
				updated.Selected = st.SelectedID == id
				break
			}
		}
		return nil
	}); err != nil {
		return model.Profile{}, err
	}
	if c.eng.State().State == "running" && snap.SelectedID == id {
		_ = c.Start()
	}
	c.emit("profiles")
	return updated, nil
}

func (c *Core) ImportLinks(name, text string) (model.ImportResult, error) {
	proxies, err := config.ParseShareLinks(text)
	if err != nil {
		return model.ImportResult{}, err
	}
	yamlText, err := config.BuildLinksProfileYAML(proxies)
	if err != nil {
		return model.ImportResult{}, err
	}
	if strings.TrimSpace(name) == "" {
		name = "自建节点合集"
	}
	id := store.NewID()
	if err := c.st.WriteProfileYAML(id, yamlText); err != nil {
		return model.ImportResult{}, err
	}
	now := time.Now().Unix()
	prof := model.Profile{
		ID:        id,
		Name:      strings.TrimSpace(name),
		Kind:      "links",
		UpdatedAt: &now,
	}
	if err := c.st.Mutate(func(st *store.PersistedState) error {
		st.Profiles = append(st.Profiles, prof)
		if st.SelectedID == "" {
			st.SelectedID = id
		}
		return nil
	}); err != nil {
		return model.ImportResult{}, err
	}
	prof.Selected = c.st.Snapshot().SelectedID == id
	c.emit("profiles")
	return model.ImportResult{Profile: prof, Added: uint32(len(proxies))}, nil
}

func (c *Core) ImportFile(name, content string) (model.Profile, error) {
	if strings.TrimSpace(content) == "" {
		return model.Profile{}, errors.New("配置文件内容为空")
	}
	if strings.TrimSpace(name) == "" {
		name = "导入配置"
	}
	id := store.NewID()
	if err := c.st.WriteProfileYAML(id, content); err != nil {
		return model.Profile{}, err
	}
	now := time.Now().Unix()
	prof := model.Profile{
		ID:        id,
		Name:      strings.TrimSpace(name),
		Kind:      "file",
		UpdatedAt: &now,
	}
	if err := c.st.Mutate(func(st *store.PersistedState) error {
		st.Profiles = append(st.Profiles, prof)
		if st.SelectedID == "" {
			st.SelectedID = id
		}
		return nil
	}); err != nil {
		return model.Profile{}, err
	}
	prof.Selected = c.st.Snapshot().SelectedID == id
	c.emit("profiles")
	return prof, nil
}

func (c *Core) EditProfile(id string, edit model.ProfileEdit) (model.Profile, error) {
	var out model.Profile
	err := c.st.Mutate(func(st *store.PersistedState) error {
		for i := range st.Profiles {
			if st.Profiles[i].ID == id {
				if strings.TrimSpace(edit.Name) != "" {
					st.Profiles[i].Name = strings.TrimSpace(edit.Name)
				}
				if st.Profiles[i].Kind == "subscription" && edit.URL != nil && strings.TrimSpace(*edit.URL) != "" {
					st.Profiles[i].URL = strings.TrimSpace(*edit.URL)
				}
				st.Profiles[i].AutoUpdate = edit.AutoUpdate
				st.Profiles[i].UpdateHours = edit.UpdateHours
				st.Profiles[i].UpdateViaProxy = edit.UpdateViaProxy
				out = st.Profiles[i]
				out.Selected = st.SelectedID == id
				return nil
			}
		}
		return errors.New("订阅不存在")
	})
	if err == nil {
		c.emit("profiles")
	}
	return out, err
}

func (c *Core) SelectProfile(id string) error {
	err := c.st.Mutate(func(st *store.PersistedState) error {
		for _, p := range st.Profiles {
			if p.ID == id {
				st.SelectedID = id
				return nil
			}
		}
		return errors.New("订阅不存在")
	})
	if err != nil {
		return err
	}
	if c.eng.State().State == "running" {
		if err := c.Start(); err != nil {
			return err
		}
	}
	c.emit("profiles")
	c.emit("status")
	return nil
}

func (c *Core) RemoveProfile(id string) error {
	wasSelected := c.st.Snapshot().SelectedID == id
	err := c.st.Mutate(func(st *store.PersistedState) error {
		next := make([]model.Profile, 0, len(st.Profiles))
		for _, p := range st.Profiles {
			if p.ID != id {
				next = append(next, p)
			}
		}
		st.Profiles = next
		if st.SelectedID == id {
			if len(next) > 0 {
				st.SelectedID = next[0].ID
			} else {
				st.SelectedID = ""
			}
		}
		return nil
	})
	if err != nil {
		return err
	}
	c.st.RemoveProfileFiles(id)
	if wasSelected && c.eng.State().State == "running" {
		if c.st.Snapshot().SelectedID == "" {
			c.Stop()
		} else {
			_ = c.Start()
		}
	}
	c.emit("profiles")
	return nil
}

func (c *Core) AddWhitelistEntries(text, name string, slot *uint8, intervalSecs uint32) ([]model.WhitelistEntry, error) {
	secrets, err := whitelist.ParseInput(text)
	if err != nil {
		return nil, err
	}
	if intervalSecs == 0 {
		intervalSecs = model.DefaultIntervalSecs
	}
	added := make([]model.WhitelistEntry, 0, len(secrets))
	err = c.st.Mutate(func(st *store.PersistedState) error {
		for i, sec := range secrets {
			entrySlot := sec.Slot
			if slot != nil && sec.Kind == "po0" {
				v := *slot
				entrySlot = &v
			}
			entryName := strings.TrimSpace(name)
			if entryName == "" {
				if sec.Kind == "ggy" {
					entryName = "ggy 线路"
				} else {
					entryName = "po0 账号"
				}
			}
			if len(secrets) > 1 {
				entryName = fmt.Sprintf("%s %d", entryName, i+1)
			}
			iv := intervalSecs
			if sec.Kind == "ggy" {
				iv = 11
			}
			rec := store.WhitelistRecord{
				ID:           store.NewID(),
				Kind:         sec.Kind,
				Name:         entryName,
				Secret:       sec.Value,
				Enabled:      true,
				Slot:         entrySlot,
				IntervalSecs: iv,
			}
			st.Whitelist.Entries = append(st.Whitelist.Entries, rec)
			added = append(added, model.WhitelistEntry{
				ID:           rec.ID,
				Kind:         rec.Kind,
				Name:         rec.Name,
				Label:        sec.Label(),
				Enabled:      rec.Enabled,
				Slot:         rec.Slot,
				IntervalSecs: rec.IntervalSecs,
			})
		}
		return nil
	})
	if err != nil {
		return nil, err
	}
	c.wl.Wake()
	c.emit("whitelist")
	return added, nil
}

func (c *Core) UpdateWhitelistEntry(id, name string, text *string, enabled *bool, slot *uint8, clearSlot bool, intervalSecs uint32) error {
	err := c.st.Mutate(func(st *store.PersistedState) error {
		for i := range st.Whitelist.Entries {
			if st.Whitelist.Entries[i].ID == id {
				e := &st.Whitelist.Entries[i]
				if strings.TrimSpace(name) != "" {
					e.Name = strings.TrimSpace(name)
				}
				if text != nil && strings.TrimSpace(*text) != "" {
					sec, err := whitelist.ParseOne(*text)
					if err != nil {
						return err
					}
					if sec != nil {
						e.Kind = sec.Kind
						e.Secret = sec.Value
						if sec.Slot != nil {
							e.Slot = sec.Slot
						}
					}
				}
				if enabled != nil {
					e.Enabled = *enabled
				}
				if clearSlot || e.Kind == "ggy" {
					e.Slot = nil
				} else if slot != nil {
					v := *slot
					e.Slot = &v
				}
				if intervalSecs > 0 && e.Kind == "po0" {
					e.IntervalSecs = intervalSecs
				}
				return nil
			}
		}
		return errors.New("加白项不存在")
	})
	if err == nil {
		c.wl.Wake()
		c.emit("whitelist")
	}
	return err
}

func (c *Core) RemoveWhitelistEntry(id string) error {
	err := c.st.Mutate(func(st *store.PersistedState) error {
		next := make([]store.WhitelistRecord, 0, len(st.Whitelist.Entries))
		for _, e := range st.Whitelist.Entries {
			if e.ID != id {
				next = append(next, e)
			}
		}
		st.Whitelist.Entries = next
		return nil
	})
	if err == nil {
		c.emit("whitelist")
	}
	return err
}

func (c *Core) SetWhitelistEnabled(enabled bool) error {
	err := c.st.Mutate(func(st *store.PersistedState) error {
		st.Whitelist.Enabled = enabled
		return nil
	})
	if err == nil {
		c.wl.Wake()
		c.emit("whitelist")
	}
	return err
}

func (c *Core) ExitIP() (model.ExitIP, error) {
	tr := &http.Transport{}
	if c.eng.State().State == "running" {
		if u, err := url.Parse(fmt.Sprintf("http://127.0.0.1:%d", c.MixedProxyPort())); err == nil {
			tr.Proxy = http.ProxyURL(u)
		}
	}
	client := &http.Client{Transport: tr, Timeout: 6 * time.Second}
	resp, err := client.Get("https://api.ip.sb/geoip")
	if err != nil {
		return model.ExitIP{}, err
	}
	defer resp.Body.Close()
	var body struct {
		IP          string `json:"ip"`
		Country     string `json:"country"`
		CountryCode string `json:"country_code"`
	}
	if err := json.NewDecoder(resp.Body).Decode(&body); err != nil {
		return model.ExitIP{}, err
	}
	var country *string
	if body.CountryCode != "" {
		s := body.CountryCode
		country = &s
	} else if body.Country != "" {
		s := body.Country
		country = &s
	}
	return model.ExitIP{IP: body.IP, Country: country}, nil
}

func (c *Core) IntranetIP() *model.IntranetIP {
	ifaces, err := net.Interfaces()
	if err != nil {
		return nil
	}
	for _, iface := range ifaces {
		if iface.Flags&net.FlagUp == 0 || iface.Flags&net.FlagLoopback != 0 {
			continue
		}
		addrs, _ := iface.Addrs()
		for _, a := range addrs {
			ipNet, ok := a.(*net.IPNet)
			if !ok || ipNet.IP == nil || ipNet.IP.To4() == nil {
				continue
			}
			name := iface.Name
			return &model.IntranetIP{IP: ipNet.IP.String(), Interface: &name}
		}
	}
	return nil
}

func (c *Core) GeoFiles() []model.GeoFile {
	names := []string{"geoip.dat", "geosite.dat", "country.mmdb", "GeoLite2-ASN.mmdb"}
	out := make([]model.GeoFile, 0, len(names))
	for _, name := range names {
		item := model.GeoFile{Name: name}
		if st, err := os.Stat(filepath.Join(c.st.DataDir(), name)); err == nil {
			sz := uint64(st.Size())
			mod := st.ModTime().Unix()
			item.Size = &sz
			item.Modified = &mod
		}
		out = append(out, item)
	}
	return out
}

func (c *Core) UpdateGeo() error {
	urls := c.st.Snapshot().EngineOptions.GeoxURL
	pairs := [][2]string{
		{"geoip.dat", urls.GeoIP},
		{"geosite.dat", urls.GeoSite},
		{"country.mmdb", urls.MMDB},
		{"GeoLite2-ASN.mmdb", urls.ASN},
	}
	client := c.outboundClient(30 * time.Second)
	for _, pair := range pairs {
		if pair[1] == "" {
			continue
		}
		resp, err := client.Get(pair[1])
		if err != nil {
			return err
		}
		data, err := io.ReadAll(resp.Body)
		_ = resp.Body.Close()
		if err != nil {
			return err
		}
		if resp.StatusCode >= 300 {
			return fmt.Errorf("download %s: HTTP %d", pair[0], resp.StatusCode)
		}
		if err := store.WriteAtomic(filepath.Join(c.st.DataDir(), pair[0]), data, 0o644); err != nil {
			return err
		}
	}
	return nil
}

func (c *Core) MatchRule(input string) (model.RuleMatch, error) {
	host := strings.TrimSpace(input)
	if h, _, err := net.SplitHostPort(host); err == nil {
		host = h
	}
	if host == "" {
		return model.RuleMatch{}, errors.New("请输入目标域名或 IP")
	}
	rules, _ := c.eng.Rules()
	snap := c.st.Snapshot()
	if snap.Mode == "direct" {
		return model.RuleMatch{Host: host, RuleType: "DIRECT", Proxy: "DIRECT", Chains: []string{"DIRECT"}, Mode: "direct"}, nil
	}
	if snap.Mode == "global" {
		return model.RuleMatch{Host: host, RuleType: "GLOBAL", Proxy: "GLOBAL", Chains: []string{"GLOBAL"}, Mode: "global"}, nil
	}
	lowerHost := strings.ToLower(host)
	parsedIP := net.ParseIP(host)
	for idx, r := range rules {
		t := strings.ToUpper(r.Type)
		p := strings.ToLower(strings.TrimSpace(r.Payload))
		matched := false
		switch t {
		case "DOMAIN":
			matched = lowerHost == p
		case "DOMAIN-SUFFIX":
			matched = lowerHost == p || strings.HasSuffix(lowerHost, "."+p)
		case "DOMAIN-KEYWORD":
			matched = strings.Contains(lowerHost, p)
		case "IP-CIDR", "IP-CIDR6":
			if parsedIP != nil {
				if _, cidr, err := net.ParseCIDR(strings.Split(r.Payload, ",")[0]); err == nil {
					matched = cidr.Contains(parsedIP)
				}
			}
		case "MATCH":
			matched = true
		}
		if matched {
			return model.RuleMatch{
				Host:          host,
				RuleIndex:     int32(idx),
				RuleType:      r.Type,
				RulePayload:   r.Payload,
				Proxy:         r.Proxy,
				Chains:        []string{r.Proxy},
				Mode:          snap.Mode,
				MatchFallback: t == "MATCH",
			}, nil
		}
	}
	return model.RuleMatch{Host: host, RuleIndex: -1, RuleType: "MATCH", Proxy: "DIRECT", Chains: []string{"DIRECT"}, Mode: snap.Mode, MatchFallback: true}, nil
}

func (c *Core) CheckUpdate() (*model.Release, error) {
	client := c.outboundClient(10 * time.Second)
	req, _ := http.NewRequest(http.MethodGet, "https://api.github.com/repos/yuuuki-creation/po0-clash/releases/latest", nil)
	req.Header.Set("User-Agent", "po0-clash")
	resp, err := client.Do(req)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()
	if resp.StatusCode >= 300 {
		return nil, nil
	}
	var gh struct {
		TagName string `json:"tag_name"`
		HTMLURL string `json:"html_url"`
		Body    string `json:"body"`
	}
	if err := json.NewDecoder(resp.Body).Decode(&gh); err != nil || gh.TagName == "" {
		return nil, nil
	}
	clean := strings.TrimPrefix(gh.TagName, "v")
	if clean == strings.TrimPrefix(c.appVersion, "v") {
		return nil, nil
	}
	return &model.Release{Version: gh.TagName, URL: gh.HTMLURL, Notes: gh.Body}, nil
}

func (c *Core) CheckWebDav(dav model.WebDav) error {
	req, err := http.NewRequest("PROPFIND", dav.URL, nil)
	if err != nil {
		return err
	}
	req.SetBasicAuth(dav.User, dav.Password)
	req.Header.Set("Depth", "0")
	resp, err := c.outboundClient(10 * time.Second).Do(req)
	if err != nil {
		return err
	}
	_ = resp.Body.Close()
	if resp.StatusCode >= 400 {
		return fmt.Errorf("WebDAV HTTP %d", resp.StatusCode)
	}
	return nil
}

func (c *Core) BackupToWebDav() error {
	dav := c.st.Snapshot().AppSettings.WebDav
	if dav == nil || dav.URL == "" {
		return errors.New("未配置 WebDAV")
	}
	zipData, err := c.st.BackupZip()
	if err != nil {
		return err
	}
	target := strings.TrimRight(dav.URL, "/") + "/" + strings.TrimLeft(dav.FileName, "/")
	req, err := http.NewRequest(http.MethodPut, target, bytes.NewReader(zipData))
	if err != nil {
		return err
	}
	req.SetBasicAuth(dav.User, dav.Password)
	resp, err := c.outboundClient(20 * time.Second).Do(req)
	if err != nil {
		return err
	}
	_ = resp.Body.Close()
	if resp.StatusCode >= 300 {
		return fmt.Errorf("WebDAV upload HTTP %d", resp.StatusCode)
	}
	return nil
}

func (c *Core) RestoreFromWebDav(scope string) error {
	dav := c.st.Snapshot().AppSettings.WebDav
	if dav == nil || dav.URL == "" {
		return errors.New("未配置 WebDAV")
	}
	target := strings.TrimRight(dav.URL, "/") + "/" + strings.TrimLeft(dav.FileName, "/")
	req, err := http.NewRequest(http.MethodGet, target, nil)
	if err != nil {
		return err
	}
	req.SetBasicAuth(dav.User, dav.Password)
	resp, err := c.outboundClient(20 * time.Second).Do(req)
	if err != nil {
		return err
	}
	defer resp.Body.Close()
	if resp.StatusCode >= 300 {
		return fmt.Errorf("WebDAV download HTTP %d", resp.StatusCode)
	}
	data, err := io.ReadAll(resp.Body)
	if err != nil {
		return err
	}
	if err := c.st.RestoreZip(data, scope); err != nil {
		return err
	}
	c.emit("profiles")
	c.emit("whitelist")
	return nil
}

func (c *Core) fetchSubscription(rawURL string, viaProxy bool) (string, *model.Usage, string, error) {
	tr := &http.Transport{}
	if viaProxy && c.eng.State().State == "running" {
		if u, err := url.Parse(fmt.Sprintf("http://127.0.0.1:%d", c.MixedProxyPort())); err == nil {
			tr.Proxy = http.ProxyURL(u)
		}
	}
	client := &http.Client{Transport: tr, Timeout: 20 * time.Second}
	req, err := http.NewRequest(http.MethodGet, rawURL, nil)
	if err != nil {
		return "", nil, "", err
	}
	ua := c.st.Snapshot().EngineOptions.UserAgent
	if ua == "" {
		ua = "clash.meta/1.19"
	}
	req.Header.Set("User-Agent", ua)
	resp, err := client.Do(req)
	if err != nil {
		return "", nil, "", err
	}
	defer resp.Body.Close()
	if resp.StatusCode >= 300 {
		return "", nil, "", fmt.Errorf("订阅请求失败: HTTP %d", resp.StatusCode)
	}
	data, err := io.ReadAll(resp.Body)
	if err != nil {
		return "", nil, "", err
	}
	usage := parseUserInfo(resp.Header.Get("Subscription-Userinfo"))
	name := parseDispositionName(resp.Header.Get("Content-Disposition"))
	return string(data), usage, name, nil
}

func (c *Core) outboundClient(timeout time.Duration) *http.Client {
	tr := &http.Transport{}
	if c.eng.State().State == "running" {
		if u, err := url.Parse(fmt.Sprintf("http://127.0.0.1:%d", c.MixedProxyPort())); err == nil {
			tr.Proxy = http.ProxyURL(u)
		}
	}
	return &http.Client{Transport: tr, Timeout: timeout}
}

func parseUserInfo(header string) *model.Usage {
	if strings.TrimSpace(header) == "" {
		return nil
	}
	u := &model.Usage{}
	found := false
	for _, part := range strings.Split(header, ";") {
		k, v, ok := strings.Cut(strings.TrimSpace(part), "=")
		if !ok {
			continue
		}
		k = strings.ToLower(strings.TrimSpace(k))
		v = strings.TrimSpace(v)
		switch k {
		case "upload":
			if n, err := strconv.ParseUint(v, 10, 64); err == nil {
				u.Upload = n
				found = true
			}
		case "download":
			if n, err := strconv.ParseUint(v, 10, 64); err == nil {
				u.Download = n
				found = true
			}
		case "total":
			if n, err := strconv.ParseUint(v, 10, 64); err == nil {
				u.Total = n
				found = true
			}
		case "expire":
			if n, err := strconv.ParseInt(v, 10, 64); err == nil && n > 0 {
				u.Expire = &n
				found = true
			}
		}
	}
	if !found {
		return nil
	}
	return u
}

func parseDispositionName(header string) string {
	for _, part := range strings.Split(header, ";") {
		part = strings.TrimSpace(part)
		if strings.HasPrefix(strings.ToLower(part), "filename*=") {
			val := strings.TrimPrefix(part[10:], "UTF-8''")
			val = strings.TrimPrefix(val, "utf-8''")
			if decoded, err := url.QueryUnescape(strings.Trim(val, "\"")); err == nil && decoded != "" {
				return decoded
			}
		}
		if strings.HasPrefix(strings.ToLower(part), "filename=") {
			val := strings.Trim(part[9:], "\"")
			if val != "" {
				return val
			}
		}
	}
	return ""
}

func (c *Core) Dispatch(method string, paramsJSON []byte) (any, error) {
	unmarshal := func(dst any) error {
		if len(paramsJSON) == 0 || string(paramsJSON) == "null" {
			return nil
		}
		return json.Unmarshal(paramsJSON, dst)
	}

	switch method {
	case "status":
		return c.Status(), nil
	case "mixedProxyPort":
		return c.MixedProxyPort(), nil
	case "traffic":
		return c.eng.Traffic(), nil
	case "trafficHistory":
		return c.eng.TrafficHistory(), nil
	case "memory":
		return c.eng.Memory(), nil
	case "trafficOverview":
		conns, _ := c.eng.Connections()
		return model.TrafficOverview{
			History:       c.eng.TrafficHistory(),
			Memory:        c.eng.Memory(),
			UploadTotal:   conns.UploadTotal,
			DownloadTotal: conns.DownloadTotal,
			ActiveCount:   uint32(len(conns.Items)),
		}, nil
	case "exitIp":
		return c.ExitIP()
	case "intranetIp":
		return c.IntranetIP(), nil
	case "checkUpdate":
		return c.CheckUpdate()
	case "wasConnected":
		return c.st.Snapshot().WasConnected, nil
	case "launchStarted":
		return c.st.LaunchStarted(), nil
	case "launchFinished":
		c.st.LaunchFinished()
		return true, nil
	case "appSettings":
		return c.st.Snapshot().AppSettings, nil
	case "setAppSettings":
		var s model.AppSettings
		if err := unmarshal(&s); err != nil {
			return nil, err
		}
		err := c.st.Mutate(func(st *store.PersistedState) error {
			st.AppSettings = s
			return nil
		})
		return true, err
	case "engineOptions":
		return c.st.Snapshot().EngineOptions, nil
	case "setEngineOptions":
		var o model.EngineOptions
		if err := unmarshal(&o); err != nil {
			return nil, err
		}
		if err := c.st.Mutate(func(st *store.PersistedState) error {
			st.EngineOptions = o
			return nil
		}); err != nil {
			return nil, err
		}
		if c.eng.State().State == "running" {
			return true, c.Start()
		}
		return true, nil
	case "start":
		var p struct {
			TunFD *int `json:"tunFd"`
		}
		_ = unmarshal(&p)
		return true, c.StartWithTunFD(p.TunFD)
	case "requestConnection":
		err := c.st.Mutate(func(st *store.PersistedState) error {
			st.WasConnected = true
			return nil
		})
		return true, err
	case "stop":
		c.Stop()
		return true, nil
	case "setMode":
		var p struct{ Mode string `json:"mode"` }
		if err := unmarshal(&p); err != nil {
			return nil, err
		}
		return true, c.SetMode(p.Mode)
	case "setRouteMode":
		var p struct{ RouteMode string `json:"routeMode"` }
		if err := unmarshal(&p); err != nil {
			return nil, err
		}
		return true, c.SetRouteMode(p.RouteMode)
	case "setMihomoPath":
		var p struct{ Path string `json:"path"` }
		if err := unmarshal(&p); err != nil {
			return nil, err
		}
		c.SetMihomoPath(p.Path)
		return true, nil
	case "profiles":
		return c.Profiles(), nil
	case "addSubscription":
		var p struct{ URL string `json:"url"` }
		if err := unmarshal(&p); err != nil {
			return nil, err
		}
		return c.AddSubscription(p.URL)
	case "updateProfile":
		var p struct{ ID string `json:"id"` }
		if err := unmarshal(&p); err != nil {
			return nil, err
		}
		return c.UpdateProfile(p.ID)
	case "removeProfile":
		var p struct{ ID string `json:"id"` }
		if err := unmarshal(&p); err != nil {
			return nil, err
		}
		return true, c.RemoveProfile(p.ID)
	case "selectProfile":
		var p struct{ ID string `json:"id"` }
		if err := unmarshal(&p); err != nil {
			return nil, err
		}
		return true, c.SelectProfile(p.ID)
	case "importLinks":
		var p struct {
			Name string `json:"name"`
			Text string `json:"text"`
		}
		if err := unmarshal(&p); err != nil {
			return nil, err
		}
		return c.ImportLinks(p.Name, p.Text)
	case "importFile":
		var p struct {
			Name    string `json:"name"`
			Content string `json:"content"`
		}
		if err := unmarshal(&p); err != nil {
			return nil, err
		}
		return c.ImportFile(p.Name, p.Content)
	case "editProfile":
		var p struct {
			ID   string            `json:"id"`
			Edit model.ProfileEdit `json:"edit"`
		}
		if err := unmarshal(&p); err != nil {
			return nil, err
		}
		return c.EditProfile(p.ID, p.Edit)
	case "profileContent":
		var p struct{ ID string `json:"id"` }
		if err := unmarshal(&p); err != nil {
			return nil, err
		}
		return c.st.ReadProfileYAML(p.ID)
	case "profileOverride":
		var p struct{ ID string `json:"id"` }
		if err := unmarshal(&p); err != nil {
			return nil, err
		}
		return c.st.ReadOverride(p.ID), nil
	case "setProfileOverride":
		var p struct {
			ID       string                `json:"id"`
			Override model.ProfileOverride `json:"override"`
		}
		if err := unmarshal(&p); err != nil {
			return nil, err
		}
		if err := c.st.WriteOverride(p.ID, p.Override); err != nil {
			return nil, err
		}
		if c.eng.State().State == "running" && c.st.Snapshot().SelectedID == p.ID {
			return true, c.Start()
		}
		return true, nil
	case "profileGroupsAndRules":
		var p struct{ ID string `json:"id"` }
		if err := unmarshal(&p); err != nil {
			return nil, err
		}
		y, err := c.st.ReadProfileYAML(p.ID)
		if err != nil {
			return model.ProfileParts{Groups: []string{}, Rules: []string{}}, nil
		}
		return config.ExtractParts(y), nil
	case "scripts":
		return c.st.Snapshot().Scripts, nil
	case "saveScript":
		var s model.Script
		if err := unmarshal(&s); err != nil {
			return nil, err
		}
		if s.ID == "" {
			s.ID = store.NewID()
		}
		err := c.st.Mutate(func(st *store.PersistedState) error {
			for i := range st.Scripts {
				if st.Scripts[i].ID == s.ID {
					st.Scripts[i] = s
					return nil
				}
			}
			st.Scripts = append(st.Scripts, s)
			return nil
		})
		return s, err
	case "removeScript":
		var p struct{ ID string `json:"id"` }
		if err := unmarshal(&p); err != nil {
			return nil, err
		}
		err := c.st.Mutate(func(st *store.PersistedState) error {
			next := make([]model.Script, 0, len(st.Scripts))
			for _, s := range st.Scripts {
				if s.ID != p.ID {
					next = append(next, s)
				}
			}
			st.Scripts = next
			return nil
		})
		return true, err
	case "groups":
		if c.eng.State().State != "running" {
			return []model.ProxyGroup{}, nil
		}
		return c.eng.Groups()
	case "selectNode":
		var p struct {
			Group string `json:"group"`
			Node  string `json:"node"`
		}
		if err := unmarshal(&p); err != nil {
			return nil, err
		}
		return true, c.eng.SelectNode(p.Group, p.Node)
	case "testNodeDelay":
		var p struct{ Node string `json:"node"` }
		if err := unmarshal(&p); err != nil {
			return nil, err
		}
		return c.eng.TestNodeDelay(p.Node, c.st.Snapshot().EngineOptions.TestURL)
	case "connections":
		return c.eng.Connections()
	case "closeConnection":
		var p struct{ ID string `json:"id"` }
		if err := unmarshal(&p); err != nil {
			return nil, err
		}
		return true, c.eng.CloseConnection(p.ID)
	case "closeAllConnections":
		return true, c.eng.CloseAllConnections()
	case "logs":
		return c.eng.Logs(), nil
	case "clearLogs":
		c.eng.ClearLogs()
		return true, nil
	case "rules":
		return c.eng.Rules()
	case "matchRule":
		var p struct{ Input string `json:"input"` }
		if err := unmarshal(&p); err != nil {
			return nil, err
		}
		return c.MatchRule(p.Input)
	case "providers":
		return c.eng.Providers()
	case "updateProvider":
		var p struct {
			Kind string `json:"kind"`
			Name string `json:"name"`
		}
		if err := unmarshal(&p); err != nil {
			return nil, err
		}
		return true, c.eng.UpdateProvider(p.Kind, p.Name)
	case "geoFiles":
		return c.GeoFiles(), nil
	case "updateGeo":
		return true, c.UpdateGeo()
	case "flushDnsCache":
		return true, c.eng.FlushDNSCache()
	case "whitelist":
		return c.wl.State(), nil
	case "setWhitelistEnabled":
		var p struct{ Enabled bool `json:"enabled"` }
		if err := unmarshal(&p); err != nil {
			return nil, err
		}
		return true, c.SetWhitelistEnabled(p.Enabled)
	case "addWhitelistEntries":
		var p struct {
			Text         string `json:"text"`
			Name         string `json:"name"`
			Slot         *uint8 `json:"slot"`
			IntervalSecs uint32 `json:"intervalSecs"`
		}
		if err := unmarshal(&p); err != nil {
			return nil, err
		}
		return c.AddWhitelistEntries(p.Text, p.Name, p.Slot, p.IntervalSecs)
	case "updateWhitelistEntry":
		var p struct {
			ID           string  `json:"id"`
			Name         string  `json:"name"`
			Text         *string `json:"text"`
			Enabled      *bool   `json:"enabled"`
			Slot         *uint8  `json:"slot"`
			ClearSlot    bool    `json:"clearSlot"`
			IntervalSecs uint32  `json:"intervalSecs"`
		}
		if err := unmarshal(&p); err != nil {
			return nil, err
		}
		return true, c.UpdateWhitelistEntry(p.ID, p.Name, p.Text, p.Enabled, p.Slot, p.ClearSlot, p.IntervalSecs)
	case "removeWhitelistEntry":
		var p struct{ ID string `json:"id"` }
		if err := unmarshal(&p); err != nil {
			return nil, err
		}
		return true, c.RemoveWhitelistEntry(p.ID)
	case "whitelistNow":
		ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
		defer cancel()
		c.wl.RunAllNow(ctx)
		return true, nil
	case "networkChanged":
		c.wl.Wake()
		return true, nil
	case "backup":
		b, err := c.st.BackupZip()
		if err != nil {
			return nil, err
		}
		return base64.StdEncoding.EncodeToString(b), nil
	case "restore":
		var p struct {
			DataBase64 string `json:"dataBase64"`
			Scope      string `json:"scope"`
		}
		if err := unmarshal(&p); err != nil {
			return nil, err
		}
		raw, err := base64.StdEncoding.DecodeString(p.DataBase64)
		if err != nil {
			return nil, err
		}
		if err := c.st.RestoreZip(raw, p.Scope); err != nil {
			return nil, err
		}
		c.emit("profiles")
		c.emit("whitelist")
		return true, nil
	case "checkWebdav":
		var dav model.WebDav
		if err := unmarshal(&dav); err != nil {
			return nil, err
		}
		return true, c.CheckWebDav(dav)
	case "backupToWebdav":
		return true, c.BackupToWebDav()
	case "restoreFromWebdav":
		var p struct{ Scope string `json:"scope"` }
		if err := unmarshal(&p); err != nil {
			return nil, err
		}
		return true, c.RestoreFromWebDav(p.Scope)
	case "clearData":
		c.Stop()
		err := c.st.ClearAll()
		c.emit("profiles")
		c.emit("whitelist")
		return true, err
	case "crashEngine":
		c.eng.CrashForTest()
		return true, nil
	case "pause":
		c.eng.Stop()
		return true, nil
	case "setActive":
		return true, nil
	case "requests":
		conns, _ := c.eng.Connections()
		return conns.Items, nil
	case "clearRequests":
		return true, nil
	case "addTestLogs":
		c.eng.AppendLog("info", "[Core] diagnostic test log entry")
		return true, nil
	case "pruneCache":
		return uint32(0), nil
	case "reorderProfiles":
		var p struct{ IDs []string `json:"ids"` }
		if err := unmarshal(&p); err != nil {
			return nil, err
		}
		err := c.st.Mutate(func(st *store.PersistedState) error {
			byID := map[string]model.Profile{}
			for _, prof := range st.Profiles {
				byID[prof.ID] = prof
			}
			ordered := make([]model.Profile, 0, len(st.Profiles))
			for _, id := range p.IDs {
				if prof, ok := byID[id]; ok {
					ordered = append(ordered, prof)
					delete(byID, id)
				}
			}
			for _, prof := range st.Profiles {
				if _, ok := byID[prof.ID]; ok {
					ordered = append(ordered, prof)
				}
			}
			st.Profiles = ordered
			return nil
		})
		if err == nil {
			c.emit("profiles")
		}
		return true, err
	case "exportDiagnostics":
		var p struct{ Path string `json:"path"` }
		if err := unmarshal(&p); err != nil {
			return nil, err
		}
		b, err := c.st.BackupZip()
		if err != nil {
			return nil, err
		}
		return true, store.WriteAtomic(p.Path, b, 0o600)
	case "licenses":
		return []model.License{
			{Name: "mihomo", Version: "1.19", License: "GPL-3.0", URL: "https://github.com/MetaCubeX/mihomo"},
			{Name: "yaml.v3", Version: "3.0.1", License: "MIT / Apache-2.0", URL: "https://gopkg.in/yaml.v3"},
		}, nil
	default:
		return nil, fmt.Errorf("unknown core method: %s", method)
	}
}
