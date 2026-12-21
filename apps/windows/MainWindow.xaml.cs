using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Po0Clash.WinUI.Core;
using Po0Clash.WinUI.Pages;

namespace Po0Clash.WinUI;

public sealed partial class MainWindow : Window
{
    public MainWindow()
    {
        InitializeComponent();
        ExtendsContentIntoTitleBar = true;
        SetTitleBar(AppTitleBar);
        AppWindow.Resize(new Windows.Graphics.SizeInt32(1060, 780));

        App.State.StateRefreshed += OnStateRefreshed;
        NavView.SelectedItem = NavView.MenuItems[0];
        NavigateTo("overview");
    }

    public void NavigateTo(string tag)
    {
        var pageType = tag switch
        {
            "overview" => typeof(OverviewPage),
            "proxies" => typeof(ProxiesPage),
            "profiles" => typeof(ProfilesPage),
            "whitelist" => typeof(WhitelistPage),
            "connections" => typeof(ConnectionsPage),
            "rules" => typeof(RulesPage),
            "logs" => typeof(LogsPage),
            "settings" => typeof(SettingsPage),
            _ => typeof(OverviewPage),
        };
        if (ContentFrame.CurrentSourcePageType != pageType)
        {
            ContentFrame.Navigate(pageType);
        }
    }

    private void NavView_SelectionChanged(NavigationView sender, NavigationViewSelectionChangedEventArgs args)
    {
        if (args.SelectedItemContainer?.Tag is string tag)
        {
            NavigateTo(tag);
        }
    }

    private void OnStateRefreshed()
    {
        DispatcherQueue.TryEnqueue(() =>
        {
            FooterNodeText.Text = App.State.Status.CurrentNode ?? "未连接";
            FooterSpeedText.Text = $"↑ {FormatUtil.Rate(App.State.Traffic.Up)}  ↓ {FormatUtil.Rate(App.State.Traffic.Down)}";
        });
    }
}
