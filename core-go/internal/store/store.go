package store

import (
	"archive/zip"
	"bytes"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"time"

	"github.com/yuuuki-creation/po0-clash/core-go/internal/model"
)

type WhitelistRecord struct {
	ID           string                 `json:"id"`
	Kind         string                 `json:"kind"`
	Name         string                 `json:"name"`
	Secret       string                 `json:"secret"`
	Enabled      bool                   `json:"enabled"`
	Slot         *uint8                 `json:"slot,omitempty"`
	IntervalSecs uint32                 `json:"intervalSecs"`
	Result       *model.WhitelistResult `json:"result,omitempty"`
}

type WhitelistDisk struct {
	Enabled bool              `json:"enabled"`
	Entries []WhitelistRecord `json:"entries"`
}

type PersistedState struct {
	Mode          string              `json:"mode"`
	RouteMode     string              `json:"routeMode"`
	WasConnected  bool                `json:"wasConnected"`
	SelectedID    string              `json:"selectedProfileId,omitempty"`
	Profiles      []model.Profile     `json:"profiles"`
	EngineOptions model.EngineOptions `json:"engineOptions"`
	AppSettings   model.AppSettings   `json:"appSettings"`
	Scripts       []model.Script      `json:"scripts"`
	Whitelist     WhitelistDisk       `json:"whitelist"`
}

type LaunchMarker struct {
	InProgress bool  `json:"inProgress"`
	StartedAt  int64 `json:"startedAt"`
}

type Store struct {
	mu      sync.RWMutex
	dataDir string
	state   PersistedState
}

func Open(dataDir string) (*Store, error) {
	if err := os.MkdirAll(filepath.Join(dataDir, "profiles"), 0o755); err != nil {
		return nil, err
	}
	if err := os.MkdirAll(filepath.Join(dataDir, "runtime"), 0o755); err != nil {
		return nil, err
	}
	s := &Store{
		dataDir: dataDir,
		state:   defaultState(),
	}
	if err := s.load(); err != nil && !errors.Is(err, os.ErrNotExist) {
		return nil, err
	}
	return s, nil
}

func defaultState() PersistedState {
	return PersistedState{
		Mode:          "rule",
		RouteMode:     "systemProxy",
		Profiles:      []model.Profile{},
		EngineOptions: model.DefaultEngineOptions(),
		AppSettings:   model.DefaultAppSettings(),
		Scripts:       []model.Script{},
		Whitelist: WhitelistDisk{
			Enabled: true,
			Entries: []WhitelistRecord{},
		},
	}
}

func (s *Store) DataDir() string { return s.dataDir }

func (s *Store) statePath() string { return filepath.Join(s.dataDir, "state.json") }

func (s *Store) ProfileYAMLPath(id string) string {
	return filepath.Join(s.dataDir, "profiles", id+".yaml")
}

func (s *Store) ProfileOverridePath(id string) string {
	return filepath.Join(s.dataDir, "profiles", id+".override.json")
}

func (s *Store) RuntimeConfigPath() string {
	return filepath.Join(s.dataDir, "runtime", "config.yaml")
}

func (s *Store) load() error {
	raw, err := os.ReadFile(s.statePath())
	if err != nil {
		return err
	}
	st := defaultState()
	if err := json.Unmarshal(raw, &st); err != nil {
		return err
	}
	if st.Mode == "" {
		st.Mode = "rule"
	}
	if st.RouteMode == "" {
		st.RouteMode = "systemProxy"
	}
	if st.Profiles == nil {
		st.Profiles = []model.Profile{}
	}
	if st.Scripts == nil {
		st.Scripts = []model.Script{}
	}
	if st.Whitelist.Entries == nil {
		st.Whitelist.Entries = []WhitelistRecord{}
	}
	s.state = st
	return nil
}

func (s *Store) saveLocked() error {
	raw, err := json.MarshalIndent(s.state, "", "  ")
	if err != nil {
		return err
	}
	return WriteAtomic(s.statePath(), raw, 0o600)
}

func WriteAtomic(path string, data []byte, perm os.FileMode) error {
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return err
	}
	tmp := fmt.Sprintf("%s.%d.tmp", path, time.Now().UnixNano())
	if err := os.WriteFile(tmp, data, perm); err != nil {
		return err
	}
	if err := os.Rename(tmp, path); err != nil {
		_ = os.Remove(tmp)
		return err
	}
	return nil
}

func NewID() string {
	var b [8]byte
	_, _ = rand.Read(b[:])
	return hex.EncodeToString(b[:])
}

func (s *Store) Snapshot() PersistedState {
	s.mu.RLock()
	defer s.mu.RUnlock()
	raw, _ := json.Marshal(s.state)
	var out PersistedState
	_ = json.Unmarshal(raw, &out)
	return out
}

func (s *Store) Mutate(fn func(*PersistedState) error) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if err := fn(&s.state); err != nil {
		return err
	}
	return s.saveLocked()
}

