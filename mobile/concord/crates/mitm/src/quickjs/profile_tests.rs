#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "tests"
)]

use std::time::{Duration, Instant};

use serde_json::{Value as Json, json};

use super::*;

fn evaluate(script: &str, config: &str) -> Result<String, String> {
    evaluate_within(script, config, Budget::for_input(config.len()))
}

fn evaluate_within(script: &str, config: &str, budget: Budget) -> Result<String, String> {
    super::run("test", script.as_bytes(), config, budget)
        .map(|out| out.unwrap_or_else(|| config.to_string()))
        .map_err(|error| error.0)
}

fn run(script: &str, config: Json) -> Result<Json, String> {
    evaluate(script, &config.to_string()).map(|out| serde_json::from_str(&out).unwrap())
}

#[test]
fn returns_the_object_main_produced() {
    let result = run(
        "function main(config) { config.mode = 'global'; return config }",
        json!({ "mode": "rule" }),
    )
    .unwrap();

    assert_eq!(result, json!({ "mode": "global" }));
}

#[test]
fn accepts_a_lexically_declared_arrow_function_entry() {
    let result = run(
        "const main = (config) => { return config; }",
        json!({ "mode": "rule" }),
    )
    .unwrap();

    assert_eq!(result, json!({ "mode": "rule" }));
}

#[test]
fn keeps_the_profile_when_main_returns_nothing() {
    let result = run("function main(config) {}", json!({ "mode": "rule" })).unwrap();

    assert_eq!(result, json!({ "mode": "rule" }));
}

#[test]
fn resolves_a_promise_main_returns() {
    let result = run(
        "async function main(config) { config.mode = 'global'; return config }",
        json!({ "mode": "rule" }),
    )
    .unwrap();

    assert_eq!(result, json!({ "mode": "global" }));
}

#[test]
fn reports_the_rejection_of_a_promise_main_returns() {
    let error = run(
        "async function main() { throw new Error('bad profile') }",
        json!({}),
    )
    .unwrap_err();

    assert!(error.contains("bad profile"), "{error}");
}

#[test]
fn reports_a_promise_that_never_settles() {
    let error = run(
        "function main() { return new Promise(() => {}) }",
        json!({}),
    )
    .unwrap_err();

    assert!(error.contains("did not settle"), "{error}");
}

#[test]
fn reports_a_missing_entry_point() {
    let error = run("const value = 1", json!({})).unwrap_err();

    assert!(error.contains("main()"), "{error}");
}

#[test]
fn reports_the_message_and_stack_of_a_thrown_error() {
    let error = run(
        "function main() { throw new Error('bad profile') }",
        json!({}),
    )
    .unwrap_err();

    assert!(error.contains("bad profile"), "{error}");
    assert!(error.contains("main"), "{error}");
}

#[test]
fn reports_a_syntax_error_with_its_location() {
    let error = run("function main( {", json!({})).unwrap_err();

    assert!(error.contains(":1:"), "{error}");
}

