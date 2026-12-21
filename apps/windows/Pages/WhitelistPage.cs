using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Po0Clash.WinUI.Core;

namespace Po0Clash.WinUI.Pages;

public sealed class WhitelistPage : Page
{
    private readonly StackPanel _root = new() { Spacing = 8, MaxWidth = 820 };

    public WhitelistPage()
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
        var header = new Grid { Margin = new Thickness(0, 0, 0, 8) };
        header.Children.Add(new TextBlock { Text = "防火墙加白", FontSize = 22, FontWeight = Microsoft.UI.Text.FontWeights.SemiBold, VerticalAlignment = VerticalAlignment.Center });
        var actions = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, HorizontalAlignment = HorizontalAlignment.Right };
        var addBtn = new Button { Content = "添加加白项" };
        addBtn.Click += async (_, _) => await ShowAddDialogAsync();
        var nowBtn = new Button { Content = "立即加白", Style = (Style)Application.Current.Resources["AccentButtonStyle"] };
        nowBtn.Click += (_, _) => _ = App.State.RunAsync(c => c.CallVoid("whitelistNow"));
        actions.Children.Add(addBtn);
        actions.Children.Add(nowBtn);
        header.Children.Add(actions);
        _root.Children.Add(header);

        var ipRow = new Grid();
        ipRow.Children.Add(new TextBlock { Text = "直连物理出口", VerticalAlignment = VerticalAlignment.Center });
        ipRow.Children.Add(new TextBlock
        {
            Text = App.State.Whitelist.DirectIp ?? "—",
            HorizontalAlignment = HorizontalAlignment.Right,
            IsTextSelectionEnabled = true,
            Foreground = (Microsoft.UI.Xaml.Media.Brush)Application.Current.Resources["TextFillColorSecondaryBrush"]
        });
        _root.Children.Add(new Border { Style = (Style)Application.Current.Resources["CardBorderStyle"], Child = ipRow });

        foreach (var entry in App.State.Whitelist.Entries)
        {
            _root.Children.Add(new TextBlock { Text = entry.Name, Style = (Style)Application.Current.Resources["SectionTitleStyle"] });
            var card = new StackPanel { Spacing = 8 };
            var top = new Grid();
            top.Children.Add(new TextBlock { Text = $"Token: {entry.Label}", VerticalAlignment = VerticalAlignment.Center });
            var del = new Button { Content = "删除", HorizontalAlignment = HorizontalAlignment.Right };
            del.Click += (_, _) => _ = App.State.RunAsync(c => c.CallVoid("removeWhitelistEntry", new { id = entry.Id }));
            top.Children.Add(del);
            card.Children.Add(top);

            var meta = entry.Kind == "po0"
                ? $"固定槽位: {(entry.Slot is byte s ? $"槽位 {s}" : "自动 (FIFO)")}    检查间隔: {entry.IntervalSecs} 秒"
                : "ggy 固定每 11 秒自动加白，不使用槽位与自定义间隔。";
            card.Children.Add(new TextBlock
            {
                Text = meta,
                FontSize = 12,
                Foreground = (Microsoft.UI.Xaml.Media.Brush)Application.Current.Resources["TextFillColorSecondaryBrush"]
            });
            _root.Children.Add(new Border { Style = (Style)Application.Current.Resources["CardBorderStyle"], Child = card });
        }
    }

    private async Task ShowAddDialogAsync()
    {
        var nameBox = new TextBox { Header = "备注名称", PlaceholderText = "po0 主力账号" };
        var tokenBox = new TextBox { Header = "Token 或完整加白链接", PlaceholderText = "pgnfw_…@0 或 ggy 链接" };
        var intervalBox = new TextBox { Header = "检查间隔（秒）", Text = "30" };
        var panel = new StackPanel { Spacing = 10 };
        panel.Children.Add(nameBox);
        panel.Children.Add(tokenBox);
        panel.Children.Add(intervalBox);

        var dlg = new ContentDialog
        {
            Title = "添加加白项",
            Content = panel,
            PrimaryButtonText = "保存",
            CloseButtonText = "取消",
            XamlRoot = XamlRoot,
        };
        if (await dlg.ShowAsync() == ContentDialogResult.Primary && !string.IsNullOrWhiteSpace(tokenBox.Text))
        {
            uint interval = uint.TryParse(intervalBox.Text, out var v) ? v : 5;
            var name = nameBox.Text.Trim();
            var text = tokenBox.Text.Trim();
            _ = App.State.RunAsync(c => c.Call<object>("addWhitelistEntries", new { text, name, slot = (byte?)null, intervalSecs = interval }));
        }
    }
}
