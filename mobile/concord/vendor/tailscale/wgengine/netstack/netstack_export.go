// Concord: netstack can be left out.
//
//go:build !ts_omit_netstack

package netstack

import tun "github.com/sagernet/sing-tun"

func (ns *Impl) ExportIPStack() *tun.Go {
	return ns.ipstack
}
