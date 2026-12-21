using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Po0Clash.WinUI.Core;

namespace Po0Clash.WinUI.Pages;

public sealed partial class OverviewPage : Page
{
    private bool _syncing;

    public OverviewPage()
    {
        InitializeComponent();
        Loaded += (_, _) =>
        {
            App.State.StateRefreshed += OnStateRefreshed;
            SyncUI();
        };
        Unloaded += (_, _) => App.State.StateRefreshed -= OnStateRefreshed;
    }

    private void OnStateRefreshed() => DispatcherQueue.TryEnqueue(SyncUI);

    private void SyncUI()
    {
        _syncing = true;
        try
        {
            var st = App.State.Status;
            ProxyToggle.IsOn = st.Engine.IsOn;
            ModeCombo.SelectedIndex = st.Mode switch { "global" => 1, "direct" => 2, _ => 0 };
            RouteCombo.SelectedIndex = st.RouteMode == "tun" ? 1 : 0;
            CurrentNodeButton.Content = $"{st.CurrentNode ?? "未选择"} ›";
            ExitIpText.Text = App.State.ExitIp?.Ip ?? "—";
            SpeedText.Text = $"↑ {FormatUtil.Rate(App.State.Traffic.Up)}  ↓ {FormatUtil.Rate(App.State.Traffic.Down)}";

            uint? delay = null;
            if (!string.IsNullOrEmpty(st.CurrentNode))
            {
                delay = App.State.Groups.SelectMany(g => g.Nodes).FirstOrDefault(n => n.Name == st.CurrentNode)?.Delay;
            }
            DelayText.Text = FormatUtil.Delay(delay);

            var prof = App.State.SelectedProfile;
            ProfileNameText.Text = prof?.Name ?? "未选择订阅";
            if (prof?.Usage is { Total: > 0 } u)
            {
                ProfileUsageText.Text = $"{FormatUtil.Bytes(u.Used)} / {FormatUtil.Bytes(u.Total)}";
                UsageProgress.Value = u.Ratio * 100.0;
            }
            else
            {
                ProfileUsageText.Text = "";
                UsageProgress.Value = 0;
            }

            WhitelistSummaryPanel.Children.Clear();
            foreach (var entry in App.State.Whitelist.Entries)
            {
                var status = entry.Result?.Outcome switch
                {
                    "applied" => "已加白",
                    "notApplied" => "未加白",
                    "rejected" => "Token 无效",
                    "error" => entry.Result.Message ?? "失败",
                    _ => "等待检查",
                };
                var row = new Grid();
                row.Children.Add(new TextBlock { Text = entry.Name, VerticalAlignment = VerticalAlignment.Center });
                row.Children.Add(new TextBlock
                {
                    Text = status,
                    HorizontalAlignment = HorizontalAlignment.Right,
                    Foreground = (Microsoft.UI.Xaml.Media.Brush)Application.Current.Resources["TextFillColorSecondaryBrush"]
                });
                WhitelistSummaryPanel.Children.Add(new Border
                {
                    Style = (Style)Application.Current.Resources["CardBorderStyle"],
                    Child = row
                });
            }
        }
        finally
        {
            _syncing = false;
        }
    }

    private void ProxyToggle_Toggled(object sender, RoutedEventArgs e)
    {
        if (_syncing) return;
        var on = ProxyToggle.IsOn;
        _ = App.State.RunAsync(core => core.CallVoid(on ? "start" : "stop"));
    }

    private void ModeCombo_SelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_syncing || ModeCombo.SelectedItem is not ComboBoxItem item || item.Tag is not string mode) return;
        _ = App.State.RunAsync(core => core.CallVoid("setMode", new { mode }));
    }

    private void RouteCombo_SelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_syncing || RouteCombo.SelectedItem is not ComboBoxItem item || item.Tag is not string routeMode) return;
        _ = App.State.RunAsync(core => core.CallVoid("setRouteMode", new { routeMode }));
    }

    private void ReloadButton_Click(object sender, RoutedEventArgs e)
    {
        _ = App.State.RunAsync(core =>
        {
            core.CallVoid("stop");
            core.CallVoid("start");
        });
    }

    private void CurrentNodeButton_Click(object sender, RoutedEventArgs e) => App.Window?.NavigateTo("proxies");

    private void WhitelistNow_Click(object sender, RoutedEventArgs e)
    {
        _ = App.State.RunAsync(core => core.CallVoid("whitelistNow"));
    }
}
