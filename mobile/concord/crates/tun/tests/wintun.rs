#![cfg(windows)]

use std::future::poll_fn;
use std::net::{Ipv4Addr, UdpSocket};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker, ready};
use std::thread::ThreadId;
use std::time::Duration;

use concord_common::sync::lock;
use concord_tun::{Prefix, TunDevice, TunOptions};
use tokio::time::timeout;

#[tokio::test]
#[ignore = "needs administrator rights and creates a wintun adapter"]
async fn the_compiled_in_wintun_creates_a_device_twice() {
    let options = TunOptions {
        device: Some("concord-wintun-probe".to_owned()),
        inet4_address: Prefix::new([198, 18, 255, 1].into(), 30)
            .into_iter()
            .collect(),
        ..TunOptions::default()
    };
    for _ in 0..2 {
        let device = TunDevice::create(&options).unwrap();
        assert_eq!(device.name(), "concord-wintun-probe");
    }
}

/// The adapter's IPv4 addresses as `address/length`, one per line.
fn ipv4_on(alias: &str) -> String {
    let script = format!(
        "Get-NetIPAddress -InterfaceAlias '{alias}' -AddressFamily IPv4 | \
         ForEach-Object {{ \"$($_.IPAddress)/$($_.PrefixLength)\" }}"
    );
    let shown = Command::new("powershell")
        .args(["-NoProfile", "-Command", &script])
        .output()
        .unwrap();
    String::from_utf8_lossy(&shown.stdout).into_owned()
}

fn has_every_prefix(name: &str, list: &[([u8; 4], u8)]) {
    let options = TunOptions {
        device: Some(name.to_owned()),
        inet4_address: list
            .iter()
            .filter_map(|(addr, len)| Prefix::new((*addr).into(), *len))
            .collect(),
        ..TunOptions::default()
    };
    let device = TunDevice::create(&options).unwrap();
    let shown = ipv4_on(device.name());
    for (addr, len) in list {
        let [a, b, c, d] = addr;
        let expected = format!("{a}.{b}.{c}.{d}/{len}");
        assert!(
            shown.lines().any(|line| line.trim() == expected),
            "{expected} is not on {name}: {shown}"
        );
    }
}

/// The adapter's MTU in one family, empty when it has no interface of that family.
fn mtu_on(alias: &str, family: &str) -> String {
    let script =
        format!("(Get-NetIPInterface -InterfaceAlias '{alias}' -AddressFamily {family}).NlMtu");
    let shown = Command::new("powershell")
        .args(["-NoProfile", "-Command", &script])
        .output()
        .unwrap();
    String::from_utf8_lossy(&shown.stdout).trim().to_owned()
}

fn with_mtu_1400(name: &str, v4: [u8; 4], v6: Option<&str>) -> TunDevice {
    let options = TunOptions {
        device: Some(name.to_owned()),
        mtu: 1400,
        inet4_address: Prefix::new(v4.into(), 30).into_iter().collect(),
        inet6_address: v6.and_then(Prefix::parse).into_iter().collect(),
        ..TunOptions::default()
    };
    TunDevice::create(&options).unwrap()
}

#[tokio::test]
#[ignore = "needs administrator rights and creates a wintun adapter"]
async fn a_device_without_an_ipv6_address_leaves_the_ipv6_mtu_alone() {
    let device = with_mtu_1400("concord-wintun-mtu4", [198, 18, 251, 1], None);
    assert_eq!(mtu_on(device.name(), "IPv4"), "1400");
    assert_ne!(mtu_on(device.name(), "IPv6"), "1400");
}

#[tokio::test]
#[ignore = "needs administrator rights, IPv6 enabled, and creates a wintun adapter"]
async fn a_device_with_an_ipv6_address_sets_both_mtus() {
    let device = with_mtu_1400(
        "concord-wintun-mtu6",
        [198, 18, 250, 1],
        Some("fdfe:dcba:9877::1/126"),
    );
    assert_eq!(mtu_on(device.name(), "IPv4"), "1400");
    assert_eq!(mtu_on(device.name(), "IPv6"), "1400");
}

