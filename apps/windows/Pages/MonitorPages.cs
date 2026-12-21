using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Po0Clash.WinUI.Core;

namespace Po0Clash.WinUI.Pages;

public sealed class ConnectionsPage : Page
{
    private readonly ListView _list = new();
    private readonly TextBox _search = new() { Width = 200, PlaceholderText = "过滤主机或进程" };

    public ConnectionsPage()
    {
        var root = new Grid { Padding = new Thickness(28, 20, 28, 28), RowSpacing = 12 };
        root.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        root.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });

        var header = new Grid();
        header.Children.Add(new TextBlock { Text = "活跃连接", FontSize = 22, FontWeight = Microsoft.UI.Text.FontWeights.SemiBold, VerticalAlignment = VerticalAlignment.Center });
        var tools = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, HorizontalAlignment = HorizontalAlignment.Right };
        _search.TextChanged += (_, _) => Rebuild();
        var closeAll = new Button { Content = "断开全部" };
        closeAll.Click += (_, _) => _ = App.State.RunAsync(c => c.CallVoid("closeAllConnections"));
        tools.Children.Add(_search);
        tools.Children.Add(closeAll);
        header.Children.Add(tools);
        Grid.SetRow(header, 0);
        root.Children.Add(header);

        var card = new Border { Style = (Style)Application.Current.Resources["CardBorderStyle"], Padding = new Thickness(0), Child = _list };
        Grid.SetRow(card, 1);
        root.Children.Add(card);
        Content = root;

        Loaded += (_, _) => { App.State.StateRefreshed += OnRefreshed; Rebuild(); };
        Unloaded += (_, _) => App.State.StateRefreshed -= OnRefreshed;
    }

    private void OnRefreshed() => DispatcherQueue.TryEnqueue(Rebuild);

    private void Rebuild()
    {
        var q = _search.Text?.Trim() ?? "";
        _list.Items.Clear();
        foreach (var c in App.State.Connections.Items)
        {
            if (!string.IsNullOrEmpty(q) &&
                !c.Host.Contains(q, StringComparison.OrdinalIgnoreCase) &&
                !(c.Process ?? "").Contains(q, StringComparison.OrdinalIgnoreCase))
            {
                continue;
            }
            var row = new Grid { Padding = new Thickness(4, 6, 4, 6) };
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(2, GridUnitType.Star) });
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(110) });
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(130) });
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(90) });
            row.Children.Add(new TextBlock { Text = c.Host, TextTrimming = TextTrimming.CharacterEllipsis });
            var p = new TextBlock { Text = c.Process ?? "—", Foreground = (Microsoft.UI.Xaml.Media.Brush)Application.Current.Resources["TextFillColorSecondaryBrush"] };
            Grid.SetColumn(p, 1); row.Children.Add(p);
            var ch = new TextBlock { Text = c.Chains.FirstOrDefault() ?? "—", Foreground = (Microsoft.UI.Xaml.Media.Brush)Application.Current.Resources["TextFillColorSecondaryBrush"] };
            Grid.SetColumn(ch, 2); row.Children.Add(ch);
            var tr = new TextBlock { Text = FormatUtil.Bytes(c.TotalBytes), Foreground = (Microsoft.UI.Xaml.Media.Brush)Application.Current.Resources["TextFillColorSecondaryBrush"] };
            Grid.SetColumn(tr, 3); row.Children.Add(tr);
            _list.Items.Add(row);
        }
    }
}

public sealed class RulesPage : Page
{
    private readonly ListView _list = new();
    private readonly TextBox _search = new() { Width = 200, PlaceholderText = "搜索规则" };

