using System.Text.Json.Serialization;

namespace Po0Clash.WinUI.Core;

public sealed record CoreOptions(
    [property: JsonPropertyName("dataDir")] string DataDir,
    [property: JsonPropertyName("mihomoPath")] string? MihomoPath,
    [property: JsonPropertyName("appVersion")] string AppVersion);

public sealed class EngineState
{
    [JsonPropertyName("state")] public string State { get; set; } = "stopped";
    [JsonPropertyName("message")] public string? Message { get; set; }
    public bool IsOn => State is "running" or "starting";
    public bool IsRunning => State == "running";
}

public sealed class CoreStatus
{
    [JsonPropertyName("engine")] public EngineState Engine { get; set; } = new();
    [JsonPropertyName("mode")] public string Mode { get; set; } = "rule";
    [JsonPropertyName("routeMode")] public string RouteMode { get; set; } = "systemProxy";
    [JsonPropertyName("profileId")] public string? ProfileId { get; set; }
    [JsonPropertyName("currentNode")] public string? CurrentNode { get; set; }
    [JsonPropertyName("controller")] public string? Controller { get; set; }
    [JsonPropertyName("coreVersion")] public string? CoreVersion { get; set; }
}

public sealed class Traffic
{
    [JsonPropertyName("up")] public ulong Up { get; set; }
    [JsonPropertyName("down")] public ulong Down { get; set; }
}

public sealed class ExitIp
{
    [JsonPropertyName("ip")] public string Ip { get; set; } = "";
    [JsonPropertyName("country")] public string? Country { get; set; }
}

public sealed class Usage
{
    [JsonPropertyName("upload")] public ulong Upload { get; set; }
    [JsonPropertyName("download")] public ulong Download { get; set; }
    [JsonPropertyName("total")] public ulong Total { get; set; }
    [JsonPropertyName("expire")] public long? Expire { get; set; }
    public ulong Used => Upload + Download;
    public double Ratio => Total == 0 ? 0 : Math.Min(1.0, (double)Used / Total);
}

public sealed class Profile
{
    [JsonPropertyName("id")] public string Id { get; set; } = "";
    [JsonPropertyName("name")] public string Name { get; set; } = "";
    [JsonPropertyName("kind")] public string Kind { get; set; } = "subscription";
    [JsonPropertyName("url")] public string? Url { get; set; }
    [JsonPropertyName("updatedAt")] public long? UpdatedAt { get; set; }
    [JsonPropertyName("usage")] public Usage? Usage { get; set; }
    [JsonPropertyName("selected")] public bool Selected { get; set; }
    [JsonPropertyName("autoUpdate")] public bool AutoUpdate { get; set; }
    [JsonPropertyName("updateHours")] public uint UpdateHours { get; set; }
    [JsonPropertyName("updateViaProxy")] public bool UpdateViaProxy { get; set; }
}

public sealed class ProxyNode
{
    [JsonPropertyName("name")] public string Name { get; set; } = "";
    [JsonPropertyName("kind")] public string Kind { get; set; } = "";
    [JsonPropertyName("delay")] public uint? Delay { get; set; }
}

public sealed class ProxyGroup
{
    [JsonPropertyName("name")] public string Name { get; set; } = "";
    [JsonPropertyName("kind")] public string Kind { get; set; } = "";
    [JsonPropertyName("selectable")] public bool Selectable { get; set; }
    [JsonPropertyName("now")] public string? Now { get; set; }
    [JsonPropertyName("nodes")] public List<ProxyNode> Nodes { get; set; } = [];
}

public sealed class WhitelistResult
{
    [JsonPropertyName("outcome")] public string Outcome { get; set; } = "";
    [JsonPropertyName("ip")] public string? Ip { get; set; }
    [JsonPropertyName("message")] public string? Message { get; set; }
    [JsonPropertyName("at")] public long At { get; set; }
}

public sealed class WhitelistEntry
{
    [JsonPropertyName("id")] public string Id { get; set; } = "";
    [JsonPropertyName("kind")] public string Kind { get; set; } = "po0";
    [JsonPropertyName("name")] public string Name { get; set; } = "";
    [JsonPropertyName("label")] public string Label { get; set; } = "";
    [JsonPropertyName("enabled")] public bool Enabled { get; set; } = true;
    [JsonPropertyName("slot")] public byte? Slot { get; set; }
    [JsonPropertyName("intervalSecs")] public uint IntervalSecs { get; set; } = 5;
    [JsonPropertyName("result")] public WhitelistResult? Result { get; set; }
}

public sealed class WhitelistState
{
    [JsonPropertyName("enabled")] public bool Enabled { get; set; }
    [JsonPropertyName("directIp")] public string? DirectIp { get; set; }
    [JsonPropertyName("entries")] public List<WhitelistEntry> Entries { get; set; } = [];
}

