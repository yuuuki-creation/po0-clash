package core_test

import (
	"encoding/json"
	"strings"
	"testing"

	"github.com/yuuuki-creation/po0-clash/core-go/internal/config"
	"github.com/yuuuki-creation/po0-clash/core-go/internal/core"
	"github.com/yuuuki-creation/po0-clash/core-go/internal/model"
	"github.com/yuuuki-creation/po0-clash/core-go/internal/whitelist"
)

func TestWhitelistParseAndRedact(t *testing.T) {
	secrets, err := whitelist.ParseInput("pgnfw_secret123456@2, https://www.guguyun.com/f/whitelist?token=ggy_abc987")
	if err != nil {
		t.Fatalf("ParseInput failed: %v", err)
	}
	if len(secrets) != 2 {
		t.Fatalf("expected 2 secrets, got %d", len(secrets))
	}
	if secrets[0].Kind != "po0" || secrets[0].Slot == nil || *secrets[0].Slot != 2 {
		t.Fatalf("unexpected po0 secret: %+v", secrets[0])
	}
	if secrets[1].Kind != "ggy" || secrets[1].Value != "ggy_abc987" {
		t.Fatalf("unexpected ggy secret: %+v", secrets[1])
	}
	redacted := secrets[0].Redact("err for pgnfw_secret123456")
	if strings.Contains(redacted, "pgnfw_secret123456") {
		t.Fatalf("secret not redacted: %s", redacted)
	}
	if _, err := whitelist.ParseInput("pgnfw_secret123456@9"); err == nil {
		t.Fatal("expected error for invalid slot 9")
	}
}

func TestConfigAssembleAndShareLinks(t *testing.T) {
	links := strings.Join([]string{
		"hysteria2://pass@hk1.example:443#香港 IEPL 01",
		"trojan://pwd@jp1.example:443#日本东京 01",
		"ss://YWVzLTI1Ni1nY206cGFzcw==@sg1.example:8388#新加坡 BGP 01",
	}, "\n")
	proxies, err := config.ParseShareLinks(links)
	if err != nil {
		t.Fatalf("ParseShareLinks failed: %v", err)
	}
	if len(proxies) != 3 {
		t.Fatalf("expected 3 proxies, got %d", len(proxies))
	}
	base, err := config.BuildLinksProfileYAML(proxies)
	if err != nil {
		t.Fatalf("BuildLinksProfileYAML failed: %v", err)
	}
	assembled, err := config.Assemble(config.AssembleParams{
		BaseYAML:   base,
		Mode:       "rule",
		RouteMode:  "tun",
		SocketPath: "/tmp/po0-test.sock",
		Secret:     "sec",
		Direct:     config.DirectListener{Port: 19999, Username: "po0", Password: "pw"},
		Options:    model.DefaultEngineOptions(),
		Override:   model.DefaultProfileOverride(),
	})
	if err != nil {
		t.Fatalf("Assemble failed: %v", err)
	}
	for _, needle := range []string{"po0-direct", "external-controller-unix: /tmp/po0-test.sock", "43.142.1.200/32", "enable: true"} {
		if !strings.Contains(assembled, needle) {
			t.Fatalf("assembled YAML missing %q:\n%s", needle, assembled)
		}
	}
}

func TestCoreLifecycleAndDispatch(t *testing.T) {
	c, err := core.Open(model.CoreOptions{DataDir: t.TempDir(), AppVersion: "1.0.0"}, nil)
	if err != nil {
		t.Fatalf("core.Open failed: %v", err)
	}
	defer c.Shutdown()

	res, err := c.ImportLinks("测试节点", "trojan://pwd@jp1.example:443#日本 01")
	if err != nil {
		t.Fatalf("ImportLinks failed: %v", err)
	}
	if res.Added != 1 || !res.Profile.Selected {
		t.Fatalf("unexpected import result: %+v", res)
	}

	if err := c.SetMode("global"); err != nil {
		t.Fatalf("SetMode failed: %v", err)
	}
	if st := c.Status(); st.Mode != "global" {
		t.Fatalf("expected mode global, got %s", st.Mode)
	}

	slot := uint8(0)
	entries, err := c.AddWhitelistEntries("pgnfw_testtoken12345", "主力", &slot, 30)
	if err != nil || len(entries) != 1 {
		t.Fatalf("AddWhitelistEntries failed: %v %+v", err, entries)
	}

	b64, err := c.Dispatch("backup", nil)
	if err != nil || b64 == "" {
		t.Fatalf("backup dispatch failed: %v", err)
	}
	restoreParams, _ := json.Marshal(map[string]string{"dataBase64": b64.(string), "scope": "all"})
	if _, err := c.Dispatch("restore", restoreParams); err != nil {
		t.Fatalf("restore dispatch failed: %v", err)
	}
}
