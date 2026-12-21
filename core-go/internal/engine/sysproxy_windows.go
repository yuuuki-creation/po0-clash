//go:build windows

package engine

import (
	"fmt"
	"os/exec"
	"strings"
	"syscall"
)

const (
	internetSettingsKey      = `HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings`
	internetOptionSettings   = 39
	internetOptionRefresh    = 37
)

var (
	wininetDLL        = syscall.NewLazyDLL("wininet.dll")
	internetSetOption = wininetDLL.NewProc("InternetSetOptionW")
)

func notifyWinInet() {
	_, _, _ = internetSetOption.Call(0, internetOptionSettings, 0, 0)
	_, _, _ = internetSetOption.Call(0, internetOptionRefresh, 0, 0)
}

func SetSystemProxy(port uint16, bypass []string) error {
	server := fmt.Sprintf("127.0.0.1:%d", port)
	override := strings.Join(bypass, ";")
	if !strings.Contains(override, "<local>") {
		if override != "" {
			override += ";"
		}
		override += "<local>"
	}
	cmds := [][]string{
		{"add", internetSettingsKey, "/v", "ProxyEnable", "/t", "REG_DWORD", "/d", "1", "/f"},
		{"add", internetSettingsKey, "/v", "ProxyServer", "/t", "REG_SZ", "/d", server, "/f"},
		{"add", internetSettingsKey, "/v", "ProxyOverride", "/t", "REG_SZ", "/d", override, "/f"},
	}
	for _, args := range cmds {
		if out, err := exec.Command("reg.exe", args...).CombinedOutput(); err != nil {
			return fmt.Errorf("reg %v: %w (%s)", args, err, strings.TrimSpace(string(out)))
		}
	}
	notifyWinInet()
	return nil
}

func ClearSystemProxy() {
	_ = exec.Command("reg.exe", "add", internetSettingsKey, "/v", "ProxyEnable", "/t", "REG_DWORD", "/d", "0", "/f").Run()
	notifyWinInet()
}