#[test]
fn stops_a_script_that_never_finishes() {
    let started = Instant::now();
    let error = evaluate_within(
        "function main() { while (true) {} }",
        "{}",
        Budget {
            time: Duration::from_millis(100),
            ..Budget::for_input(2)
        },
    )
    .unwrap_err();

    assert!(error.contains("interrupted"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn console_calls_do_not_stop_a_script() {
    let result = run(
        "function main(config) { console.log('a', 1); console.error({}); return config }",
        json!({ "mode": "rule" }),
    )
    .unwrap();

    assert_eq!(result, json!({ "mode": "rule" }));
}

#[test]
fn supports_the_language_features_profile_scripts_use() {
    let script = r#"
        const regions = new Map([['HK', '🇭🇰']]);
        function main(config) {
          const names = [...new Set(config.proxies.map((proxy) => proxy.name))];
          const flag = regions.get('HK') ?? '';
          return {
            ...config,
            names: names.map((name) => `${flag} ${name}`.trim()),
            first: config.proxies?.[0]?.name ?? null,
            entries: Object.fromEntries(names.map((name, index) => [name, index])),
          };
        }
    "#;

    let result = run(
        script,
        json!({ "proxies": [{ "name": "a" }, { "name": "b" }, { "name": "a" }] }),
    )
    .unwrap();

    assert_eq!(result["names"], json!(["🇭🇰 a", "🇭🇰 b"]));
    assert_eq!(result["first"], json!("a"));
    assert_eq!(result["entries"], json!({ "a": 0, "b": 1 }));
}

const MIB: usize = 1 << 20;

fn padded_profile(bytes: usize) -> String {
    json!({ "padding": "a".repeat(bytes) }).to_string()
}

fn with_memory(memory: usize) -> Budget {
    Budget {
        memory,
        ..Budget::for_input(0)
    }
}

#[test]
fn an_ordinary_profile_gets_the_floor_budgets() {
    let floor = Budget {
        memory: 256 * MIB,
        output: 64 * MIB,
        time: Duration::from_secs(10),
    };

    assert_eq!(Budget::for_input(2), floor);
    assert_eq!(Budget::for_input(16 * MIB), floor);
}

#[test]
fn a_large_profile_gets_budgets_in_proportion() {
    assert_eq!(
        Budget::for_input(80 * MIB),
        Budget {
            memory: 1280 * MIB,
            output: 160 * MIB,
            time: Duration::from_secs(40),
        },
    );
}

#[test]
fn memory_follows_the_size_of_the_profile() {
    let script = "function main() { new ArrayBuffer(300 << 20); return {} }";

    let error = evaluate(script, "{}").unwrap_err();

    assert_eq!(error, "script ran out of memory (limit 256 MiB)");
    assert_eq!(evaluate(script, &padded_profile(24 * MIB)).unwrap(), "{}");
}

#[test]
fn output_follows_the_size_of_the_profile() {
    let script = "function main(c) { return [c.padding, c.padding.slice(10 << 20)] }";

    let output = evaluate(script, &padded_profile(40 * MIB)).unwrap();

    assert!(output.len() > 64 * MIB, "{}", output.len());
}

#[test]
fn refuses_output_past_the_budget() {
    let error = run("function main() { return 'a'.repeat(65 << 20) }", json!({})).unwrap_err();

    assert_eq!(error, "main() output exceeds 64 MiB");
}

#[test]
fn says_memory_ran_out_when_the_profile_does_not_fit() {
    let error = evaluate_within(
        "function main(config) { return config }",
        &padded_profile(8 * MIB),
        with_memory(4 * MIB),
    )
    .unwrap_err();

    assert!(
        error.starts_with("script ran out of memory (limit 4 MiB)"),
        "{error}"
    );
}

#[test]
fn says_memory_ran_out_when_the_script_fills_it() {
    let error = evaluate_within(
        "function main() { const kept = []; while (true) kept.push({}) }",
        "{}",
        with_memory(4 * MIB),
    )
    .unwrap_err();

    assert!(
        error.starts_with("script ran out of memory (limit 4 MiB)"),
        "{error}"
    );
}

#[test]
fn says_memory_ran_out_when_the_result_cannot_be_read_back() {
    let error = evaluate_within(
        "function main() { globalThis.kept = '中'.repeat(4 << 20); return kept }",
        "{}",
        with_memory(27 * MIB),
    )
    .unwrap_err();

    assert_eq!(error, "script ran out of memory (limit 27 MiB)");
}

#[test]
fn keeps_an_error_the_script_words_like_running_out_of_memory() {
    let error = run(
        "function main() { throw new Error('out of memory') }",
        json!({}),
    )
    .unwrap_err();

    assert!(error.starts_with("out of memory\n"), "{error}");
}

#[test]
fn names_memory_when_all_that_was_thrown_is_null() {
    let error = run("function main() { throw null }", json!({})).unwrap_err();

    assert_eq!(
        error,
        "script ran out of memory (limit 256 MiB), or threw null"
    );
}

fn extension_fixture() -> Json {
    let script = include_str!("../../tests/fixtures/profile_script.js");
    let config = include_str!("../../tests/fixtures/profile_config.json");

    serde_json::from_str(&evaluate(script, config).unwrap()).unwrap()
}

#[test]
fn runs_a_profile_extension_end_to_end() {
    let result = extension_fixture();
    let proxies = result["proxies"].as_array().unwrap();
    let groups = result["proxy-groups"].as_array().unwrap();
    let rules = result["rules"].as_array().unwrap();

    assert_eq!(proxies.len(), 10);
    assert_eq!(groups.len(), 17);
    assert_eq!(rules.len(), 12);
    assert_eq!(rules.last().unwrap(), &json!("MATCH,手动选择"));
}

#[test]
fn the_extension_renames_nodes_and_rewrites_the_chains_through_them() {
    let result = extension_fixture();
    let proxies = result["proxies"].as_array().unwrap();
    let named = |name: &str| {
        proxies
            .iter()
            .find(|proxy| proxy["name"] == json!(name))
            .unwrap_or_else(|| panic!("{name} is missing"))
    };

    assert!(
        proxies
            .iter()
            .all(|proxy| proxy["name"] != json!("官网 https://example.com"))
    );
    assert_eq!(named("🇬🇧 英国 01")["dialer-proxy"], json!("🇭🇰 香港 01"));
    assert_eq!(named("🏳️ 其他 02")["dialer-proxy"], json!(null));
    assert_eq!(named("🇭🇰 香港 02 | 2x")["server"], json!("hk2.example.com"));
}

#[test]
fn the_extension_merges_dns_instead_of_replacing_it() {
    let dns = extension_fixture()["dns"].clone();

    assert_eq!(dns["enhanced-mode"], json!("fake-ip"));
    assert_eq!(dns["nameserver"], json!(["223.5.5.5", "119.29.29.29"]));
    assert_eq!(
        dns["nameserver-policy"]["+.example.com"],
        json!("223.5.5.5")
    );
    assert_eq!(dns["nameserver-policy"]["+.internal"], json!("system://"));
}

#[test]
fn says_nothing_came_back_when_main_only_changed_its_argument() {
    let result = run_profile_script(
        "test",
        b"function main(config) { config.mode = 'global' }",
        r#"{"mode":"rule"}"#,
    );

    assert_eq!(result.unwrap(), None);
}

#[test]
fn a_script_that_logs_without_end_still_finishes() {
    let result = run(
        "function main(config) { for (let i = 0; i < 100000; i++) console.log('line', i); return config }",
        json!({ "mode": "rule" }),
    )
    .unwrap();

    assert_eq!(result, json!({ "mode": "rule" }));
}
