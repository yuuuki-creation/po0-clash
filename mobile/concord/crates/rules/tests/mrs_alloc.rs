#![allow(unsafe_code, reason = "measure allocations in rule-set entry points")]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;

use concord_rules::geo::GeoStore;
use concord_rules::mrs::{self, MrsBehavior};
use concord_rules::{
    Behavior, CompileEnv, Format, RuleSet, RuleSetStore, SetInfo, compile_rule_set,
};

struct Counting;

thread_local! {
    static ALLOCATED: Cell<usize> = const { Cell::new(0) };
    static CALLS: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: allocation and deallocation are delegated to System with unchanged arguments.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = ALLOCATED.try_with(|total| total.set(total.get() + layout.size()));
        let _ = CALLS.try_with(|calls| calls.set(calls.get() + 1));
        // SAFETY: the caller satisfies GlobalAlloc's contract for this layout.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the block was allocated through System with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[test]
fn recognizing_mrs_allocates_only_what_decoding_needs() {
    let source: String = (0..128)
        .map(|i| format!("host{i}.example.test\n"))
        .collect();
    let bytes = compile_rule_set(source.as_bytes(), false)
        .unwrap()
        .mrs
        .unwrap();
    ALLOCATED.set(0);
    let decoded = mrs::decode(&bytes, MrsBehavior::Domain).unwrap();
    let decode_bytes = ALLOCATED.get();
    assert_eq!(decoded.count, 128);
    ALLOCATED.set(0);
    let compiled = compile_rule_set(&bytes, false).unwrap();
    let compile_bytes = ALLOCATED.get();
    assert_eq!(
        compiled.info,
        SetInfo {
            behavior: Behavior::Domain,
            format: Format::Mrs
        }
    );
    assert!(compiled.mrs.is_none());
    assert_eq!(compile_bytes, decode_bytes);
}

#[test]
fn asking_a_domain_or_ipcidr_set_does_not_allocate() {
    let geo = Arc::new(GeoStore::new("."));
    let env = CompileEnv::new(geo.clone(), Arc::new(RuleSetStore::new()));
    let parse = |behavior, payload: &str| {
        RuleSet::parse_bounded(behavior, Format::Text, payload.as_bytes(), &env, 1 << 20)
            .unwrap()
            .set
    };
    let domains = parse(Behavior::Domain, "+.example.test\n");
    let addresses = parse(Behavior::IpCidr, "10.0.0.0/8\n");
    let long = "a-name-too-long-to-be-stored-inline.example.test";
    ALLOCATED.set(0);
    let answers = [
        domains.match_domain(long, &geo),
        domains.match_domain("example.invalid", &geo),
        addresses.match_ip("10.2.3.4".parse().unwrap(), &geo),
        addresses.match_ip("192.0.2.1".parse().unwrap(), &geo),
    ];
    let allocated = ALLOCATED.get();
    assert_eq!(answers, [true, false, true, false]);
    assert_eq!(allocated, 0);
}

#[test]
fn reading_a_rule_set_allocates_what_the_set_keeps() {
    const ENTRIES: usize = 1000;
    let env = CompileEnv::new(Arc::new(GeoStore::new(".")), Arc::new(RuleSetStore::new()));
    let lines = |line: fn(usize) -> String| (0..ENTRIES).map(line).collect::<String>();
    let cidr = |i: usize| format!("10.{}.{}.0/24", i / 256, i % 256);
    let cidrs: String = (0..ENTRIES).map(|i| format!("{}\n", cidr(i))).collect();
    let items: String = (0..ENTRIES)
        .map(|i| match i % 3 {
            0 => format!("  - {}\n", cidr(i)),
            1 => format!("  - '{}'\n", cidr(i)),
            _ => format!("  - \"{}\"\n", cidr(i)),
        })
        .collect();
    let cases = [
        (
            Behavior::Domain,
            Format::Text,
            lines(|i| format!("+.h{i}.example.test\n")),
            0,
        ),
        (
            Behavior::Domain,
            Format::Yaml,
            format!(
                "payload:\n{}",
                lines(|i| format!("  - '+.h{i}.example.test'\n"))
            ),
            0,
        ),
        (
            Behavior::Domain,
            Format::DomainSet,
            lines(|i| format!(".h{i}.example.test\n")),
            1,
        ),
        (Behavior::IpCidr, Format::Text, cidrs, 0),
        (
            Behavior::IpCidr,
            Format::Yaml,
            format!("payload:\n{items}"),
            0,
        ),
    ];
    for (behavior, format, source, per_entry) in cases {
        CALLS.set(0);
        let parsed =
            RuleSet::parse_bounded(behavior, format, source.as_bytes(), &env, 1 << 20).unwrap();
        let calls = CALLS.get();
        assert_eq!(parsed.set.count(), ENTRIES);
        assert!(
            calls < per_entry * ENTRIES + 200,
            "{behavior:?} {format:?}: {calls} allocations"
        );
    }
}
