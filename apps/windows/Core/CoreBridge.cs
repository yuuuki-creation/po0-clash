using System.ComponentModel;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace Po0Clash.WinUI.Core;

internal static class NativeCore
{
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    internal delegate void ChangeCallback(IntPtr ctx, IntPtr changeUtf8);

    [DllImport("po0core.dll", CallingConvention = CallingConvention.Cdecl)]
    internal static extern IntPtr po0_open([MarshalAs(UnmanagedType.LPUTF8Str)] string optionsJson, ChangeCallback? cb, IntPtr ctx);

    [DllImport("po0core.dll", CallingConvention = CallingConvention.Cdecl)]
    internal static extern IntPtr po0_call(ulong handle, [MarshalAs(UnmanagedType.LPUTF8Str)] string method, [MarshalAs(UnmanagedType.LPUTF8Str)] string paramsJson);

    [DllImport("po0core.dll", CallingConvention = CallingConvention.Cdecl)]
    internal static extern void po0_close(ulong handle);

    [DllImport("po0core.dll", CallingConvention = CallingConvention.Cdecl)]
    internal static extern void po0_free(IntPtr ptr);
}

internal sealed class Envelope<T>
{
    [JsonPropertyName("result")] public T? Result { get; set; }
    [JsonPropertyName("error")] public string? Error { get; set; }
}

internal sealed class OpenResult
{
    [JsonPropertyName("handle")] public ulong Handle { get; set; }
}

public sealed class CoreBridge : IDisposable
{
    private readonly ulong _handle;
    private readonly NativeCore.ChangeCallback _callback;
    private bool _disposed;

    public CoreBridge(CoreOptions options, Action<string> onChange)
    {
        _callback = (_, rawPtr) =>
        {
            var kind = Marshal.PtrToStringUTF8(rawPtr);
            if (!string.IsNullOrEmpty(kind)) onChange(kind);
        };
        var json = JsonSerializer.Serialize(options);
        var ptr = NativeCore.po0_open(json, _callback, IntPtr.Zero);
        if (ptr == IntPtr.Zero) throw new InvalidOperationException("po0_open returned null");
        try
        {
            var text = Marshal.PtrToStringUTF8(ptr) ?? "{}";
            var env = JsonSerializer.Deserialize<Envelope<OpenResult>>(text);
            if (!string.IsNullOrEmpty(env?.Error)) throw new InvalidOperationException(env.Error);
            _handle = env?.Result?.Handle ?? throw new InvalidOperationException("po0_open returned no handle");
        }
        finally
        {
            NativeCore.po0_free(ptr);
        }
    }

    public T Call<T>(string method, object? parameters = null)
    {
        var paramsJson = parameters is null ? "null" : JsonSerializer.Serialize(parameters);
        var ptr = NativeCore.po0_call(_handle, method, paramsJson);
        if (ptr == IntPtr.Zero) throw new InvalidOperationException($"po0_call({method}) returned null");
        try
        {
            var text = Marshal.PtrToStringUTF8(ptr) ?? "{}";
            var env = JsonSerializer.Deserialize<Envelope<T>>(text);
            if (!string.IsNullOrEmpty(env?.Error)) throw new InvalidOperationException(env.Error);
            return env is not null && env.Result is not null
                ? env.Result
                : throw new InvalidOperationException($"empty result for {method}");
        }
        finally
        {
            NativeCore.po0_free(ptr);
        }
    }

    public void CallVoid(string method, object? parameters = null) => Call<bool>(method, parameters);

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;
        NativeCore.po0_close(_handle);
    }
}

public sealed class AppState : INotifyPropertyChanged
{
    private CoreBridge? _bridge;
    private Timer? _pollTimer;

    public event PropertyChangedEventHandler? PropertyChanged;
    public event Action? StateRefreshed;

