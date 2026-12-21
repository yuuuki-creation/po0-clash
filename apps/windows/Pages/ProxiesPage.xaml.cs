using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Po0Clash.WinUI.Core;

namespace Po0Clash.WinUI.Pages;

public sealed partial class ProxiesPage : Page
{
    private string _selectedGroup = "";

    public ProxiesPage()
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

    private ProxyGroup? ActiveGroup =>
        App.State.Groups.FirstOrDefault(g => g.Name == _selectedGroup)
        ?? App.State.Groups.FirstOrDefault(g => g.Selectable)
        ?? App.State.Groups.FirstOrDefault();

    private void SyncUI()
    {
        var groupNames = App.State.Groups.Select(g => g.Name).ToList();
        if (GroupCombo.Items.Count != groupNames.Count)
        {
            GroupCombo.ItemsSource = groupNames;
        }
        var active = ActiveGroup;
        if (active is not null)
        {
            _selectedGroup = active.Name;
            GroupCombo.SelectedItem = active.Name;
        }

        var query = SearchBox.Text?.Trim() ?? "";
        NodesList.Items.Clear();
        if (active is null) return;

        foreach (var node in active.Nodes)
        {
            if (!string.IsNullOrEmpty(query) &&
                !node.Name.Contains(query, StringComparison.OrdinalIgnoreCase) &&
                !node.Kind.Contains(query, StringComparison.OrdinalIgnoreCase))
            {
                continue;
            }
            var selected = active.Now == node.Name;
            var grid = new Grid { Padding = new Thickness(4, 6, 4, 6), Tag = node.Name };
            grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(2, GridUnitType.Star) });
            grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(90) });
            grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(90) });

            var nameBlock = new TextBlock
            {
                Text = node.Name,
                FontWeight = selected ? Microsoft.UI.Text.FontWeights.SemiBold : Microsoft.UI.Text.FontWeights.Normal,
                Foreground = selected
                    ? (Microsoft.UI.Xaml.Media.Brush)Application.Current.Resources["AccentTextFillColorPrimaryBrush"]
                    : (Microsoft.UI.Xaml.Media.Brush)Application.Current.Resources["TextFillColorPrimaryBrush"]
            };
            Grid.SetColumn(nameBlock, 0);
            grid.Children.Add(nameBlock);

            var kindBlock = new TextBlock { Text = node.Kind, Foreground = (Microsoft.UI.Xaml.Media.Brush)Application.Current.Resources["TextFillColorSecondaryBrush"] };
            Grid.SetColumn(kindBlock, 1);
            grid.Children.Add(kindBlock);

            var delayBlock = new TextBlock { Text = FormatUtil.Delay(node.Delay), Foreground = (Microsoft.UI.Xaml.Media.Brush)Application.Current.Resources["TextFillColorSecondaryBrush"] };
            Grid.SetColumn(delayBlock, 2);
            grid.Children.Add(delayBlock);

            var statusBlock = new TextBlock { Text = selected ? "当前选中" : (node.Delay == 0 ? "不可达" : "可用") };
            Grid.SetColumn(statusBlock, 3);
            grid.Children.Add(statusBlock);

            NodesList.Items.Add(grid);
        }
    }

    private void GroupCombo_SelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (GroupCombo.SelectedItem is string name)
        {
            _selectedGroup = name;
            SyncUI();
        }
    }

    private void SearchBox_TextChanged(object sender, TextChangedEventArgs e) => SyncUI();

    private void NodesList_ItemClick(object sender, ItemClickEventArgs e)
    {
        if (ActiveGroup is not { Selectable: true } group) return;
        if (e.ClickedItem is Grid grid && grid.Tag is string nodeName)
        {
            _ = App.State.RunAsync(core => core.CallVoid("selectNode", new { group = group.Name, node = nodeName }));
        }
    }

    private void TestAll_Click(object sender, RoutedEventArgs e)
    {
        var group = ActiveGroup;
        if (group is null) return;
        var names = group.Nodes.Select(n => n.Name).ToList();
        _ = App.State.RunAsync(core =>
        {
            foreach (var n in names)
            {
                try { core.Call<uint>("testNodeDelay", new { node = n }); } catch { }
            }
        });
    }
}