public sealed class ConnectionItem
{
    [JsonPropertyName("id")] public string Id { get; set; } = "";
    [JsonPropertyName("network")] public string Network { get; set; } = "";
    [JsonPropertyName("host")] public string Host { get; set; } = "";
    [JsonPropertyName("source")] public string Source { get; set; } = "";
    [JsonPropertyName("process")] public string? Process { get; set; }
    [JsonPropertyName("processPath")] public string? ProcessPath { get; set; }
    [JsonPropertyName("rule")] public string Rule { get; set; } = "";
    [JsonPropertyName("rulePayload")] public string RulePayload { get; set; } = "";
    [JsonPropertyName("chains")] public List<string> Chains { get; set; } = [];
    [JsonPropertyName("upload")] public ulong Upload { get; set; }
    [JsonPropertyName("download")] public ulong Download { get; set; }
    public ulong TotalBytes => Upload + Download;
}

public sealed class ConnectionsSnapshot
{
    [JsonPropertyName("uploadTotal")] public ulong UploadTotal { get; set; }
    [JsonPropertyName("downloadTotal")] public ulong DownloadTotal { get; set; }
    [JsonPropertyName("items")] public List<ConnectionItem> Items { get; set; } = [];
}

public sealed class RuleItem
{
    [JsonPropertyName("type")] public string Type { get; set; } = "";
    [JsonPropertyName("payload")] public string Payload { get; set; } = "";
    [JsonPropertyName("proxy")] public string Proxy { get; set; } = "";
}

public sealed class RuleMatchResult
{
    [JsonPropertyName("host")] public string Host { get; set; } = "";
    [JsonPropertyName("ruleType")] public string RuleType { get; set; } = "";
    [JsonPropertyName("rulePayload")] public string RulePayload { get; set; } = "";
    [JsonPropertyName("proxy")] public string Proxy { get; set; } = "";
    [JsonPropertyName("chains")] public List<string> Chains { get; set; } = [];
}

public sealed class LogEntry
{
    [JsonPropertyName("type")] public string Type { get; set; } = "info";
    [JsonPropertyName("payload")] public string Payload { get; set; } = "";
    [JsonPropertyName("at")] public long At { get; set; }
}

public sealed class GeoFile
{
    [JsonPropertyName("name")] public string Name { get; set; } = "";
    [JsonPropertyName("size")] public ulong? Size { get; set; }
}

public sealed class ScriptItem
{
    [JsonPropertyName("id")] public string Id { get; set; } = "";
    [JsonPropertyName("name")] public string Name { get; set; } = "";
    [JsonPropertyName("content")] public string Content { get; set; } = "";
}

public sealed class DNSOptions
{
    [JsonPropertyName("enable")] public bool Enable { get; set; } = true;
    [JsonPropertyName("enhancedMode")] public string EnhancedMode { get; set; } = "fakeIp";
    [JsonPropertyName("defaultNameserver")] public List<string> DefaultNameserver { get; set; } = [];
    [JsonPropertyName("fallback")] public List<string> Fallback { get; set; } = [];
}

public sealed class EngineOptions
{
    [JsonPropertyName("mixedPort")] public ushort MixedPort { get; set; } = 7894;
    [JsonPropertyName("allowLan")] public bool AllowLan { get; set; }
    [JsonPropertyName("unifiedDelay")] public bool UnifiedDelay { get; set; } = true;
    [JsonPropertyName("tcpConcurrent")] public bool TcpConcurrent { get; set; } = true;
    [JsonPropertyName("ipv6")] public bool Ipv6 { get; set; }
    [JsonPropertyName("tunStack")] public string TunStack { get; set; } = "mixed";
    [JsonPropertyName("tunMtu")] public uint TunMtu { get; set; } = 9000;
    [JsonPropertyName("tunStrictRoute")] public bool TunStrictRoute { get; set; } = true;
    [JsonPropertyName("tunExcludePo0")] public bool TunExcludePo0 { get; set; } = true;
    [JsonPropertyName("overrideDns")] public bool OverrideDns { get; set; }
    [JsonPropertyName("dns")] public DNSOptions Dns { get; set; } = new();
    [JsonPropertyName("addedRules")] public List<string> AddedRules { get; set; } = [];
    [JsonPropertyName("bypassDomains")] public List<string> BypassDomains { get; set; } = [];
}

public sealed class AppSettings
{
    [JsonPropertyName("themeMode")] public string ThemeMode { get; set; } = "system";
    [JsonPropertyName("language")] public string Language { get; set; } = "system";
    [JsonPropertyName("autoCheckUpdate")] public bool AutoCheckUpdate { get; set; } = true;
    [JsonPropertyName("launchAtLogin")] public bool LaunchAtLogin { get; set; }
}

public static class FormatUtil
{
    public static string Bytes(ulong value)
    {
        string[] units = ["B", "KB", "MB", "GB", "TB"];
        double size = value;
        int idx = 0;
        while (size >= 1024 && idx < units.Length - 1)
        {
            size /= 1024;
            idx++;
        }
        return idx == 0 || size >= 100 ? $"{size:0} {units[idx]}" : $"{size:0.0} {units[idx]}";
    }

    public static string Rate(ulong value) => Bytes(value) + "/s";
    public static string Delay(uint? delay) => delay is null ? "—" : delay == 0 ? "超时" : $"{delay} ms";
}
