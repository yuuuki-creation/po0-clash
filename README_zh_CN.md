# po0-clash

[English](README.md) | **简体中文**

**po0-clash 唯一的官方仓库是 [github.com/yuuuki-creation/po0-clash](https://github.com/yuuuki-creation/po0-clash)。** 其他人创建的派生仓库（fork）均为非官方仓库。请从本仓库的[发布页](https://github.com/yuuuki-creation/po0-clash/releases/latest)下载官方安装包。

po0-clash 是一款适用于 Windows、macOS 和 Android 的代理客户端。切换网络后，它可以自动将当前公网 IP 加入 po0 或 GGY 白名单。你可以同时安装 po0-clash 和 [FlClash](https://github.com/chen08209/FlClash)。

## 下载安装

按设备和文件名后缀选择安装包。

| 平台 | 文件名后缀 | 安装方法 |
| --- | --- | --- |
| Windows 10 或 11，x64 | `windows-amd64-setup.exe` | 双击运行安装程序。需要便携版时，下载并解压 `windows-amd64-portable.zip`。 |
| macOS 12 及以上 | Apple 芯片选 `macos-arm64.dmg`，Intel 芯片选 `macos-amd64.dmg` | 打开磁盘映像，将 po0-clash 拖入「应用程序」。 |
| Android | 大多数手机和平板选 `android-arm64.apk` | 32 位 ARM 设备安装 `android-armv7.apk`，x86-64 设备安装 `android-amd64.apk`。 |

发布说明提供 Windows 和 macOS 的命令行安装方式。如需校验下载文件，请将文件的 SHA-256 值与 `SHA256SUMS` 中的记录比对。

## 界面预览

### Windows

<p align="center">
  <img src="docs/features/images/v9/zh/windows-dashboard.png" alt="po0-clash Windows 仪表盘" width="94%">
</p>

### Android

<p align="center">
  <img src="docs/features/images/v9/zh/android-dashboard.png" alt="po0-clash Android 仪表盘" width="29%">
  <img src="docs/features/images/v9/zh/android-whitelist.png" alt="po0-clash Android 加白" width="29%">
  <img src="docs/features/images/v9/zh/android-tools.png" alt="po0-clash Android 工具" width="29%">
</p>

## 快速上手

1. 打开「配置」，选择「从链接导入」，粘贴订阅地址或节点分享链接。
2. 如果服务商要求加白，打开「加白」，添加 po0 令牌或 GGY 加白链接，开启「自动加白」。GGY 用户还可以填写「流量查询链接」，查看剩余流量。
3. 选择节点并连接。为避免路由冲突，同一时间只让一个客户端管理系统代理、TUN 或 VPN。

分享截图或日志前，请遮盖订阅地址、令牌和账号链接。

## 升级与迁移

- **v5 到 v8 正式版**请保留应用数据，直接覆盖安装。Windows 卸载旧客户端时，请保留配置。升级后先核对订阅和加白，再清理旧版文件。
- **Android v9.0.0** 使用独立的 `.dev` 包名。正式版无法读取它的私有数据。请先在旧版导出备份，在新版恢复订阅。v9.0.0 的备份不含加白凭据，请从原服务重新获取令牌或链接，确认新版可用后再卸载旧版。
- **早期 FlClash-po0 版本**（`v0.8.98-po0.N`）使用 FlClash 的应用 ID。请单独安装 po0-clash，导入备份和加白凭据，确认可用后再卸载旧版。

## 开发与致谢

[v9 发布流程](.github/workflows/release-v9.yaml) 从 [mobile/](mobile/) 构建三个平台的安装包。该目录包含 Flutter 客户端和 [Concord 核心](mobile/concord/)。设计决策与早期架构见[项目文档](docs/README.md)。

感谢 [FlClash](https://github.com/chen08209/FlClash) 提供上游客户端、[mihomo](https://github.com/MetaCubeX/mihomo) 提供代理核心、[po0fw](https://github.com/w0ven/po0fw) 提供加白逻辑。早期桌面界面参考了 [Clash Verge Rev](https://github.com/clash-verge-rev/clash-verge-rev)。

本项目采用 [GPL-3.0](LICENSE) 许可。
