package config

import (
	"encoding/base64"
	"encoding/json"
	"fmt"
	"net/url"
	"strconv"
	"strings"

	"gopkg.in/yaml.v3"

	"github.com/yuuuki-creation/po0-clash/core-go/internal/model"
)

const DirectListenerName = "po0-direct"

type DirectListener struct {
	Port     uint16
	Username string
	Password string
}

func (d DirectListener) ProxyURL() string {
	return fmt.Sprintf("http://%s:%s@127.0.0.1:%d", url.QueryEscape(d.Username), url.QueryEscape(d.Password), d.Port)
}

type AssembleParams struct {
	BaseYAML       string
	Mode           string
	RouteMode      string
	TunFD          *int
	SocketPath     string
	ControllerAddr string
	Secret         string
	Direct         DirectListener
	Options        model.EngineOptions
	Override       model.ProfileOverride
}

var strippedKeys = []string{
	"port", "socks-port", "redir-port", "tproxy-port", "mixed-port",
	"allow-lan", "bind-address", "authentication", "skip-auth-prefixes",
	"external-controller", "external-controller-tls", "external-controller-unix",
	"external-controller-pipe", "external-controller-cors", "external-ui",
	"external-ui-url", "external-ui-name", "external-doh-server",
	"secret", "tun", "profile",
}

func Assemble(p AssembleParams) (string, error) {
	doc := map[string]any{}
	if strings.TrimSpace(p.BaseYAML) != "" {
		if err := yaml.Unmarshal([]byte(p.BaseYAML), &doc); err != nil {
			return "", fmt.Errorf("parse profile YAML: %w", err)
		}
	}
	if doc == nil {
		doc = map[string]any{}
	}
	for _, k := range strippedKeys {
		delete(doc, k)
	}

	mixedPort := p.Options.MixedPort
	if mixedPort == 0 {
		mixedPort = model.DefaultMixedPort
	}
	doc["mixed-port"] = int(mixedPort)
	if p.Options.SocksPort > 0 {
		doc["socks-port"] = int(p.Options.SocksPort)
	}
	if p.Options.HTTPPort > 0 {
		doc["port"] = int(p.Options.HTTPPort)
	}
	doc["allow-lan"] = p.Options.AllowLAN
	if p.Options.AllowLAN {
		doc["bind-address"] = "*"
	} else {
		doc["bind-address"] = "127.0.0.1"
	}
	if len(p.Options.Authentication) > 0 {
		doc["authentication"] = p.Options.Authentication
	}
	doc["mode"] = normalizeMode(p.Mode)
	doc["log-level"] = normalizeLogLevel(p.Options.LogLevel)
	doc["ipv6"] = p.Options.IPv6
	doc["unified-delay"] = p.Options.UnifiedDelay
	doc["tcp-concurrent"] = p.Options.TCPConcurrent
	doc["find-process-mode"] = normalizeFindProcess(p.Options.FindProcessMode)
	if p.Options.KeepAliveInterval > 0 {
		doc["keep-alive-interval"] = int(p.Options.KeepAliveInterval)
	}
	if p.Options.InterfaceName != "" {
		doc["interface-name"] = p.Options.InterfaceName
	}
	if len(p.Options.Hosts) > 0 {
		doc["hosts"] = p.Options.Hosts
	}
	doc["geodata-loader"] = normalizeGeodataLoader(p.Options.GeodataLoader)
	doc["geo-auto-update"] = p.Options.GeoAutoUpdate
	if p.Options.GeoUpdateInterval > 0 {
		doc["geo-update-interval"] = int(p.Options.GeoUpdateInterval)
	}
	doc["geox-url"] = map[string]any{
		"geoip":   p.Options.GeoxURL.GeoIP,
		"geosite": p.Options.GeoxURL.GeoSite,
		"mmdb":    p.Options.GeoxURL.MMDB,
		"asn":     p.Options.GeoxURL.ASN,
	}
	if p.SocketPath != "" {
		doc["external-controller-unix"] = p.SocketPath
	}
	if p.ControllerAddr != "" {
		doc["external-controller"] = p.ControllerAddr
	} else if p.Options.ExternalController {
		doc["external-controller"] = "127.0.0.1:9090"
	}
	doc["secret"] = p.Secret
	doc["profile"] = map[string]any{
		"store-selected": true,
		"store-fake-ip":  true,
	}

	// Inject po0-direct listener so firewall whitelist traffic always exits directly (ADR 0012).
	listeners := extractSlice(doc["listeners"])
	filteredListeners := make([]any, 0, len(listeners)+1)
	for _, item := range listeners {
		if m, ok := item.(map[string]any); ok && m["name"] == DirectListenerName {
			continue
		}
		filteredListeners = append(filteredListeners, item)
	}
	filteredListeners = append(filteredListeners, map[string]any{
		"name":   DirectListenerName,
		"type":   "mixed",
		"port":   int(p.Direct.Port),
		"listen": "127.0.0.1",
		"proxy":  "DIRECT",
		"users": []map[string]any{
			{"username": p.Direct.Username, "password": p.Direct.Password},
		},
	})
	doc["listeners"] = filteredListeners

	if p.RouteMode == "tun" || p.TunFD != nil {
		stack := p.Options.TunStack
		if stack == "" {
			stack = "mixed"
		}
		mtu := p.Options.TunMTU
		if mtu == 0 {
			mtu = 9000
		}
		hijack := p.Options.TunDNSHijack
		if len(hijack) == 0 {
			hijack = []string{"any:53"}
		}
		excludes := append([]string{}, p.Options.TunRouteAddress...)
		if p.Options.TunExcludePo0 {
			excludes = appendUnique(excludes, model.Po0CIDRs...)
		}
		tunCfg := map[string]any{
			"enable":                true,
			"stack":                 stack,
			"mtu":                   int(mtu),
			"strict-route":          p.Options.TunStrictRoute,
			"auto-route":            p.TunFD == nil,
			"auto-detect-interface": p.TunFD == nil,
			"dns-hijack":            hijack,
		}
		if p.TunFD != nil {
			tunCfg["file-descriptor"] = *p.TunFD
		}
		if len(excludes) > 0 {
			tunCfg["route-exclude-address"] = excludes
		}
		doc["tun"] = tunCfg
	}

	if p.Options.OverrideDNS || p.RouteMode == "tun" || doc["dns"] == nil {
		doc["dns"] = buildDNS(p.Options.DNS)
	}

	doc["rules"] = assembleRules(doc["rules"], p.Options.AddedRules, p.Override)

	out, err := yaml.Marshal(doc)
	if err != nil {
		return "", fmt.Errorf("marshal runtime YAML: %w", err)
	}
	return string(out), nil
}

