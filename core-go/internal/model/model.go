package model

const (
	DefaultMixedPort      uint16 = 7894
	DefaultIntervalSecs   uint32 = 5
	DefaultDelayURL              = "https://www.gstatic.com/generate_204"
	DefaultThemeColor     uint32 = 0xFF0064E0
	Po0PrimaryHost               = "43.142.1.200"
	Po0SecondaryHost             = "124.221.69.228"
)

var Po0Hosts = []string{Po0PrimaryHost, Po0SecondaryHost}
var Po0CIDRs = []string{Po0PrimaryHost + "/32", Po0SecondaryHost + "/32"}

var DefaultBypassDomains = []string{
	"localhost",
	"127.0.0.1",
	"::1",
	"*.local",
	"10.0.0.0/8",
	"172.16.0.0/12",
	"192.168.0.0/16",
	"169.254.0.0/16",
}

type CoreOptions struct {
	DataDir    string `json:"dataDir"`
	MihomoPath string `json:"mihomoPath,omitempty"`
	AppVersion string `json:"appVersion,omitempty"`
}

type EngineState struct {
	State   string `json:"state"` // stopped, starting, running, failed
	Message string `json:"message,omitempty"`
}

type Status struct {
	Engine      EngineState `json:"engine"`
	Mode        string      `json:"mode"`      // rule, global, direct
	RouteMode   string      `json:"routeMode"` // systemProxy, tun
	ProfileID   *string     `json:"profileId,omitempty"`
	CurrentNode *string     `json:"currentNode,omitempty"`
	Controller  string      `json:"controller,omitempty"`
	CoreVersion string      `json:"coreVersion,omitempty"`
}

type Traffic struct {
	Up   uint64 `json:"up"`
	Down uint64 `json:"down"`
}

type Release struct {
	Version string `json:"version"`
	URL     string `json:"url"`
	Notes   string `json:"notes"`
}

type ExitIP struct {
	IP      string  `json:"ip"`
	Country *string `json:"country,omitempty"`
}

type IntranetIP struct {
	IP        string  `json:"ip"`
	Interface *string `json:"interface,omitempty"`
}

type Usage struct {
	Upload   uint64 `json:"upload"`
	Download uint64 `json:"download"`
	Total    uint64 `json:"total"`
	Expire   *int64 `json:"expire,omitempty"`
}

type Profile struct {
	ID             string `json:"id"`
	Name           string `json:"name"`
	Kind           string `json:"kind"` // subscription, links, file
	URL            string `json:"url,omitempty"`
	UpdatedAt      *int64 `json:"updatedAt,omitempty"`
	Usage          *Usage `json:"usage,omitempty"`
	Selected       bool   `json:"selected"`
	AutoUpdate     bool   `json:"autoUpdate"`
	UpdateHours    uint32 `json:"updateHours"`
	UpdateViaProxy bool   `json:"updateViaProxy"`
}

type ProfileEdit struct {
	Name           string  `json:"name"`
	URL            *string `json:"url,omitempty"`
	AutoUpdate     bool    `json:"autoUpdate"`
	UpdateHours    uint32  `json:"updateHours"`
	UpdateViaProxy bool    `json:"updateViaProxy"`
}

type ImportResult struct {
	Profile Profile `json:"profile"`
	Added   uint32  `json:"added"`
}

type Node struct {
	Name  string  `json:"name"`
	Kind  string  `json:"kind"`
	Delay *uint32 `json:"delay,omitempty"`
}

type ProxyGroup struct {
	Name       string  `json:"name"`
	Kind       string  `json:"kind"`
	Selectable bool    `json:"selectable"`
	Now        *string `json:"now,omitempty"`
	Nodes      []Node  `json:"nodes"`
	Icon       *string `json:"icon,omitempty"`
}

type WhitelistResult struct {
	Outcome string  `json:"outcome"` // applied, notApplied, disabled, rejected, error
	IP      *string `json:"ip,omitempty"`
	Message *string `json:"message,omitempty"`
	At      int64   `json:"at"`
}

type WhitelistEntry struct {
	ID           string           `json:"id"`
	Kind         string           `json:"kind"` // po0, ggy
	Name         string           `json:"name"`
	Label        string           `json:"label"`
	Enabled      bool             `json:"enabled"`
	Slot         *uint8           `json:"slot,omitempty"`
	IntervalSecs uint32           `json:"intervalSecs"`
	Result       *WhitelistResult `json:"result,omitempty"`
}

