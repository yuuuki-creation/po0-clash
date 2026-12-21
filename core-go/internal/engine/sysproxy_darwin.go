//go:build darwin

package engine

import (
	"bytes"
	"fmt"
	"os/exec"
	"strconv"
	"strings"
)

func activeNetworkServices() []string {
	out, err := exec.Command("/usr/sbin/networksetup", "-listallnetworkservices").Output()
	if err != nil {
		return []string{"Wi-Fi"}
	}
	var services []string
	for _, line := range strings.Split(string(out), "\n") {
		line = strings.TrimSpace(line)
		if line == "" || strings.HasPrefix(line, "An asterisk") || strings.HasPrefix(line, "*") {
			continue
		}
		services = append(services, line)
	}
	if len(services) == 0 {
		return []string{"Wi-Fi"}
	}
	return services
}

func SetSystemProxy(port uint16, bypass []string) error {
	p := strconv.Itoa(int(port))
	var firstErr error
	for _, svc := range activeNetworkServices() {
		cmds := [][]string{
			{"-setwebproxy", svc, "127.0.0.1", p},
			{"-setsecurewebproxy", svc, "127.0.0.1", p},
			{"-setsocksfirewallproxy", svc, "127.0.0.1", p},
			{"-setwebproxystate", svc, "on"},
			{"-setsecurewebproxystate", svc, "on"},
			{"-setsocksfirewallproxystate", svc, "on"},
		}
		if len(bypass) > 0 {
			args := append([]string{"-setproxybypassdomains", svc}, bypass...)
			cmds = append(cmds, args)
		}
		for _, args := range cmds {
			var stderr bytes.Buffer
			cmd := exec.Command("/usr/sbin/networksetup", args...)
			cmd.Stderr = &stderr
			if err := cmd.Run(); err != nil && firstErr == nil {
				firstErr = fmt.Errorf("networksetup %s: %w (%s)", svc, err, strings.TrimSpace(stderr.String()))
			}
		}
	}
	return firstErr
}

func ClearSystemProxy() {
	for _, svc := range activeNetworkServices() {
		for _, flag := range []string{"-setwebproxystate", "-setsecurewebproxystate", "-setsocksfirewallproxystate"} {
			_ = exec.Command("/usr/sbin/networksetup", flag, svc, "off").Run()
		}
	}
}