func buildDNS(d model.DNSOptions) map[string]any {
	mode := "fake-ip"
	switch d.EnhancedMode {
	case "normal":
		mode = "normal"
	case "redirHost":
		mode = "redir-host"
	}
	out := map[string]any{
		"enable":                d.Enable,
		"prefer-h3":             d.PreferH3,
		"use-hosts":             d.UseHosts,
		"use-system-hosts":      d.UseSystemHosts,
		"respect-rules":         d.RespectRules,
		"ipv6":                  d.IPv6,
		"enhanced-mode":         mode,
		"fake-ip-range":         d.FakeIPRange,
		"fake-ip-filter":        d.FakeIPFilter,
		"default-nameserver":    d.DefaultNameserver,
		"nameserver":            d.Nameserver,
		"proxy-server-nameserver": d.ProxyServerNameserver,
	}
	if d.Listen != "" {
		out["listen"] = d.Listen
	}
	if len(d.Fallback) > 0 {
		out["fallback"] = d.Fallback
		out["fallback-filter"] = map[string]any{
			"geoip":      d.FallbackFilter.GeoIP,
			"geoip-code": d.FallbackFilter.GeoIPCode,
			"geosite":    d.FallbackFilter.GeoSite,
			"ipcidr":     d.FallbackFilter.IPCIDR,
			"domain":     d.FallbackFilter.Domain,
		}
	}
	if len(d.NameserverPolicy) > 0 {
		out["nameserver-policy"] = d.NameserverPolicy
	}
	return out
}

func assembleRules(existing any, globalRules []string, ov model.ProfileOverride) []string {
	builtin := []string{
		fmt.Sprintf("IP-CIDR,%s/32,DIRECT,no-resolve", model.Po0PrimaryHost),
		fmt.Sprintf("IP-CIDR,%s/32,DIRECT,no-resolve", model.Po0SecondaryHost),
		"DOMAIN-SUFFIX,guguyun.com,DIRECT",
	}
	disabled := map[string]bool{}
	for _, r := range ov.DisabledGlobalRules {
		disabled[strings.TrimSpace(r)] = true
	}
	out := make([]string, 0, len(builtin)+len(globalRules)+16)
	out = append(out, builtin...)
	for _, r := range globalRules {
		r = strings.TrimSpace(r)
		if r != "" && !disabled[r] {
			out = append(out, r)
		}
	}
	if ov.Enabled {
		for _, r := range ov.AddedRules {
			if r = strings.TrimSpace(r); r != "" {
				out = append(out, r)
			}
		}
	}
	for _, item := range extractSlice(existing) {
		if s, ok := item.(string); ok && strings.TrimSpace(s) != "" {
			out = append(out, strings.TrimSpace(s))
		}
	}
	if len(out) == len(builtin) {
		out = append(out, "MATCH,DIRECT")
	}
	return out
}

