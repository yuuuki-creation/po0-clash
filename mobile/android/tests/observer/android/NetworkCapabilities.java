package android.net;

public final class NetworkCapabilities {
    public static final int TRANSPORT_CELLULAR = 0;
    public static final int TRANSPORT_WIFI = 1;
    public static final int TRANSPORT_BLUETOOTH = 2;
    public static final int TRANSPORT_ETHERNET = 3;
    public static final int TRANSPORT_VPN = 4;
    public static final int TRANSPORT_WIFI_AWARE = 5;
    public static final int TRANSPORT_USB = 8;
    public static final int TRANSPORT_SATELLITE = 10;
    public static final int NET_CAPABILITY_INTERNET = 12;
    public static final int NET_CAPABILITY_NOT_RESTRICTED = 13;
    public static final int NET_CAPABILITY_NOT_VPN = 15;
    public static final int NET_CAPABILITY_VALIDATED = 16;
    public static final int NET_CAPABILITY_FOREGROUND = 19;

    private final int transport;

    public NetworkCapabilities(int transport) {
        this.transport = transport;
    }

    public boolean hasTransport(int value) {
        return value == transport;
    }

    public boolean hasCapability(int value) {
        return switch (value) {
            case NET_CAPABILITY_NOT_VPN -> transport != TRANSPORT_VPN;
            case NET_CAPABILITY_INTERNET, NET_CAPABILITY_NOT_RESTRICTED,
                    NET_CAPABILITY_FOREGROUND, NET_CAPABILITY_VALIDATED -> true;
            default -> false;
        };
    }
}
