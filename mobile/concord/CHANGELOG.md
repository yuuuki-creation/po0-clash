# Changelog

## Unreleased

### Features

- TUN `auto-redirect` works on Linux hosts without nftables, using iptables, and accepts the TUN in OpenWrt's fw4 and
  in Docker's forward chain.
- `probe.outboundIp` can keep an earlier answer: a host sends the answer's `route` back as `reuse`, and while the
  target still takes the same route the core answers `reused` without asking the address source again, for up to 30 minutes.
- A profile can be made from a recipe: a source file, what that source may set, a script over it and a patch of
  JSON Pointer entries, with conditions and outbound references that fall back when a source lacks a node. The same
  recipe is read from a config file whose only key is `compose`, from `concord run --compose`, and from
  `config.apply`, `config.compose` and `profile.preview`. `host-effects: false` runs a profile without TUN, the
  controller, its own inbounds or any change to the device's routes, clock or DNS port.
- `config.apply` answers `digest`, the SHA-256 of the profile a host's apply saved, and `profile.preview` with
  `document: true` the whole profile a recipe makes, with the `digest` its apply would answer.

### Fixes

- A profile sent to `concord run` over the control connection moves the external controller where it says, as a
  reload on SIGHUP does; a reload asked for through the controller still leaves it where it is.
- Delay checks that finish after a network change no longer replace results measured on the new network.
- A download that fails while writing to disk closes its file before reporting the error.
- TUN `auto-redirect` starts on Linux 5.10, which refuses the nftables table owner flag.
- The Linux x86_64 release and its Tailscale library run on CPUs without AVX again, instead of stopping with
  `Illegal instruction`.

## 0.1.0

### Features

- First release. The [README](README.md) describes what Concord does, the platforms it runs on and how to download
  and verify it.
