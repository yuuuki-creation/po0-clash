using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Po0Clash.WinUI.Core;

namespace Po0Clash.WinUI.Pages;

public sealed class SettingsPage : Page
{
    private readonly StackPanel _root = new() { Spacing = 8, MaxWidth = 820 };

    public SettingsPage()
    {
        Content = new ScrollViewer { Padding = new Thickness(28, 20, 28, 28), Content = _root };
        Loaded += (_, _) =>
        {
            App.State.StateRefreshed += OnRefreshed;
            Rebuild();
        };
        Unloaded += (_, _) => App.State.StateRefreshed -= OnRefreshed;
    }

    private void OnRefreshed() => DispatcherQueue.TryEnqueue(Rebuild);

    private void Rebuild()
    {
        _root.Children.Clear();
        _root.Children.Add(new TextBlock { Text = "设置", FontSize = 22, FontWeight = Microsoft.UI.Text.FontWeights.SemiBold, Margin = new Thickness(0, 0, 0, 8) });

        var opts = App.State.EngineOptions;
        var st = App.State.Status;

        _root.Children.Add(new TextBlock { Text = "网络与内核", Style = (Style)Application.Current.Resources["SectionTitleStyle"] });
        _root.Children.Add(ToggleRow("虚拟网卡 (TUN)", st.RouteMode == "tun", on =>
            _ = App.State.RunAsync(c => c.CallVoid("setRouteMode", new { routeMode = on ? "tun" : "systemProxy" }))));
        _root.Children.Add(ToggleRow("允许局域网连接", opts.AllowLan, on =>
        {
            opts.AllowLan = on;
            _ = App.State.RunAsync(c => c.CallVoid("setEngineOptions", opts));
        }));
        _root.Children.Add(ToggleRow("统一延迟测试", opts.UnifiedDelay, on =>
        {
            opts.UnifiedDelay = on;
            _ = App.State.RunAsync(c => c.CallVoid("setEngineOptions", opts));
        }));
        _root.Children.Add(ToggleRow("TCP 并发连接", opts.TcpConcurrent, on =>
        {
            opts.TcpConcurrent = on;
            _ = App.State.RunAsync(c => c.CallVoid("setEngineOptions", opts));
        }));
        _root.Children.Add(ToggleRow("覆写订阅 DNS", opts.OverrideDns, on =>
        {
            opts.OverrideDns = on;
            _ = App.State.RunAsync(c => c.CallVoid("setEngineOptions", opts));
        }));
        _root.Children.Add(ValueRow("混合监听端口", opts.MixedPort.ToString()));
        _root.Children.Add(ValueRow("控制通道", st.Controller ?? "127.0.0.1"));

        _root.Children.Add(new TextBlock { Text = "资源与常规", Style = (Style)Application.Current.Resources["SectionTitleStyle"] });
        var geoRow = new Grid();
        geoRow.Children.Add(new TextBlock { Text = "地理数据库 (GeoIP / GeoSite / MMDB)", VerticalAlignment = VerticalAlignment.Center });
        var updGeo = new Button { Content = "更新数据库", HorizontalAlignment = HorizontalAlignment.Right };
        updGeo.Click += (_, _) => _ = App.State.RunAsync(c => c.CallVoid("updateGeo"));
        geoRow.Children.Add(updGeo);
        _root.Children.Add(new Border { Style = (Style)Application.Current.Resources["CardBorderStyle"], Child = geoRow });

        _root.Children.Add(ValueRow("内核版本", st.CoreVersion ?? "未启动"));
        _root.Children.Add(ValueRow("核心实现", "GoCore (po0core.dll) + WinUI 3"));
    }

    private static Border ToggleRow(string label, bool value, Action<bool> onChanged)
    {
        var row = new Grid();
        row.Children.Add(new TextBlock { Text = label, VerticalAlignment = VerticalAlignment.Center });
        var sw = new ToggleSwitch { IsOn = value, HorizontalAlignment = HorizontalAlignment.Right, MinWidth = 0 };
        sw.Toggled += (_, _) => onChanged(sw.IsOn);
        row.Children.Add(sw);
        return new Border { Style = (Style)Application.Current.Resources["CardBorderStyle"], Child = row };
    }

    private static Border ValueRow(string label, string value)
    {
        var row = new Grid();
        row.Children.Add(new TextBlock { Text = label, VerticalAlignment = VerticalAlignment.Center });
        row.Children.Add(new TextBlock
        {
            Text = value,
            HorizontalAlignment = HorizontalAlignment.Right,
            Foreground = (Microsoft.UI.Xaml.Media.Brush)Application.Current.Resources["TextFillColorSecondaryBrush"]
        });
        return new Border { Style = (Style)Application.Current.Resources["CardBorderStyle"], Child = row };
    }
}