    public RulesPage()
    {
        var root = new Grid { Padding = new Thickness(28, 20, 28, 28), RowSpacing = 12 };
        root.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        root.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });

        var header = new Grid();
        header.Children.Add(new TextBlock { Text = "分流规则", FontSize = 22, FontWeight = Microsoft.UI.Text.FontWeights.SemiBold, VerticalAlignment = VerticalAlignment.Center });
        var tools = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, HorizontalAlignment = HorizontalAlignment.Right };
        _search.TextChanged += (_, _) => Rebuild();
        var matchBtn = new Button { Content = "规则匹配测试" };
        matchBtn.Click += async (_, _) => await ShowMatchDialogAsync();
        tools.Children.Add(_search);
        tools.Children.Add(matchBtn);
        header.Children.Add(tools);
        Grid.SetRow(header, 0);
        root.Children.Add(header);

        var card = new Border { Style = (Style)Application.Current.Resources["CardBorderStyle"], Padding = new Thickness(0), Child = _list };
        Grid.SetRow(card, 1);
        root.Children.Add(card);
        Content = root;

        Loaded += (_, _) => { App.State.StateRefreshed += OnRefreshed; Rebuild(); };
        Unloaded += (_, _) => App.State.StateRefreshed -= OnRefreshed;
    }

    private void OnRefreshed() => DispatcherQueue.TryEnqueue(Rebuild);

    private void Rebuild()
    {
        var q = _search.Text?.Trim() ?? "";
        _list.Items.Clear();
        foreach (var r in App.State.Rules)
        {
            if (!string.IsNullOrEmpty(q) &&
                !r.Payload.Contains(q, StringComparison.OrdinalIgnoreCase) &&
                !r.Type.Contains(q, StringComparison.OrdinalIgnoreCase) &&
                !r.Proxy.Contains(q, StringComparison.OrdinalIgnoreCase))
            {
                continue;
            }
            var row = new Grid { Padding = new Thickness(4, 6, 4, 6) };
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(2, GridUnitType.Star) });
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(140) });
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(130) });
            row.Children.Add(new TextBlock { Text = string.IsNullOrEmpty(r.Payload) ? "其余全部流量" : r.Payload });
            var t = new TextBlock { Text = r.Type, Foreground = (Microsoft.UI.Xaml.Media.Brush)Application.Current.Resources["TextFillColorSecondaryBrush"] };
            Grid.SetColumn(t, 1); row.Children.Add(t);
            var p = new TextBlock { Text = r.Proxy, Foreground = (Microsoft.UI.Xaml.Media.Brush)Application.Current.Resources["TextFillColorSecondaryBrush"] };
            Grid.SetColumn(p, 2); row.Children.Add(p);
            _list.Items.Add(row);
        }
    }

    private async Task ShowMatchDialogAsync()
    {
        var inputBox = new TextBox { Header = "目标域名或 IP", PlaceholderText = "api.anthropic.com" };
        var resultText = new TextBlock { Text = "", TextWrapping = TextWrapping.Wrap };
        var testBtn = new Button { Content = "测试", Style = (Style)Application.Current.Resources["AccentButtonStyle"] };
        testBtn.Click += async (_, _) =>
        {
            var host = inputBox.Text.Trim();
            if (string.IsNullOrEmpty(host)) return;
            var res = await App.State.QueryAsync(c => c.Call<RuleMatchResult>("matchRule", new { input = host }));
            if (res is not null)
            {
                resultText.Text = $"命中规则：{res.RuleType} {res.RulePayload}\n最终出站：{string.Join(" → ", res.Chains)}";
            }
        };
        var panel = new StackPanel { Spacing = 10 };
        panel.Children.Add(inputBox);
        panel.Children.Add(testBtn);
        panel.Children.Add(resultText);
        var dlg = new ContentDialog { Title = "规则匹配测试", Content = panel, CloseButtonText = "关闭", XamlRoot = XamlRoot };
        await dlg.ShowAsync();
    }
}

public sealed class LogsPage : Page
{
    private readonly ListView _list = new();
    private readonly TextBox _search = new() { Width = 200, PlaceholderText = "过滤日志" };

    public LogsPage()
    {
        var root = new Grid { Padding = new Thickness(28, 20, 28, 28), RowSpacing = 12 };
        root.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        root.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });

        var header = new Grid();
        header.Children.Add(new TextBlock { Text = "运行日志", FontSize = 22, FontWeight = Microsoft.UI.Text.FontWeights.SemiBold, VerticalAlignment = VerticalAlignment.Center });
        var tools = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, HorizontalAlignment = HorizontalAlignment.Right };
        _search.TextChanged += (_, _) => Rebuild();
        var clearBtn = new Button { Content = "清空" };
        clearBtn.Click += (_, _) => _ = App.State.RunAsync(c => c.CallVoid("clearLogs"));
        tools.Children.Add(_search);
        tools.Children.Add(clearBtn);
        header.Children.Add(tools);
        Grid.SetRow(header, 0);
        root.Children.Add(header);

        var card = new Border { Style = (Style)Application.Current.Resources["CardBorderStyle"], Padding = new Thickness(0), Child = _list };
        Grid.SetRow(card, 1);
        root.Children.Add(card);
        Content = root;

        Loaded += (_, _) => { App.State.StateRefreshed += OnRefreshed; Rebuild(); };
        Unloaded += (_, _) => App.State.StateRefreshed -= OnRefreshed;
    }

    private void OnRefreshed() => DispatcherQueue.TryEnqueue(Rebuild);

    private void Rebuild()
    {
        var q = _search.Text?.Trim() ?? "";
        _list.Items.Clear();
        foreach (var l in App.State.Logs.AsEnumerable().Reverse())
        {
            if (!string.IsNullOrEmpty(q) && !l.Payload.Contains(q, StringComparison.OrdinalIgnoreCase)) continue;
            var ts = DateTimeOffset.FromUnixTimeSeconds(l.At).ToLocalTime().ToString("HH:mm:ss");
            _list.Items.Add(new TextBlock { Text = $"[{ts}] [{l.Type.ToUpperInvariant()}] {l.Payload}", FontSize = 12, TextTrimming = TextTrimming.CharacterEllipsis });
        }
    }
}