#[tokio::test]
#[ignore = "needs administrator rights and creates a wintun adapter"]
async fn a_single_ipv4_prefix_is_on_the_adapter() {
    has_every_prefix("concord-wintun-one", &[([198, 18, 254, 1], 30)]);
}

#[tokio::test]
#[ignore = "needs administrator rights and creates a wintun adapter"]
async fn every_ipv4_prefix_is_on_the_adapter() {
    has_every_prefix(
        "concord-wintun-two",
        &[([198, 18, 253, 1], 30), ([198, 18, 252, 1], 30)],
    );
}

/// The adapter's interface GUID, lower-case and without braces.
fn guid_on(alias: &str) -> String {
    let script = format!("(Get-NetAdapter -Name '{alias}').InterfaceGuid");
    let shown = Command::new("powershell")
        .args(["-NoProfile", "-Command", &script])
        .output()
        .unwrap();
    String::from_utf8_lossy(&shown.stdout)
        .trim()
        .trim_matches(['{', '}'])
        .to_ascii_lowercase()
}

fn created_guid(device: Option<&str>) -> (String, String) {
    let options = TunOptions {
        device: device.map(str::to_owned),
        inet4_address: Prefix::new([198, 18, 245, 1].into(), 30)
            .into_iter()
            .collect(),
        ..TunOptions::default()
    };
    let device = TunDevice::create(&options).unwrap();
    (device.name().to_owned(), guid_on(device.name()))
}

#[tokio::test]
#[ignore = "needs administrator rights and creates a wintun adapter"]
async fn an_adapter_keeps_the_guid_of_its_name_across_recreation() {
    let named = "concord-wintun-guid";
    for _ in 0..2 {
        assert_eq!(
            created_guid(Some(named)).1,
            "1cb491f3-c9cd-c55e-55eb-bf228c3f8a09"
        );
    }
    assert_eq!(
        created_guid(Some("concord-wintun-guid2")).1,
        "57cafd76-21f9-5ba4-aef4-455cb071b421"
    );
    let (name, guid) = created_guid(None);
    assert_eq!(name, "tun0");
    assert_eq!(guid, "0dccc63e-5622-3880-1e09-7cc9c46ad7b4");
}

/// Every wintun export takes at most three register-sized arguments, so one signature forwards
/// them all.
const REFUSE_TUN0: &str = r#"
use std::ffi::c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    fn SetLastError(code: u32);
}

type Export = unsafe extern "C" fn(usize, usize, usize) -> usize;

fn real(name: &str) -> Export {
    let path: Vec<u16> = REAL.encode_utf16().chain([0]).collect();
    unsafe {
        let export = GetProcAddress(LoadLibraryW(path.as_ptr()), name.as_ptr());
        std::mem::transmute::<*mut c_void, Export>(export)
    }
}

macro_rules! forward {
    ($($name:ident)*) => {$(
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(a: usize, b: usize, c: usize) -> usize {
            unsafe { real(concat!(stringify!($name), "\0"))(a, b, c) }
        }
    )*};
}

