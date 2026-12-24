// Copyright (c) Tailscale Inc & contributors
// SPDX-License-Identifier: BSD-3-Clause

//go:build ts_omit_netstack

// Concord: see tsnet_netstack.go.

package tsnet

type (
	netstackHandler  = any
	netstackPressure = struct{}
)
