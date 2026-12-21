using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Po0Clash.WinUI.Core;

namespace Po0Clash.WinUI.Pages;

public sealed class ProfilesPage : Page
{
    private readonly StackPanel _root = new() { Spacing = 8, MaxWidth = 820 };

    public ProfilesPage()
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
        header.Children.Add(new TextBlock { Text = "订阅配置", FontSize = 22, FontWeight = Microsoft.UI.Text.FontWeights.SemiBold, VerticalAlignment = VerticalAlignment.Center });
        var actions = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, HorizontalAlignment = HorizontalAlignment.Right };
        var addBtn = new Button { Content = "添加订阅", Style = (Style)Application.Current.Resources["AccentButtonStyle"] };
        addBtn.Click += async (_, _) => await ShowAddSubscriptionAsync();
        var importBtn = new Button { Content = "粘贴分享链接" };
        importBtn.Click += async (_, _) => await ShowImportLinksAsync();
        actions.Children.Add(importBtn);
        actions.Children.Add(addBtn);
        header.Children.Add(actions);
        _root.Children.Add(header);

        var current = App.State.SelectedProfile;
        if (current is not null)
        {
            _root.Children.Add(new TextBlock { Text = "当前启用", Style = (Style)Application.Current.Resources["SectionTitleStyle"] });
            _root.Children.Add(BuildProfileCard(current, isCurrent: true));
        }

        var others = App.State.Profiles.Where(p => p.Id != current?.Id).ToList();
        if (others.Count > 0)
        {
            _root.Children.Add(new TextBlock { Text = "其他配置", Style = (Style)Application.Current.Resources["SectionTitleStyle"] });
            foreach (var prof in others)
            {
                _root.Children.Add(BuildProfileCard(prof, isCurrent: false));
            }
        }
    }

    private Border BuildProfileCard(Profile prof, bool isCurrent)
    {
        var stack = new StackPanel { Spacing = 8 };
        var row = new Grid();
        row.Children.Add(new TextBlock { Text = prof.Name, FontWeight = Microsoft.UI.Text.FontWeights.SemiBold, VerticalAlignment = VerticalAlignment.Center });

        var btns = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, HorizontalAlignment = HorizontalAlignment.Right };
        if (isCurrent && prof.Kind == "subscription")
        {
            var upd = new Button { Content = "立即更新" };
            upd.Click += (_, _) => _ = App.State.RunAsync(c => c.Call<Profile>("updateProfile", new { id = prof.Id }));
            btns.Children.Add(upd);
        }
        else if (!isCurrent)
        {
            var sel = new Button { Content = "切换启用" };
            sel.Click += (_, _) => _ = App.State.RunAsync(c => c.CallVoid("selectProfile", new { id = prof.Id }));
            btns.Children.Add(sel);
        }
        var del = new Button { Content = "删除" };
        del.Click += async (_, _) =>
        {
            var dlg = new ContentDialog
            {
                Title = "删除订阅确认",
                Content = $"确定删除“{prof.Name}”吗？此操作无法撤销。",
                PrimaryButtonText = "删除",
                CloseButtonText = "取消",
                XamlRoot = XamlRoot,
            };
            if (await dlg.ShowAsync() == ContentDialogResult.Primary)
            {
                _ = App.State.RunAsync(c => c.CallVoid("removeProfile", new { id = prof.Id }));
            }
        };
        btns.Children.Add(del);
        row.Children.Add(btns);
        stack.Children.Add(row);

        if (isCurrent && prof.Usage is { Total: > 0 } u)
        {
            stack.Children.Add(new TextBlock
            {
                Text = $"流量用量  {FormatUtil.Bytes(u.Used)} / {FormatUtil.Bytes(u.Total)}",
                FontSize = 12,
                Foreground = (Microsoft.UI.Xaml.Media.Brush)Application.Current.Resources["TextFillColorSecondaryBrush"]
            });
            stack.Children.Add(new ProgressBar { Minimum = 0, Maximum = 100, Value = u.Ratio * 100 });
        }

        return new Border { Style = (Style)Application.Current.Resources["CardBorderStyle"], Child = stack };
    }

    private async Task ShowAddSubscriptionAsync()
    {
        var box = new TextBox { PlaceholderText = "https://example.com/subscribe", Header = "订阅链接" };
        var dlg = new ContentDialog
        {
            Title = "添加订阅",
            Content = box,
            PrimaryButtonText = "添加",
            CloseButtonText = "取消",
            XamlRoot = XamlRoot,
        };
        if (await dlg.ShowAsync() == ContentDialogResult.Primary && !string.IsNullOrWhiteSpace(box.Text))
        {
            var url = box.Text.Trim();
            _ = App.State.RunAsync(c => c.Call<Profile>("addSubscription", new { url }));
        }
    }

    private async Task ShowImportLinksAsync()
    {
        var nameBox = new TextBox { Text = "自建节点合集", Header = "本地配置名称" };
        var linksBox = new TextBox { AcceptsReturn = true, Height = 120, Header = "分享链接（每行一条）" };
        var panel = new StackPanel { Spacing = 10 };
        panel.Children.Add(nameBox);
        panel.Children.Add(linksBox);
        var dlg = new ContentDialog
        {
            Title = "从分享链接导入",
            Content = panel,
            PrimaryButtonText = "导入",
            CloseButtonText = "取消",
            XamlRoot = XamlRoot,
        };
        if (await dlg.ShowAsync() == ContentDialogResult.Primary && !string.IsNullOrWhiteSpace(linksBox.Text))
        {
            var name = nameBox.Text.Trim();
            var text = linksBox.Text;
            _ = App.State.RunAsync(c => c.Call<object>("importLinks", new { name, text }));
        }
    }
}