forward! {
    WintunAllocateSendPacket WintunCloseAdapter WintunDeleteDriver WintunEndSession
    WintunGetAdapterLUID WintunGetReadWaitEvent WintunGetRunningDriverVersion WintunOpenAdapter
    WintunReceivePacket WintunReleaseReceivePacket WintunSendPacket WintunSetLogger
    WintunStartSession
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn WintunCreateAdapter(name: *const u16, kind: usize, guid: usize) -> usize {
    let refused: Vec<u16> = "tun0\0".encode_utf16().collect();
    unsafe {
        if refused.iter().enumerate().all(|(at, unit)| *name.add(at) == *unit) {
            SetLastError(5);
            return 0;
        }
        real("WintunCreateAdapter\0")(name as usize, kind, guid)
    }
}
"#;

/// Builds a `wintun.dll` that refuses to create `tun0` and hands every other call to the real one.
fn wintun_refusing_tun0() -> std::path::PathBuf {
    let dir = std::env::current_exe()
        .unwrap()
        .with_file_name("wintun-refusing-tun0");
    std::fs::create_dir_all(&dir).unwrap();
    let real = dir.join("wintun_real.dll");
    std::fs::copy(DLL, &real).unwrap();
    let source = dir.join("shim.rs");
    let real = real.to_str().unwrap();
    std::fs::write(
        &source,
        format!("{REFUSE_TUN0}\nconst REAL: &str = {real:?};\n"),
    )
    .unwrap();
    let dll = dir.join("wintun.dll");
    let rustc = Command::new("rustc")
        .args(["--edition", "2024", "--crate-type", "cdylib", "-o"])
        .arg(&dll)
        .arg(&source)
        .status()
        .unwrap();
    assert!(rustc.success());
    dll
}

#[tokio::test]
#[ignore = "needs administrator rights and creates a wintun adapter"]
async fn an_unnamed_adapter_that_cannot_be_created_takes_the_next_name() {
    const SHIM: &str = "CONCORD_TEST_WINTUN_SHIM";
    let Ok(shim) = std::env::var(SHIM) else {
        // wintun refuses to work beside a second copy of itself in one process, and the shim
        // keeps its copy loaded.
        let test = Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--nocapture", "--exact"])
            .arg("an_unnamed_adapter_that_cannot_be_created_takes_the_next_name")
            .env(SHIM, wintun_refusing_tun0())
            .status()
            .unwrap();
        assert!(test.success());
        return;
    };
    let options = TunOptions {
        inet4_address: Prefix::new([198, 18, 243, 1].into(), 30)
            .into_iter()
            .collect(),
        wintun_path: Some(shim.into()),
        ..TunOptions::default()
    };
    let device = TunDevice::create(&options).unwrap();
    assert_eq!(device.name(), "tun1");
    assert_eq!(guid_on("tun1"), "28e250a9-5b51-79a3-c81a-ddbd57e6205d");
}

const LIMIT: Duration = Duration::from_secs(10);
const SETTLE: Duration = Duration::from_millis(500);
const PROBE: &[u8] = b"concord-wintun-read-probe";

#[cfg(target_arch = "x86_64")]
const DLL: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../assets/wintun/amd64/wintun.dll"
);
#[cfg(target_arch = "aarch64")]
const DLL: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../assets/wintun/arm64/wintun.dll"
);

/// The tun-rs device itself, which `TunDevice` does not hand out: `198.18.<net>.1/30`.
fn reading_device(name: &str, net: u8) -> tun_rs::AsyncDevice {
    tun_rs::DeviceBuilder::new()
        .name(name)
        .wintun_file(DLL.to_owned())
        .ipv4(Ipv4Addr::new(198, 18, net, 1), 30, None)
        .build_async()
        .unwrap()
}

/// Reads until the probe datagram, skipping what Windows sends on a new adapter.
async fn read_probe(device: &tun_rs::AsyncDevice) {
    let mut buf = vec![0; 65_536];
    loop {
        let len = poll_fn(|cx| device.poll_recv(cx, &mut buf)).await.unwrap();
        if buf[..len].ends_with(PROBE) {
            return;
        }
    }
}

#[allow(
    clippy::disallowed_methods,
    reason = "the probe has to enter the TUN, which a protected socket would not"
)]
async fn send_probes(net: u8) {
    loop {
        tokio::time::sleep(SETTLE / 5).await;
        // The address cannot be bound until Windows has finished adding it.
        if let Ok(socket) = UdpSocket::bind((Ipv4Addr::new(198, 18, net, 1), 0)) {
            let _ = socket.send_to(PROBE, (Ipv4Addr::new(198, 18, net, 2), 9));
        }
    }
}

