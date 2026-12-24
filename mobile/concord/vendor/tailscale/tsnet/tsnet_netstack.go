// Copyright (c) Tailscale Inc & contributors
// SPDX-License-Identifier: BSD-3-Clause

//go:build !ts_omit_netstack

// Concord: sing-tun's types are named only where netstack is compiled, so a build without it
// does not link sing-tun.

package tsnet

import singtun "github.com/sagernet/sing-tun"

type (
	netstackHandler  = singtun.Handler
	netstackPressure = singtun.MemoryPressure
)