    public CoreStatus Status { get; private set; } = new();
    public Traffic Traffic { get; private set; } = new();
    public ExitIp? ExitIp { get; private set; }
    public List<Profile> Profiles { get; private set; } = [];
    public List<ProxyGroup> Groups { get; private set; } = [];
    public WhitelistState Whitelist { get; private set; } = new();
    public ConnectionsSnapshot Connections { get; private set; } = new();
    public List<RuleItem> Rules { get; private set; } = [];
    public List<LogEntry> Logs { get; private set; } = [];
    public List<GeoFile> GeoFiles { get; private set; } = [];
    public List<ScriptItem> Scripts { get; private set; } = [];
    public EngineOptions EngineOptions { get; private set; } = new();
    public AppSettings AppSettings { get; private set; } = new();
    public string? ErrorMessage { get; private set; }

    public Profile? SelectedProfile => Profiles.FirstOrDefault(p => p.Selected) ?? Profiles.FirstOrDefault();

    public async Task InitializeAsync()
    {
        try
        {
            var dataDir = Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                "po0-clash",
                "core");
            Directory.CreateDirectory(dataDir);
            var mihomoPath = Path.Combine(AppContext.BaseDirectory, "mihomo.exe");
            var opts = new CoreOptions(dataDir, File.Exists(mihomoPath) ? mihomoPath : null, "8.9.0");
            _bridge = await Task.Run(() => new CoreBridge(opts, OnCoreChange));
            await RefreshAllAsync();
            _pollTimer = new Timer(_ => _ = PollTickAsync(), null, TimeSpan.FromSeconds(1), TimeSpan.FromSeconds(1));
        }
        catch (Exception ex)
        {
            ErrorMessage = ex.Message;
            NotifyAll();
        }
    }

    public void Shutdown()
    {
        _pollTimer?.Dispose();
        _bridge?.Dispose();
        _bridge = null;
    }

    private void OnCoreChange(string kind) => _ = RefreshAllAsync();

    private async Task PollTickAsync()
    {
        if (_bridge is null || !Status.Engine.IsRunning) return;
        try
        {
            Traffic = await Task.Run(() => _bridge.Call<Traffic>("traffic"));
            Connections = await Task.Run(() => _bridge.Call<ConnectionsSnapshot>("connections"));
            Logs = await Task.Run(() => _bridge.Call<List<LogEntry>>("logs"));
            NotifyAll();
        }
        catch { }
    }

    public async Task RefreshAllAsync()
    {
        if (_bridge is null) return;
        await Task.Run(() =>
        {
            Status = _bridge.Call<CoreStatus>("status");
            Profiles = _bridge.Call<List<Profile>>("profiles");
            Whitelist = _bridge.Call<WhitelistState>("whitelist");
            EngineOptions = _bridge.Call<EngineOptions>("engineOptions");
            AppSettings = _bridge.Call<AppSettings>("appSettings");
            GeoFiles = _bridge.Call<List<GeoFile>>("geoFiles");
            Scripts = _bridge.Call<List<ScriptItem>>("scripts");
            if (Status.Engine.IsRunning)
            {
                Groups = _bridge.Call<List<ProxyGroup>>("groups");
                Rules = _bridge.Call<List<RuleItem>>("rules");
                Connections = _bridge.Call<ConnectionsSnapshot>("connections");
                Logs = _bridge.Call<List<LogEntry>>("logs");
                try { ExitIp = _bridge.Call<ExitIp>("exitIp"); } catch { }
            }
            else
            {
                Groups = [];
            }
        });
        NotifyAll();
    }

    public async Task RunAsync(Action<CoreBridge> work)
    {
        if (_bridge is null) return;
        try
        {
            ErrorMessage = null;
            await Task.Run(() => work(_bridge));
            await RefreshAllAsync();
        }
        catch (Exception ex)
        {
            ErrorMessage = ex.Message;
            NotifyAll();
        }
    }

    public async Task<T?> QueryAsync<T>(Func<CoreBridge, T> work)
    {
        if (_bridge is null) return default;
        return await Task.Run(() => work(_bridge));
    }

    private void NotifyAll([CallerMemberName] string? prop = null)
    {
        PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(prop ?? string.Empty));
        StateRefreshed?.Invoke();
    }
}