async fn probe_arrives(device: &tun_rs::AsyncDevice, net: u8) {
    timeout(LIMIT, async {
        tokio::select! {
            () = read_probe(device) => {}
            () = send_probes(net) => {}
        }
    })
    .await
    .expect("the probe never reached the device");
}

async fn read_error(device: Arc<tun_rs::AsyncDevice>) -> std::io::Error {
    let mut buf = vec![0; 65_536];
    loop {
        if let Err(err) = poll_fn(|cx| device.poll_recv(cx, &mut buf)).await {
            return err;
        }
    }
}

struct Record {
    inner: Waker,
    threads: Arc<Mutex<Vec<ThreadId>>>,
}

impl Wake for Record {
    fn wake(self: Arc<Self>) {
        lock(&self.threads).push(std::thread::current().id());
        self.inner.wake_by_ref();
    }
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "needs administrator rights and creates a wintun adapter"]
async fn a_waiting_read_is_woken_by_the_runtime_thread() {
    let device = reading_device("concord-wintun-wake", 249);
    let threads = Arc::new(Mutex::new(Vec::new()));
    let mut buf = vec![0; 65_536];
    let read = poll_fn(|cx| {
        let waker = Waker::from(Arc::new(Record {
            inner: cx.waker().clone(),
            threads: Arc::clone(&threads),
        }));
        let mut cx = Context::from_waker(&waker);
        loop {
            let len = ready!(device.poll_recv(&mut cx, &mut buf)).unwrap();
            if buf[..len].ends_with(PROBE) {
                return Poll::Ready(());
            }
        }
    });
    timeout(LIMIT, async {
        tokio::select! {
            biased;
            () = read => {}
            () = send_probes(249) => {}
        }
    })
    .await
    .expect("the probe never reached the device");
    let threads = lock(&threads);
    assert!(!threads.is_empty(), "the read never had to wait");
    let runtime = std::thread::current().id();
    assert!(
        threads.iter().all(|thread| *thread == runtime),
        "another thread waited for the read: {threads:?}, the runtime is {runtime:?}"
    );
}

#[tokio::test]
#[ignore = "needs administrator rights and creates a wintun adapter"]
async fn a_cancelled_read_leaves_the_device_readable() {
    let device = reading_device("concord-wintun-cancel", 246);
    let mut buf = vec![0; 65_536];
    for _ in 0..3 {
        let _ = timeout(SETTLE / 5, poll_fn(|cx| device.poll_recv(cx, &mut buf))).await;
    }
    probe_arrives(&device, 246).await;
}

#[tokio::test]
#[ignore = "needs administrator rights and creates a wintun adapter"]
async fn disabling_the_device_ends_a_waiting_read() {
    let device = Arc::new(reading_device("concord-wintun-stop", 248));
    let reader = tokio::spawn(read_error(Arc::clone(&device)));
    tokio::time::sleep(SETTLE * 4).await;
    assert!(!reader.is_finished());
    device.enabled(false).unwrap();
    timeout(LIMIT, reader)
        .await
        .expect("the read outlived the session")
        .unwrap();
    device.enabled(true).unwrap();
    probe_arrives(&device, 248).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs administrator rights and removes a wintun adapter"]
async fn removing_the_adapter_ends_a_waiting_read() {
    let name = "concord-wintun-gone";
    let device = Arc::new(reading_device(name, 247));
    let reader = tokio::spawn(read_error(Arc::clone(&device)));
    tokio::time::sleep(SETTLE * 4).await;
    assert!(!reader.is_finished());
    let script = format!("pnputil /remove-device (Get-NetAdapter -Name '{name}').PnPDeviceID");
    let removed = Command::new("powershell")
        .args(["-NoProfile", "-Command", &script])
        .output()
        .unwrap();
    assert!(
        removed.status.success(),
        "{}",
        String::from_utf8_lossy(&removed.stdout)
    );
    let err = timeout(LIMIT, reader)
        .await
        .expect("the read outlived the adapter")
        .unwrap();
    println!("the read ended with: {err}");
}