func (s *Store) ReadProfileYAML(id string) (string, error) {
	b, err := os.ReadFile(s.ProfileYAMLPath(id))
	if err != nil {
		return "", err
	}
	return string(b), nil
}

func (s *Store) WriteProfileYAML(id, content string) error {
	return WriteAtomic(s.ProfileYAMLPath(id), []byte(content), 0o600)
}

func (s *Store) RemoveProfileFiles(id string) {
	_ = os.Remove(s.ProfileYAMLPath(id))
	_ = os.Remove(s.ProfileOverridePath(id))
}

func (s *Store) ReadOverride(id string) model.ProfileOverride {
	raw, err := os.ReadFile(s.ProfileOverridePath(id))
	if err != nil {
		return model.DefaultProfileOverride()
	}
	ov := model.DefaultProfileOverride()
	if err := json.Unmarshal(raw, &ov); err != nil {
		return model.DefaultProfileOverride()
	}
	return ov
}

func (s *Store) WriteOverride(id string, ov model.ProfileOverride) error {
	raw, err := json.MarshalIndent(ov, "", "  ")
	if err != nil {
		return err
	}
	return WriteAtomic(s.ProfileOverridePath(id), raw, 0o600)
}

func (s *Store) LaunchStarted() model.LaunchCheck {
	path := filepath.Join(s.dataDir, "launch.json")
	check := model.LaunchCheck{Recovery: "normal"}
	if raw, err := os.ReadFile(path); err == nil {
		var prev LaunchMarker
		if json.Unmarshal(raw, &prev) == nil && prev.InProgress {
			check.Recovery = "interrupted"
			check.Previous = prev.StartedAt
		}
	}
	raw, _ := json.Marshal(LaunchMarker{InProgress: true, StartedAt: time.Now().Unix()})
	_ = WriteAtomic(path, raw, 0o600)
	return check
}

func (s *Store) LaunchFinished() {
	path := filepath.Join(s.dataDir, "launch.json")
	raw, _ := json.Marshal(LaunchMarker{InProgress: false, StartedAt: time.Now().Unix()})
	_ = WriteAtomic(path, raw, 0o600)
}

func (s *Store) BackupZip() ([]byte, error) {
	s.mu.RLock()
	defer s.mu.RUnlock()
	var buf bytes.Buffer
	zw := zip.NewWriter(&buf)
	addFile := func(rel, abs string) error {
		data, err := os.ReadFile(abs)
		if err != nil {
			if errors.Is(err, os.ErrNotExist) {
				return nil
			}
			return err
		}
		w, err := zw.Create(rel)
		if err != nil {
			return err
		}
		_, err = w.Write(data)
		return err
	}
	if err := addFile("state.json", s.statePath()); err != nil {
		return nil, err
	}
	entries, _ := os.ReadDir(filepath.Join(s.dataDir, "profiles"))
	for _, entry := range entries {
		if entry.IsDir() {
			continue
		}
		name := entry.Name()
		if err := addFile("profiles/"+name, filepath.Join(s.dataDir, "profiles", name)); err != nil {
			return nil, err
		}
	}
	if err := zw.Close(); err != nil {
		return nil, err
	}
	return buf.Bytes(), nil
}

func (s *Store) RestoreZip(data []byte, scope string) error {
	zr, err := zip.NewReader(bytes.NewReader(data), int64(len(data)))
	if err != nil {
		return fmt.Errorf("invalid backup archive: %w", err)
	}
	var incomingState *PersistedState
	profileFiles := map[string][]byte{}
	for _, f := range zr.File {
		rc, err := f.Open()
		if err != nil {
			return err
		}
		b, err := io.ReadAll(rc)
		_ = rc.Close()
		if err != nil {
			return err
		}
		if f.Name == "state.json" {
			st := defaultState()
			if err := json.Unmarshal(b, &st); err != nil {
				return err
			}
			incomingState = &st
		} else if strings.HasPrefix(f.Name, "profiles/") {
			base := filepath.Base(f.Name)
			if base != "" && base != "." && base != ".." {
				profileFiles[base] = b
			}
		}
	}
	if incomingState == nil {
		return errors.New("backup archive missing state.json")
	}
	for name, content := range profileFiles {
		if err := WriteAtomic(filepath.Join(s.dataDir, "profiles", name), content, 0o600); err != nil {
			return err
		}
	}
	return s.Mutate(func(st *PersistedState) error {
		if scope == "profiles" {
			st.Profiles = incomingState.Profiles
			st.SelectedID = incomingState.SelectedID
			return nil
		}
		*st = *incomingState
		return nil
	})
}

func (s *Store) ClearAll() error {
	s.mu.Lock()
	defer s.mu.Unlock()
	_ = os.RemoveAll(filepath.Join(s.dataDir, "profiles"))
	_ = os.MkdirAll(filepath.Join(s.dataDir, "profiles"), 0o755)
	s.state = defaultState()
	return s.saveLocked()
}