type WhitelistState struct {
	Enabled  bool             `json:"enabled"`
	DirectIP *string          `json:"directIp,omitempty"`
	Entries  []WhitelistEntry `json:"entries"`
}

type Connection struct {
	ID          string   `json:"id"`
	Network     string   `json:"network"`
	Inbound     string   `json:"inbound"`
	Host        string   `json:"host"`
	Destination string   `json:"destination"`
	Source      string   `json:"source"`
	Process     *string  `json:"process,omitempty"`
	ProcessPath *string  `json:"processPath,omitempty"`
	Rule        string   `json:"rule"`
	RulePayload string   `json:"rulePayload"`
	Chains      []string `json:"chains"`
	Upload      uint64   `json:"upload"`
	Download    uint64   `json:"download"`
	Start       int64    `json:"start"`
}

type Connections struct {
	UploadTotal   uint64       `json:"uploadTotal"`
	DownloadTotal uint64       `json:"downloadTotal"`
	Items         []Connection `json:"items"`
}

type TrafficOverview struct {
	History       []Traffic `json:"history"`
	Memory        uint64    `json:"memory"`
	UploadTotal   uint64    `json:"uploadTotal"`
	DownloadTotal uint64    `json:"downloadTotal"`
	ActiveCount   uint32    `json:"activeCount"`
	RequestCount  uint32    `json:"requestCount"`
}

type LogEntry struct {
	Type    string `json:"type"` // debug, info, warning, error, silent
	Payload string `json:"payload"`
	At      int64  `json:"at"`
}

type Provider struct {
	Name      string  `json:"name"`
	Kind      string  `json:"kind"` // proxy, rule
	Vehicle   string  `json:"vehicle"`
	Behavior  *string `json:"behavior,omitempty"`
	Count     uint32  `json:"count"`
	UpdatedAt *int64  `json:"updatedAt,omitempty"`
	Usage     *Usage  `json:"usage,omitempty"`
}

type Rule struct {
	Type    string `json:"type"`
	Payload string `json:"payload"`
	Proxy   string `json:"proxy"`
}

type DNSAnswer struct {
	Name       string `json:"name"`
	RecordType string `json:"type"`
	Data       string `json:"data"`
	FakeIP     bool   `json:"fakeIp"`
}

type RuleMatch struct {
	Host          string      `json:"host"`
	DestinationIP string      `json:"destinationIp"`
	Resolved      bool        `json:"resolved"`
	RuleIndex     int32       `json:"ruleIndex"`
	RuleType      string      `json:"ruleType"`
	RulePayload   string      `json:"rulePayload"`
	Proxy         string      `json:"proxy"`
	Chains        []string    `json:"chains"`
	Mode          string      `json:"mode"`
	MatchFallback bool        `json:"matchFallback"`
	DNSAnswers    []DNSAnswer `json:"dnsAnswers,omitempty"`
}

type GeoFile struct {
	Name     string  `json:"name"`
	Size     *uint64 `json:"size,omitempty"`
	Modified *int64  `json:"modified,omitempty"`
}

type ProfileOverride struct {
	Mode                string   `json:"mode"` // standard, script, custom
	Enabled             bool     `json:"enabled"`
	AddedRules          []string `json:"addedRules"`
	DisabledGlobalRules []string `json:"disabledGlobalRules"`
	MatchTarget         *string  `json:"matchTarget,omitempty"`
	ScriptID            *string  `json:"scriptId,omitempty"`
	CustomGroups        string   `json:"customGroups"`
	CustomRules         []string `json:"customRules"`
}

type ProfileParts struct {
	Groups []string `json:"groups"`
	Rules  []string `json:"rules"`
}

type Script struct {
	ID      string `json:"id"`
	Name    string `json:"name"`
	Content string `json:"content"`
}

type ShareNode struct {
	Name string `json:"name"`
	Kind string `json:"kind"`
}

type License struct {
	Name    string `json:"name"`
	Version string `json:"version"`
	License string `json:"license"`
	URL     string `json:"url"`
}

type LaunchCheck struct {
	Recovery string `json:"recovery"` // normal, interrupted, crashed
	Previous int64  `json:"previous"`
}

