//! `xtask test-vendor [crate…]`: the library tests of the vendored crates that hold Concord's own
//! tests, which the workspace excludes. Each runs `--locked` on a temporary copy with its lockfile
//! from `vendor/test-locks/<crate>/`, with every vendored crate in its graph patched in as the
//! workspace does.
//! `vendor/h2` has its own command, `test-h2`; the quinn and quinn-proto tests that workspace
//! tests include with `#[path]` run with the workspace.

use std::ffi::OsString;
use std::path::Path;

use crate::vendor_cargo::{TempCopy, list_tests, push_skips, run_cargo};

struct Suite {
    name: &'static str,
    features: &'static str,
    patched: &'static [&'static str],
    siblings: &'static [&'static str],
    skips: &'static [&'static str],
    /// Concord tests that a feature or `cfg` could drop from the build without failing it; the run
    /// fails if one is missing from the crate's test list.
    gated: &'static [&'static str],
}

const SUITES: &[Suite] = &[
    Suite {
        name: "tokio",
        features: "full",
        patched: &["mio", "tokio"],
        siblings: &[],
        skips: &[],
        gated: &[
            "runtime::scheduler::multi_thread::worker::concord_tests::single_self_notified_task_does_not_wake_parked_worker",
            "runtime::time::tests::concord_tests::a_deadline_inside_a_millisecond_fires_at_its_nanosecond",
        ],
    },
    Suite {
        name: "quinn-proto",
        features: "",
        patched: &["quinn-proto", "rustls", "tokio"],
        siblings: &[],
        // vendor/PATCHES.md, quinn-proto: the patches change what these upstream tests expect.
        skips: &[
            "tests::ack_bundled_with_datagrams",
            "tests::blackhole_after_mtu_change_repairs_itself",
            "tests::datagram_recv_buffer_overflow",
        ],
        gated: &[],
    },
    Suite {
        name: "h3",
        // Its own tests reach the shared connection state this feature exposes.
        features: "i-implement-a-third-party-backend-and-opt-into-breaking-changes",
        patched: &["h3", "mio", "quinn", "quinn-proto", "rustls", "tokio"],
        siblings: &["h3-quinn"],
        // vendor/PATCHES.md, h3: the DATA drain hands out the truncated byte before the end.
        skips: &["frame::tests::poll_data_unexpected_end"],
        gated: &[],
    },
    Suite {
        name: "gotatun",
        // Concord's tests sit in the UDP send path, which only `device` builds. Off macOS and Windows the lib
        // tests also build upstream's ignored integration tests, which need `tun`.
        features: "device,tun",
        patched: &["gotatun", "mio", "tokio"],
        siblings: &[],
        skips: &[],
        gated: &["udp::buffer::ready_groups_keep_family_order_and_packet_backpressure"],
    },
    // A second build: `mock_instant` compiles out the real clock and its test, and without it the
    // tests that step the clock are compiled out.
    Suite {
        name: "gotatun",
        features: "device,tun,mock_instant",
        patched: &["gotatun", "mio", "tokio"],
        siblings: &[],
        skips: &[],
        gated: &["noise::tests::verify_cookie_reply"],
    },
    Suite {
        name: "mio",
        features: "os-poll,os-ext,net",
        patched: &["mio"],
        siblings: &[],
        skips: &[],
        gated: &[
            #[cfg(windows)]
            "sys::windows::connect_ex::concord_tests::a_connect_exs_key_is_not_taken_for_a_pipes",
            #[cfg(windows)]
            "sys::windows::named_pipe::concord_tests::a_completion_after_deregister_starts_no_read",
        ],
    },
    Suite {
        name: "cpufeatures",
        features: "",
        patched: &["cpufeatures"],
        siblings: &[],
        skips: &[],
        gated: &[
            #[cfg(all(windows, target_arch = "aarch64"))]
            "aarch64::concord_tests::windows_detection_answers_as_std_does",
        ],
    },
];

pub fn run(names: &[String]) -> Result<(), String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    for name in names {
        if !SUITES.iter().any(|suite| suite.name == name) {
            return Err(format!("test-vendor: no suite for `{name}`"));
        }
    }
    let chosen = SUITES
        .iter()
        .filter(|suite| names.is_empty() || names.iter().any(|name| name == suite.name));
    for suite in chosen {
        run_suite(&root, suite)?;
    }
    Ok(())
}

fn lock_path(name: &str) -> String {
    format!("vendor/test-locks/{name}/Cargo.lock")
}

fn run_suite(root: &Path, suite: &Suite) -> Result<(), String> {
    let label = if suite.features.is_empty() {
        format!("vendor/{} tests", suite.name)
    } else {
        format!("vendor/{} tests ({})", suite.name, suite.features)
    };
    let copy = TempCopy::new(root, suite.name, suite.siblings, &lock_path(suite.name))?;
    let mut cargo_args: Vec<OsString> = vec!["test".into(), "--locked".into()];
    cargo_args.extend(["--manifest-path".into(), copy.manifest().into_os_string()]);
    cargo_args.push("--lib".into());
    if !suite.features.is_empty() {
        cargo_args.extend(["--features".into(), suite.features.into()]);
    }
    for name in suite.patched {
        let patch = if *name == suite.name {
            format!(
                "patch.crates-io.{name}.path='{}'",
                copy.crate_dir().display()
            )
        } else {
            format!(r#"patch.crates-io.{name}.path="vendor/{name}""#)
        };
        cargo_args.extend(["--config".into(), patch.into()]);
    }
    let listed = list_tests(root, &cargo_args, &label)?;
    if let Some(test) = suite
        .gated
        .iter()
        .find(|test| !listed.iter().any(|name| name == *test))
    {
        return Err(format!(
            "{label}: `{test}` is not in the build; check the suite's features"
        ));
    }
    if let Some(skip) = suite
        .skips
        .iter()
        .find(|skip| !listed.iter().any(|name| name == *skip))
    {
        return Err(format!("{label}: no test is named `{skip}`"));
    }
    let mut test_args = vec!["--exact"];
    push_skips(&mut test_args, suite.skips);
    run_cargo(root, &cargo_args, &test_args, &label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_suite_has_its_crate_lockfile_and_patches_only_vendored_crates() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        for suite in SUITES {
            assert!(root.join(lock_path(suite.name)).is_file(), "{}", suite.name);
            assert!(suite.patched.contains(&suite.name), "{}", suite.name);
            for name in suite.patched.iter().chain(suite.siblings) {
                assert!(
                    root.join("vendor").join(name).join("Cargo.toml").is_file(),
                    "{name}"
                );
            }
        }
    }
}
