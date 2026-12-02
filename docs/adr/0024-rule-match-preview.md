# 0024. 规则匹配走 mihomo 自己的匹配

- 状态：已采纳
- 日期：2026-12-02

## 背景

mihomo 没有接口回答「这个域名或 IP 会命中哪条规则」。匹配在 `tunnel.match` 和 `resolveMetadata` 里，调用方进不去。规则集和 GEOIP 以 mihomo 当次加载的规则为准，所以查询必须走这条路径。

## 决定

`PreviewMatch` 组一份 `Metadata`。网络默认 TCP，端口 443，类型 `INNER`。然后调用 `preHandleMetadata` 和 `resolveMetadata`。出口链用 `Unwrap` 展开，叶子在前，规则选中的组在后，顺序与连接列表相同。`Unwrap` 的 `touch` 为 false，查询不改变组里选中的节点。

`GET /rules/match` 接受 `name`，以及可选的 `ip` 和 `network`。`name` 可以是域名、IP 或 URL。响应字段是 camelCase，另外有 `matchFallback` 和 `raw`。模式为 `rule`，且命中的是 `Match` 或没有任何规则命中时，`matchFallback` 为 true。

补丁文件是 `mihomo/patches/0001-rules-match-preview.patch`。Windows 的 `build-mihomo.sh`、macOS 的 `bundle.sh`、Android 的 `mihomo/android/build.sh` 和 `native-core` 工作流在编译前运行 `mihomo/patches/apply.sh`。工作区已经包含这些改动时，脚本跳过。Android 的 `go.mod` 已有 `replace github.com/metacubex/mihomo => ../upstream`，模块路径不用改。

`Core::match_rule` 从输入取出主机。引擎没有运行时返回 `Engine` 错误。然后请求 `/rules/match`。输入是域名时，再请求 `/dns/query` 的 A 和 AAAA，供界面显示。答案里的地址落在应用 DNS 设置里的 `fake-ip-range` 中时标为 fake-ip。DNS 失败不改变规则结果。

桌面端规则页提供规则匹配，并能滚到命中的那一行。Android 工具页增加一行，打开同样的查询。

## 后果

查询使用端口 443，类型是 `INNER`，因此不查找进程。端口、入站和进程规则看不到真实客户端。

Rematch 仍可能调用 `DialContext`。mihomo 用这次调用改写 metadata，不连接目标地址。

命中会增加该规则的命中计数，因为走的是原来的 `Match`。

Android 要重新编译 `libmihomo.so`，并重新生成 UniFFI 绑定，界面才能调用 `RuleMatch`。`go.mod` 不用改。
