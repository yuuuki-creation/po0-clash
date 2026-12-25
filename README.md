# po0-clash

**English** | [简体中文](README_zh_CN.md)

**The only official po0-clash repository is [github.com/yuuuki-creation/po0-clash](https://github.com/yuuuki-creation/po0-clash).** All forks are unofficial. For official downloads, use this repository’s [Releases page](https://github.com/yuuuki-creation/po0-clash/releases/latest).

po0-clash is a proxy client for Windows, macOS, and Android. When you switch networks, it can automatically add your new public IP address to the po0 or GGY whitelist. You can install it alongside [FlClash](https://github.com/chen08209/FlClash).

## Download

Choose the file that matches your device by checking the filename suffix.

| Platform | Filename suffix | Installation |
| --- | --- | --- |
| Windows 10 or 11, x64 | `windows-amd64-setup.exe` | Run the installer. For a portable copy, extract `windows-amd64-portable.zip`. |
| macOS 12 or later | `macos-arm64.dmg` for Apple silicon, `macos-amd64.dmg` for Intel | Open the disk image and drag po0-clash to Applications. |
| Android | `android-arm64.apk` for most phones and tablets | For 32-bit ARM, install `android-armv7.apk`. For x86-64, install `android-amd64.apk`. |

The release notes include installation commands for Windows and macOS. To verify a download, compare its SHA-256 checksum with the entry in `SHA256SUMS`.

## Screenshots

### Windows

<p align="center">
  <img src="docs/features/images/v9/en/windows-dashboard.png" alt="po0-clash Windows Dashboard" width="94%">
</p>

### Android

<p align="center">
  <img src="docs/features/images/v9/en/android-dashboard.png" alt="po0-clash Android Dashboard" width="29%">
  <img src="docs/features/images/v9/en/android-whitelist.png" alt="po0-clash Android Whitelist" width="29%">
  <img src="docs/features/images/v9/en/android-tools.png" alt="po0-clash Android Tools" width="29%">
</p>

## Get started

1. Open **Profiles**, select **Import from link**, and paste a subscription URL or node share link.
2. If your provider requires whitelisting, open **Whitelist**, add a po0 token or GGY whitelist link, and enable **Auto-whitelist**. For GGY, add a **Traffic query link** to see your remaining data.
3. Select a proxy and connect. To avoid routing conflicts, let only one client manage the system proxy, TUN, or VPN at a time.

Hide subscription URLs, tokens, and account links before sharing screenshots or logs.

## Upgrading

- **Official v5 through v8 builds** can be upgraded in place. Keep your user data if the Windows uninstaller prompts you. Check subscriptions and whitelist entries before removing old files.
- **Android v9.0.0** uses a separate `.dev` package. The regular app cannot read its private data. Export a backup in v9.0.0 and restore subscriptions in the new app. The v9.0.0 backup excludes whitelist credentials. Retrieve the original tokens or links from your provider and verify the new app before uninstalling v9.0.0.
- **Legacy FlClash-po0 builds** (`v0.8.98-po0.N`) use the FlClash app ID. Install po0-clash separately, import your backup and whitelist credentials, and verify them before uninstalling the old app.

## Development and credits

The [v9 release workflow](.github/workflows/release-v9.yaml) builds all three platforms from [mobile/](mobile/), which contains the Flutter client and [Concord core](mobile/concord/). See the [project documentation](docs/README.md) for design decisions and earlier architectures.

Thanks to [FlClash](https://github.com/chen08209/FlClash) for the upstream client, [mihomo](https://github.com/MetaCubeX/mihomo) for the proxy engine, [po0fw](https://github.com/w0ven/po0fw) for the whitelist logic, and [Clash Verge Rev](https://github.com/clash-verge-rev/clash-verge-rev) for the earlier desktop design.

Licensed under [GPL-3.0](LICENSE).