func ExtractParts(rawYAML string) model.ProfileParts {
	parts := model.ProfileParts{Groups: []string{}, Rules: []string{}}
	doc := map[string]any{}
	if err := yaml.Unmarshal([]byte(rawYAML), &doc); err != nil {
		return parts
	}
	for _, item := range extractSlice(doc["proxy-groups"]) {
		if m, ok := item.(map[string]any); ok {
			if name, ok := m["name"].(string); ok && name != "" {
				parts.Groups = append(parts.Groups, name)
			}
		}
	}
	for _, item := range extractSlice(doc["rules"]) {
		if s, ok := item.(string); ok && s != "" {
			parts.Rules = append(parts.Rules, s)
		}
	}
	return parts
}

func ParseShareLinks(text string) ([]map[string]any, error) {
	lines := strings.Split(strings.ReplaceAll(text, "\r\n", "\n"), "\n")
	if len(lines) == 1 && !strings.Contains(lines[0], "://") {
		if decoded, err := decodeBase64Flex(strings.TrimSpace(lines[0])); err == nil && strings.Contains(decoded, "://") {
			lines = strings.Split(strings.ReplaceAll(decoded, "\r\n", "\n"), "\n")
		}
	}
	proxies := make([]map[string]any, 0)
	usedNames := map[string]int{}
	for _, raw := range lines {
		line := strings.TrimSpace(raw)
		if line == "" || strings.HasPrefix(line, "#") {
			continue
		}
		var proxy map[string]any
		switch {
		case strings.HasPrefix(line, "ss://"):
			proxy = parseSS(line)
		case strings.HasPrefix(line, "trojan://"):
			proxy = parseTrojan(line)
		case strings.HasPrefix(line, "hysteria2://"), strings.HasPrefix(line, "hy2://"):
			proxy = parseHysteria2(line)
		case strings.HasPrefix(line, "vmess://"):
			proxy = parseVMess(line)
		case strings.HasPrefix(line, "vless://"):
			proxy = parseVLESS(line)
		}
		if proxy == nil {
			continue
		}
		name, _ := proxy["name"].(string)
		if name == "" {
			name = fmt.Sprintf("Node %d", len(proxies)+1)
		}
		if n := usedNames[name]; n > 0 {
			proxy["name"] = fmt.Sprintf("%s %d", name, n+1)
		}
		usedNames[name]++
		proxies = append(proxies, proxy)
	}
	if len(proxies) == 0 {
		return nil, fmt.Errorf("no valid share links found")
	}
	return proxies, nil
}

func BuildLinksProfileYAML(proxies []map[string]any) (string, error) {
	names := make([]string, 0, len(proxies))
	for _, p := range proxies {
		if n, ok := p["name"].(string); ok {
			names = append(names, n)
		}
	}
	doc := map[string]any{
		"proxies": proxies,
		"proxy-groups": []map[string]any{
			{"name": "节点选择", "type": "select", "proxies": names},
		},
		"rules": []string{
			"IP-CIDR,127.0.0.0/8,DIRECT,no-resolve",
			"IP-CIDR,10.0.0.0/8,DIRECT,no-resolve",
			"IP-CIDR,172.16.0.0/12,DIRECT,no-resolve",
			"IP-CIDR,192.168.0.0/16,DIRECT,no-resolve",
			"MATCH,节点选择",
		},
	}
	b, err := yaml.Marshal(doc)
	return string(b), err
}

func parseSS(line string) map[string]any {
	u, err := url.Parse(line)
	if err != nil {
		return nil
	}
	name, _ := url.QueryUnescape(u.Fragment)
	host := u.Hostname()
	port, _ := strconv.Atoi(u.Port())
	var cipher, password string
	if u.User != nil {
		if pw, hasPw := u.User.Password(); hasPw {
			cipher = u.User.Username()
			password = pw
		} else if decoded, err := decodeBase64Flex(u.User.Username()); err == nil {
			if c, p, ok := strings.Cut(decoded, ":"); ok {
				cipher, password = c, p
			}
		}
	}
	if host == "" || port == 0 || cipher == "" {
		return nil
	}
	if name == "" {
		name = host
	}
	return map[string]any{
		"name": name, "type": "ss", "server": host, "port": port,
		"cipher": cipher, "password": password, "udp": true,
	}
}

