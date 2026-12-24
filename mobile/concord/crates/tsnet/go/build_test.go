package main

import (
	"go/ast"
	"go/constant"
	"go/parser"
	"go/token"
	"go/types"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

// Tailscale links a feature unless a tag omits it, so an upgrade links whatever it adds or
// stops gating: log upload and the system proxy among them.
func TestTheBuildLinksOnlyTheTailscaleFeaturesThisLibraryChose(t *testing.T) {
	enabled := strings.Fields(`BakedRoots C2N Conn25 DNS Health IPNBus NATTraversal OAuthKey
		PeerAPIClient PeerAPIServer PortMapper RouteCheck Serve TailnetLock UDPTransport
		UseExitNode UseRoutes`)
	packages := strings.Fields(`c2n condlite/expvar oauthkey portmapper`)
	raw, err := os.ReadFile("omit-tags.txt")
	if err != nil {
		t.Fatal(err)
	}
	tags := strings.Join(strings.Fields(string(raw)), ",")
	const feature = "github.com/sagernet/tailscale/feature/"
	for _, target := range []string{"android/arm64", "darwin/arm64", "linux/amd64", "windows/amd64"} {
		t.Run(target, func(t *testing.T) {
			goos, goarch, _ := strings.Cut(target, "/")
			cmd := exec.Command("go", "list", "-deps", "-tags", tags,
				"-f", `{{.ImportPath}}{{"\t"}}{{.Dir}}{{"\t"}}{{join .GoFiles "\t"}}`, ".")
			cmd.Env = append(os.Environ(), "GOOS="+goos, "GOARCH="+goarch, "CGO_ENABLED=1", "GOTOOLCHAIN=local")
			cmd.Stderr = os.Stderr
			out, err := cmd.Output()
			if err != nil {
				t.Fatal(err)
			}
			var gotEnabled, gotPackages []string
			for _, line := range strings.Split(strings.TrimSpace(string(out)), "\n") {
				fields := strings.Split(line, "\t")
				name, ok := strings.CutPrefix(fields[0], feature)
				switch {
				case !ok || strings.HasPrefix(name, "condregister"):
				case name == "buildfeatures":
					gotEnabled = enabledFeatures(t, fields[1], fields[2:])
				default:
					gotPackages = append(gotPackages, name)
				}
			}
			slices.Sort(gotEnabled)
			slices.Sort(gotPackages)
			if !slices.Equal(gotEnabled, enabled) {
				t.Errorf("features the build enables:\n got %v\nwant %v", gotEnabled, enabled)
			}
			if !slices.Equal(gotPackages, packages) {
				t.Errorf("feature packages the build links:\n got %v\nwant %v", gotPackages, packages)
			}
		})
	}
}

func enabledFeatures(t *testing.T, dir string, files []string) []string {
	t.Helper()
	fset := token.NewFileSet()
	var parsed []*ast.File
	for _, file := range files {
		f, err := parser.ParseFile(fset, filepath.Join(dir, file), nil, 0)
		if err != nil {
			t.Fatal(err)
		}
		parsed = append(parsed, f)
	}
	pkg, err := new(types.Config).Check("buildfeatures", fset, parsed, nil)
	if err != nil {
		t.Fatal(err)
	}
	var enabled []string
	for _, name := range pkg.Scope().Names() {
		feature, ok := strings.CutPrefix(name, "Has")
		if !ok {
			continue
		}
		c, ok := pkg.Scope().Lookup(name).(*types.Const)
		if !ok || c.Val().Kind() != constant.Bool {
			t.Fatalf("%s is not a boolean constant", name)
		}
		if constant.BoolVal(c.Val()) {
			enabled = append(enabled, feature)
		}
	}
	return enabled
}