type GeoxURL struct {
	GeoIP   string `json:"geoip"`
	GeoSite string `json:"geosite"`
	MMDB    string `json:"mmdb"`
	ASN     string `json:"asn"`
}

type FallbackFilter struct {
	GeoIP     bool     `json:"geoip"`
	GeoIPCode string   `json:"geoipCode"`
	GeoSite   []string `json:"geosite"`
	IPCIDR    []string `json:"ipcidr"`
	Domain    []string `json:"domain"`
}

type DNSOptions struct {
	Enable                bool              `json:"enable"`
	Listen                string            `json:"listen"`
	PreferH3              bool              `json:"preferH3"`
	UseHosts              bool              `json:"useHosts"`
	UseSystemHosts        bool              `json:"useSystemHosts"`
	RespectRules          bool              `json:"respectRules"`
	IPv6                  bool              `json:"ipv6"`
	EnhancedMode          string            `json:"enhancedMode"` // normal, fakeIp, redirHost
	FakeIPRange           string            `json:"fakeIpRange"`
	FakeIPFilter          []string          `json:"fakeIpFilter"`
	DefaultNameserver     []string          `json:"defaultNameserver"`
	Nameserver            []string          `json:"nameserver"`
	Fallback              []string          `json:"fallback"`
	ProxyServerNameserver []string          `json:"proxyServerNameserver"`
	NameserverPolicy      map[string]string `json:"nameserverPolicy"`
	FallbackFilter        FallbackFilter    `json:"fallbackFilter"`
}

type EngineOptions struct {
	MixedPort          uint16            `json:"mixedPort"`
	SocksPort          uint16            `json:"socksPort"`
	HTTPPort           uint16            `json:"httpPort"`
	AllowLAN           bool              `json:"allowLan"`
	Authentication     []string          `json:"authentication"`
	LogLevel           string            `json:"logLevel"` // debug, info, warning, error, silent
	IPv6               bool              `json:"ipv6"`
	UnifiedDelay       bool              `json:"unifiedDelay"`
	TCPConcurrent      bool              `json:"tcpConcurrent"`
	FindProcessMode    string            `json:"findProcessMode"` // off, strict, always
	KeepAliveInterval  uint32            `json:"keepAliveInterval"`
	InterfaceName      string            `json:"interfaceName"`
	TestURL            string            `json:"testUrl"`
	UserAgent          string            `json:"userAgent"`
	Hosts              map[string]string `json:"hosts"`
	ExternalController bool              `json:"externalController"`
	TunStack           string            `json:"tunStack"` // system, gvisor, mixed
	TunMTU             uint32            `json:"tunMtu"`
	TunStrictRoute     bool              `json:"tunStrictRoute"`
	TunExcludePo0      bool              `json:"tunExcludePo0"`
	TunRouteAddress    []string          `json:"tunRouteAddress"`
	TunDNSHijack       []string          `json:"tunDnsHijack"`
	GeodataLoader      string            `json:"geodataLoader"` // standard, memconservative
	GeoAutoUpdate      bool              `json:"geoAutoUpdate"`
	GeoUpdateInterval  uint32            `json:"geoUpdateInterval"`
	GeoxURL            GeoxURL           `json:"geoxUrl"`
	OverrideDNS        bool              `json:"overrideDns"`
	DNS                DNSOptions        `json:"dns"`
	AddedRules         []string          `json:"addedRules"`
	BypassDomains      []string          `json:"bypassDomains"`
	AppendSystemDNS    bool              `json:"appendSystemDns"`
	AutoSetSystemDNS   bool              `json:"autoSetSystemDns"`
}

type Hotkey struct {
	Action    string   `json:"action"` // connect, showWindow, mode, whitelistNow, systemProxy, tun
	Key       string   `json:"key"`
	Modifiers []string `json:"modifiers"` // control, alt, shift, meta
}

type WebDav struct {
	URL      string `json:"url"`
	User     string `json:"user"`
	Password string `json:"password"`
	FileName string `json:"fileName"`
}

