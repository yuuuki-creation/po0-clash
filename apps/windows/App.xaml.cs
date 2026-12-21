using Microsoft.UI.Xaml;
using Po0Clash.WinUI.Core;

namespace Po0Clash.WinUI;

public partial class App : Application
{
    public static AppState State { get; } = new();
    public static MainWindow? Window { get; private set; }

    public App()
    {
        InitializeComponent();
    }

    protected override void OnLaunched(LaunchActivatedEventArgs args)
    {
        Window = new MainWindow();
        Window.Closed += (_, _) => State.Shutdown();
        Window.Activate();
        _ = State.InitializeAsync();
    }
}
