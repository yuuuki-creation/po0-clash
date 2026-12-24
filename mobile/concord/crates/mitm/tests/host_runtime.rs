//! `ScriptResult` is what a host's own `ScriptRuntime` returns, so it is built outside the crate.

use concord_mitm::ScriptResult;

#[test]
fn a_host_runtime_builds_a_script_result_by_its_fields() {
    let whole = ScriptResult {
        url: String::new(),
        status: 200,
        header: None,
        body: Some(b"x".to_vec()),
        trailers: None,
        response: None,
        abort: false,
        value: Vec::new(),
    };
    let partial = ScriptResult {
        abort: true,
        ..ScriptResult::default()
    };
    assert!(whole.body.is_some() && partial.abort);
}