func parseTrojan(line string) map[string]any {
	u, err := url.Parse(line)
	if err != nil || u.Hostname() == "" {
		return nil
	}
	port, _ := strconv.Atoi(u.Port())
	if port == 0 {
		port = 443
	}
	name, _ := url.QueryUnescape(u.Fragment)
	if name == "" {
		name = u.Hostname()
	}
	q := u.Query()
	m := map[string]any{
		"name": name, "type": "trojan", "server": u.Hostname(), "port": port,
		"password": u.User.Username(), "udp": true,
	}
	if sni := q.Get("sni"); sni != "" {
		m["sni"] = sni
	}
	if q.Get("allowInsecure") == "1" || q.Get("insecure") == "1" {
		m["skip-cert-verify"] = true
	}
	return m
}

func parseHysteria2(line string) map[string]any {
	u, err := url.Parse(line)
	if err != nil || u.Hostname() == "" {
		return nil
	}
	port, _ := strconv.Atoi(u.Port())
	if port == 0 {
		port = 443
	}
	name, _ := url.QueryUnescape(u.Fragment)
	if name == "" {
		name = u.Hostname()
	}
	q := u.Query()
	m := map[string]any{
		"name": name, "type": "hysteria2", "server": u.Hostname(), "port": port,
		"password": u.User.Username(),
	}
	if sni := q.Get("sni"); sni != "" {
		m["sni"] = sni
	}
	if q.Get("insecure") == "1" {
		m["skip-cert-verify"] = true
	}
	return m
}

func parseVMess(line string) map[string]any {
	raw := strings.TrimPrefix(line, "vmess://")
	decoded, err := decodeBase64Flex(raw)
	if err != nil {
		return nil
	}
	var v map[string]any
	if err := json.Unmarshal([]byte(decoded), &v); err != nil {
		return nil
	}
	server, _ := v["add"].(string)
	uuid, _ := v["id"].(string)
	if server == "" || uuid == "" {
		return nil
	}
	port := 443
	switch pv := v["port"].(type) {
	case float64:
		port = int(pv)
	case string:
		if p, err := strconv.Atoi(pv); err == nil {
			port = p
		}
	}
	name, _ := v["ps"].(string)
	if name == "" {
		name = server
	}
	return map[string]any{
		"name": name, "type": "vmess", "server": server, "port": port,
		"uuid": uuid, "alterId": 0, "cipher": "auto", "udp": true,
		"tls": v["tls"] == "tls",
	}
}

func parseVLESS(line string) map[string]any {
	u, err := url.Parse(line)
	if err != nil || u.Hostname() == "" {
		return nil
	}
	port, _ := strconv.Atoi(u.Port())
	if port == 0 {
		port = 443
	}
	name, _ := url.QueryUnescape(u.Fragment)
	if name == "" {
		name = u.Hostname()
	}
	q := u.Query()
	m := map[string]any{
		"name": name, "type": "vless", "server": u.Hostname(), "port": port,
		"uuid": u.User.Username(), "udp": true,
		"tls": q.Get("security") == "tls" || q.Get("security") == "reality",
	}
	if sni := q.Get("sni"); sni != "" {
		m["servername"] = sni
	}
	if flow := q.Get("flow"); flow != "" {
		m["flow"] = flow
	}
	return m
}

func decodeBase64Flex(s string) (string, error) {
	s = strings.TrimSpace(s)
	if rem := len(s) % 4; rem != 0 {
		s += strings.Repeat("=", 4-rem)
	}
	if b, err := base64.StdEncoding.DecodeString(s); err == nil {
		return string(b), nil
	}
	b, err := base64.URLEncoding.DecodeString(s)
	return string(b), err
}

func extractSlice(v any) []any {
	if s, ok := v.([]any); ok {
		return s
	}
	return nil
}

func appendUnique(list []string, items ...string) []string {
	seen := map[string]bool{}
	for _, s := range list {
		seen[s] = true
	}
	for _, s := range items {
		if !seen[s] {
			list = append(list, s)
			seen[s] = true
		}
	}
	return list
}

func normalizeMode(m string) string {
	switch strings.ToLower(m) {
	case "global":
		return "global"
	case "direct":
		return "direct"
	default:
		return "rule"
	}
}

func normalizeLogLevel(l string) string {
	switch strings.ToLower(l) {
	case "debug", "info", "warning", "error", "silent":
		return strings.ToLower(l)
	default:
		return "info"
	}
}

func normalizeFindProcess(m string) string {
	switch strings.ToLower(m) {
	case "off", "strict", "always":
		return strings.ToLower(m)
	default:
		return "strict"
	}
}

func normalizeGeodataLoader(l string) string {
	if strings.ToLower(l) == "standard" {
		return "standard"
	}
	return "memconservative"
}