type AppSettings struct {
	ThemeMode          string   `json:"themeMode"` // system, light, dark
	ThemeColor         uint32   `json:"themeColor"`
	Language           string   `json:"language"` // system, zh-Hans, en
	TraySpeed          bool     `json:"traySpeed"`
	LaunchAtLogin      bool     `json:"launchAtLogin"`
	AutoConnect        bool     `json:"autoConnect"`
	AutoCheckUpdate    bool     `json:"autoCheckUpdate"`
	SilentLaunch       bool     `json:"silentLaunch"`
	MinimizeOnClose    bool     `json:"minimizeOnClose"`
	HideTimeoutNodes   bool     `json:"hideTimeoutNodes"`
	ProxiesSort        string   `json:"proxiesSort"` // profile, delay, name
	DisclaimerAccepted bool     `json:"disclaimerAccepted"`
	DeveloperMode      bool     `json:"developerMode"`
	Hotkeys            []Hotkey `json:"hotkeys"`
	WebDav             *WebDav  `json:"webdav,omitempty"`
}

func DefaultGeoxURL() GeoxURL {
	const base = "https://testingcf.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release"
	return GeoxURL{
		GeoIP:   base + "/geoip.dat",
		GeoSite: base + "/geosite.dat",
		MMDB:    base + "/country.mmdb",
		ASN:     base + "/GeoLite2-ASN.mmdb",
	}
}

func DefaultDNSOptions() DNSOptions {
	return DNSOptions{
		Enable:         true,
		UseHosts:       true,
		UseSystemHosts: true,
		EnhancedMode:   "fakeIp",
		FakeIPRange:    "198.18.0.1/16",
		FakeIPFilter: []string{
			"*.lan", "*.local", "localhost",
			"+.msftconnecttest.com", "+.msftncsi.com",
			"time.*.com", "ntp.*.com",
		},
		DefaultNameserver:     []string{"223.5.5.5", "119.29.29.29"},
		Nameserver:            []string{"https://dns.alidns.com/dns-query", "https://doh.pub/dns-query"},
		Fallback:              []string{},
		ProxyServerNameserver: []string{"https://doh.pub/dns-query"},
		NameserverPolicy:      map[string]string{},
		FallbackFilter: FallbackFilter{
			GeoIP:     true,
			GeoIPCode: "CN",
			GeoSite:   []string{},
			IPCIDR:    []string{"240.0.0.0/4"},
			Domain:    []string{"+.google.com", "+.facebook.com", "+.youtube.com"},
		},
	}
}

func DefaultEngineOptions() EngineOptions {
	bypass := make([]string, len(DefaultBypassDomains))
	copy(bypass, DefaultBypassDomains)
	return EngineOptions{
		MixedPort:         DefaultMixedPort,
		LogLevel:          "info",
		UnifiedDelay:      true,
		TCPConcurrent:     true,
		FindProcessMode:   "strict",
		TestURL:           DefaultDelayURL,
		Hosts:             map[string]string{},
		TunStack:          "mixed",
		TunMTU:            9000,
		TunStrictRoute:    true,
		TunExcludePo0:     true,
		TunRouteAddress:   []string{},
		TunDNSHijack:      []string{"any:53"},
		GeodataLoader:     "memconservative",
		GeoUpdateInterval: 24,
		GeoxURL:           DefaultGeoxURL(),
		DNS:               DefaultDNSOptions(),
		AddedRules:        []string{},
		BypassDomains:     bypass,
		AutoSetSystemDNS:  true,
	}
}

func DefaultAppSettings() AppSettings {
	return AppSettings{
		ThemeMode:          "system",
		ThemeColor:         DefaultThemeColor,
		Language:           "system",
		TraySpeed:          true,
		AutoCheckUpdate:    true,
		MinimizeOnClose:    true,
		ProxiesSort:        "profile",
		DisclaimerAccepted: true,
		Hotkeys: []Hotkey{
			{Action: "connect", Key: "KeyP", Modifiers: []string{"meta", "shift"}},
			{Action: "mode", Key: "KeyM", Modifiers: []string{"meta", "shift"}},
			{Action: "whitelistNow", Key: "KeyW", Modifiers: []string{"meta", "shift"}},
			{Action: "showWindow", Key: "KeyO", Modifiers: []string{"meta", "shift"}},
		},
	}
}

func DefaultProfileOverride() ProfileOverride {
	return ProfileOverride{
		Mode:                "standard",
		AddedRules:          []string{},
		DisabledGlobalRules: []string{},
		CustomRules:         []string{},
	}
}
