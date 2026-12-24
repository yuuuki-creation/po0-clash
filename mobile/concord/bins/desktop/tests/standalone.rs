#![cfg(unix)]
#![allow(
    clippy::disallowed_methods,
    reason = "the client and the origin are the test's own, not the core's dials"
)]

use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use concord_test_support::port_to_bind_later;

const BINARY: &str = env!("CARGO_BIN_EXE_concord");
const BODY: &str = "hello from the origin";

fn serve_once(listener: TcpListener) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = Vec::new();
        let mut buf = [0u8; 1024];
        while !request.ends_with(b"\r\n\r\n") {
            let read = stream.read(&mut buf).unwrap();
            assert!(read > 0, "the request ended early");
            request.extend_from_slice(&buf[..read]);
        }
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{BODY}",
            BODY.len()
        );
        stream.write_all(reply.as_bytes()).unwrap();
    })
}

fn spawn_run(config: &Path, home: &Path) -> Child {
    Command::new(BINARY)
        .arg("run")
        .arg("-c")
        .arg(config)
        .arg("-d")
        .arg(home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn connect_within(port: u16, child: &mut Child, within: Duration) -> TcpStream {
    let deadline = Instant::now() + within;
    loop {
        if let Ok(stream) = TcpStream::connect((Ipv4Addr::LOCALHOST, port)) {
            return stream;
        }
        if let Some(status) = child.try_wait().unwrap() {
            panic!(
                "the core exited before listening: {status}\n{}",
                stderr_of(child)
            );
        }
        assert!(Instant::now() < deadline, "nothing listens on {port}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn exit_within(child: &mut Child, within: Duration) -> Option<ExitStatus> {
    let deadline = Instant::now() + within;
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait().unwrap() {
            return Some(status);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}

fn stderr_of(child: &mut Child) -> String {
    let mut text = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        let _ = stderr.read_to_string(&mut text);
    }
    text
}

fn stderr_lines(child: &mut Child) -> Receiver<String> {
    let (line_tx, lines) = std::sync::mpsc::channel();
    let stderr = std::io::BufReader::new(child.stderr.take().unwrap());
    std::thread::spawn(move || {
        for line in std::io::BufRead::lines(stderr).map_while(Result::ok) {
            let _ = line_tx.send(line);
        }
    });
    lines
}

fn printed(lines: &Receiver<String>, wanted: &str) -> bool {
    std::iter::from_fn(|| lines.recv_timeout(Duration::from_secs(20)).ok())
        .any(|line| line == wanted)
}

fn send(child: &Child, signal: libc::c_int) {
    // SAFETY: the pid is of a child this test spawned and has not reaped.
    #[allow(unsafe_code, reason = "kill has no safe std wrapper")]
    let sent = unsafe { libc::kill(child.id() as libc::pid_t, signal) };
    assert_eq!(sent, 0);
}

fn poll_for<T>(otherwise: &str, mut attempt: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(found) = attempt() {
            return found;
        }
        assert!(Instant::now() < deadline, "{otherwise}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn run_stops_while_it_is_blocked_reading_its_profile() {
    use std::os::unix::fs::OpenOptionsExt;

    let home = tempfile::tempdir().unwrap();
    let config = home.path().join("profile.fifo");
    assert!(
        Command::new("mkfifo")
            .arg(&config)
            .status()
            .unwrap()
            .success()
    );
    let mut core = Reaped(spawn_run(&config, home.path()));
    // This open succeeds only once the core has the pipe open to read. Nothing is written, so the read never ends.
    let _writer = poll_for("the core never opened its profile", || {
        std::fs::OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&config)
            .ok()
    });

    send(&core.0, libc::SIGTERM);
    let status = exit_within(&mut core.0, Duration::from_secs(8));
    let stderr = stderr_of(&mut core.0);

    assert_eq!(status.and_then(|status| status.code()), Some(0), "{stderr}");
}

#[test]
fn run_proxies_through_the_profiles_mixed_listener_and_stops_on_sigterm() {
    let origin = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let origin_port = origin.local_addr().unwrap().port();
    let served = serve_once(origin);
    let mixed = port_to_bind_later();
    let profiles = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let config = profiles.path().join("profile.yaml");
    std::fs::write(
        &config,
        format!("mixed-port: {mixed}\nallow-lan: false\nmode: rule\nlog-level: info\nrules:\n  - MATCH,DIRECT\n"),
    )
    .unwrap();

    let mut core = Reaped(spawn_run(&config, home.path()));
    let mut client = connect_within(mixed, &mut core.0, Duration::from_secs(20));
    write!(
        client,
        "GET http://127.0.0.1:{origin_port}/ HTTP/1.1\r\nHost: 127.0.0.1:{origin_port}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut reply = String::new();
    if let Err(err) = client.read_to_string(&mut reply) {
        let _ = core.0.kill();
        panic!("reading the reply: {err}\n{}", stderr_of(&mut core.0));
    }
    served.join().unwrap();

    send(&core.0, libc::SIGTERM);
    let status = exit_within(&mut core.0, Duration::from_secs(8));
    let stderr = stderr_of(&mut core.0);

    assert!(reply.ends_with(BODY), "{reply}");
    assert_eq!(status.and_then(|status| status.code()), Some(0), "{stderr}");
    assert!(home.path().join("config.yaml").exists());
}

#[test]
fn run_takes_the_reload_and_stop_signals_its_parent_had_blocked() {
    use std::os::unix::process::CommandExt;

    for stop in [libc::SIGTERM, libc::SIGINT] {
        let mixed = port_to_bind_later();
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join("profile.yaml");
        std::fs::write(
            &config,
            format!("mixed-port: {mixed}\nrules:\n  - MATCH,DIRECT\n"),
        )
        .unwrap();
        let mut command = Command::new(BINARY);
        command
            .arg("run")
            .arg("-c")
            .arg(&config)
            .arg("-d")
            .arg(home.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        // SAFETY: between fork and exec the closure only makes async-signal-safe calls on a local set.
        #[allow(unsafe_code, reason = "a signal mask has no safe std wrapper")]
        unsafe {
            command.pre_exec(|| {
                let mut set: libc::sigset_t = std::mem::zeroed();
                libc::sigemptyset(&mut set);
                for signal in [libc::SIGHUP, libc::SIGINT, libc::SIGTERM] {
                    libc::sigaddset(&mut set, signal);
                }
                libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
                Ok(())
            });
        }
        let mut core = Reaped(command.spawn().unwrap());
        let lines = stderr_lines(&mut core.0);
        assert!(printed(&lines, "[INFO] started"), "the core never started");

        send(&core.0, libc::SIGHUP);
        assert!(
            printed(&lines, "[INFO] reloaded the config"),
            "SIGHUP never reached the core"
        );

        send(&core.0, stop);
        let status = exit_within(&mut core.0, Duration::from_secs(8));
        assert_eq!(
            status.and_then(|status| status.code()),
            Some(0),
            "signal {stop} did not stop the core"
        );
    }
}

/// A geo server that is asked and never answers, and a profile that cannot be built without it.
fn unanswered_geo() -> (TcpListener, String) {
    let silent = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    silent.set_nonblocking(true).unwrap();
    let geo = silent.local_addr().unwrap().port();
    let profile = format!(
        "mixed-port: 0\ngeox-url:\n  mmdb: http://127.0.0.1:{geo}/country.mmdb\n\
         rules:\n  - GEOIP,CN,DIRECT\n"
    );
    (silent, profile)
}

#[test]
fn run_gives_up_a_start_that_is_still_waiting_when_it_is_signalled() {
    for (signal, code) in [(libc::SIGTERM, 0), (libc::SIGINT, 0), (libc::SIGHUP, 1)] {
        let (silent, profile) = unanswered_geo();
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join("profile.yaml");
        std::fs::write(&config, profile).unwrap();
        let mut core = Reaped(spawn_run(&config, home.path()));
        let _download = poll_for("the geo data was never asked for", || silent.accept().ok());

        send(&core.0, signal);
        let status = exit_within(&mut core.0, Duration::from_secs(8));
        let stderr = stderr_of(&mut core.0);

        assert_eq!(
            status.and_then(|status| status.code()),
            Some(code),
            "signal {signal}: {stderr}"
        );
        assert!(!stderr.contains("core cleanup did not finish"), "{stderr}");
    }
}

#[test]
fn run_stops_while_a_reload_is_still_waiting() {
    let (silent, waits) = unanswered_geo();
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join("profile.yaml");
    std::fs::write(&config, "mixed-port: 0\nrules:\n  - MATCH,DIRECT\n").unwrap();
    let mut core = Reaped(spawn_run(&config, home.path()));
    let lines = stderr_lines(&mut core.0);
    assert!(printed(&lines, "[INFO] started"), "the core never started");

    std::fs::write(&config, waits).unwrap();
    send(&core.0, libc::SIGHUP);
    let _download = poll_for("the geo data was never asked for", || silent.accept().ok());
    send(&core.0, libc::SIGTERM);
    let status = exit_within(&mut core.0, Duration::from_secs(8));

    let stderr = lines.iter().collect::<Vec<_>>().join("\n");

    assert_eq!(status.and_then(|status| status.code()), Some(0), "{stderr}");
    assert!(!stderr.contains("core cleanup did not finish"), "{stderr}");
}

#[test]
fn run_refuses_a_profile_it_cannot_load_and_exits_with_one() {
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join("broken.yaml");
    std::fs::write(&config, "mixed-port: [not a port\n").unwrap();

    let mut child = spawn_run(&config, home.path());
    let status = exit_within(&mut child, Duration::from_secs(20));
    let stderr = stderr_of(&mut child);

    assert_eq!(status.and_then(|status| status.code()), Some(1), "{stderr}");
    assert!(stderr.contains("broken.yaml"), "{stderr}");
    assert!(!home.path().join("config.yaml").exists());
}

#[test]
fn a_reload_whose_profile_cannot_build_keeps_the_listener_and_the_working_copy() {
    let mixed = port_to_bind_later();
    let profiles = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let config = profiles.path().join("profile.yaml");
    let running = format!("mixed-port: {mixed}\nrules:\n  - MATCH,DIRECT\n");
    std::fs::write(&config, &running).unwrap();
    let mut core = Reaped(spawn_run(&config, home.path()));
    let lines = stderr_lines(&mut core.0);
    assert!(printed(&lines, "[INFO] started"), "the core never started");

    std::fs::write(
        &config,
        format!(
            "mixed-port: {mixed}\ngeox-url:\n  mmdb: http://127.0.0.1:{}/country.mmdb\n\
             rules:\n  - GEOIP,CN,DIRECT\n",
            answers_not_found()
        ),
    )
    .unwrap();
    send(&core.0, libc::SIGHUP);
    let reloaded = std::iter::from_fn(|| lines.recv_timeout(Duration::from_secs(20)).ok())
        .find(|line| line.contains("reload"));

    let working = std::fs::read_to_string(home.path().join("config.yaml"));
    let listening = TcpStream::connect((Ipv4Addr::LOCALHOST, mixed)).is_ok();
    drop(core);
    let reloaded = reloaded.expect("the core never answered the reload");
    assert!(reloaded.starts_with("[ERROR] reload"), "{reloaded}");
    assert_eq!(
        working.unwrap(),
        running,
        "the working copy took the profile"
    );
    assert!(listening, "the rejected profile replaced the running one");
}

fn answers_not_found() -> u16 {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().map_while(Result::ok) {
            let mut head = Vec::new();
            let mut buf = [0u8; 1024];
            while !head.ends_with(b"\r\n\r\n") {
                match stream.read(&mut buf) {
                    Ok(read) if read > 0 => head.extend_from_slice(&buf[..read]),
                    _ => break,
                }
            }
            let _ = stream.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        }
    });
    port
}

fn controller(port: u16, method: &str, body: &str) -> String {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    write!(
        stream,
        "{method} /configs HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\
         Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    reply
}

#[test]
fn every_kind_of_refusal_is_kept_out_by_put_and_by_sighup() {
    let (mixed, api) = (port_to_bind_later(), port_to_bind_later());
    let profiles = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let config = profiles.path().join("profile.yaml");
    let base = format!("mixed-port: {mixed}\nexternal-controller: '127.0.0.1:{api}'\n");
    let running = format!("{base}log-level: warning\n");
    std::fs::write(&config, &running).unwrap();
    let mut core = Reaped(spawn_run(&config, home.path()));
    let lines = stderr_lines(&mut core.0);
    assert!(printed(&lines, "[INFO] started"), "the core never started");
    drop(connect_within(api, &mut core.0, Duration::from_secs(20)));

    let working = || std::fs::read_to_string(home.path().join("config.yaml")).unwrap_or_default();
    let level = || controller(api, "GET", "").contains("\"log-level\":\"warning\"");
    let unfetchable = format!(
        "log-level: debug\ngeox-url: {{mmdb: 'http://127.0.0.1:{}/m'}}\nrules: ['GEOIP,CN,DIRECT']",
        answers_not_found()
    );
    let mut seen = Vec::new();
    for bad in [
        "log-level: [",
        unfetchable.as_str(),
        "log-level: debug\nmitm: {enable: true, hostname: [a.test], limits: {script-concurrency: 4, script-memory: 2}}",
    ] {
        let candidate = format!("{base}{bad}\n");
        let body = serde_json::json!({ "payload": candidate }).to_string();
        let put = controller(api, "PUT", &body);
        seen.push((
            put.starts_with("HTTP/1.1 400"),
            working() == running,
            level(),
        ));

        std::fs::write(&config, &candidate).unwrap();
        send(&core.0, libc::SIGHUP);
        let refused = std::iter::from_fn(|| lines.recv_timeout(Duration::from_secs(20)).ok())
            .any(|line| line.starts_with("[ERROR] reload"));
        seen.push((refused, working() == running, level()));
    }
    drop(core);
    assert_eq!(seen, [(true, true, true); 6]);
}

#[test]
fn run_without_a_profile_file_reads_the_working_copy_and_leaves_it_as_it_was() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let mixed = port_to_bind_later();
    let home = tempfile::tempdir().unwrap();
    let working = home.path().join("config.yaml");
    std::fs::write(
        &working,
        format!("mixed-port: {mixed}\nrules:\n  - MATCH,DIRECT\n"),
    )
    .unwrap();
    std::fs::set_permissions(&working, std::fs::Permissions::from_mode(0o600)).unwrap();
    let before = std::fs::metadata(&working).unwrap();

    let mut child = Command::new(BINARY)
        .arg("run")
        .arg("-d")
        .arg(home.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(connect_within(mixed, &mut child, Duration::from_secs(20)));
    let after = std::fs::metadata(&working).unwrap();
    let _ = child.kill();
    let _ = child.wait();

    assert_eq!(
        after.ino(),
        before.ino(),
        "the working copy was written back"
    );
    assert_eq!(after.mode() & 0o777, 0o600);
}

/// The status the controller answers `GET /version` with, or `None` when nothing answered.
fn status(port: u16, secret: &str) -> Option<u16> {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    write!(
        stream,
        "GET /version HTTP/1.1\r\nHost: a\r\nConnection: close\r\nAuthorization: Bearer {secret}\r\n\r\n"
    )
    .ok()?;
    let mut reply = String::new();
    stream.read_to_string(&mut reply).ok()?;
    reply.get(9..12)?.parse().ok()
}

/// A core that is killed and reaped when dropped, also when an assertion unwinds past it.
struct Reaped(Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn a_sighup_that_changes_the_secret_refuses_the_old_one() {
    let (mixed, api) = (port_to_bind_later(), port_to_bind_later());
    let profiles = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let config = profiles.path().join("profile.yaml");
    let profile = |secret: &str| {
        format!(
            "mixed-port: {mixed}\nexternal-controller: '127.0.0.1:{api}'\nsecret: {secret}\n\
             rules:\n  - MATCH,DIRECT\n"
        )
    };
    std::fs::write(&config, profile("old")).unwrap();
    let mut core = Reaped(spawn_run(&config, home.path()));
    let lines = stderr_lines(&mut core.0);
    assert!(printed(&lines, "[INFO] started"), "the core never started");
    drop(connect_within(api, &mut core.0, Duration::from_secs(20)));
    assert_eq!(status(api, "old"), Some(200));

    std::fs::write(&config, profile("new")).unwrap();
    send(&core.0, libc::SIGHUP);
    poll_for("the old secret was never refused", || {
        (status(api, "old") == Some(401)).then_some(())
    });
    assert_eq!(status(api, "new"), Some(200));
}
