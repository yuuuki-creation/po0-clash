use std::collections::BTreeMap;

use concord_proto::types::{
    MitmDataType as DataType, MitmIssueKind as IssueKind, MitmUrlAction as UrlAction,
};

use crate::config::{Issue, LineEntry, ParseEnv, RawConfig, check};
use crate::script::ScriptResult;
use crate::script::testkit::{host_with, sync_program};
use crate::view::{
    BodyReplacementView, BodyRewriteView, HeaderAction, HeaderRewriteView, HeaderView,
    HostEntryView, HostsView, LineView, MapLocalView, Phase, ScriptView, ScriptViewKind,
    SourceEntryView, SourcesView, UrlRewriteView,
};

fn lines(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

fn env() -> (tempfile::TempDir, ParseEnv) {
    let home = tempfile::tempdir().unwrap();
    let resources_dir = home.path().join("resources");
    let program = || sync_program(|_| Ok(ScriptResult::default()));
    let scripts = host_with(&resources_dir, vec![("a", program()), ("b", program())]);
    let resources = crate::rules::ResourceDir::from_dir(resources_dir);
    (home, ParseEnv { resources, scripts })
}

/// Each list's views as its lines in order.
fn entries<const N: usize>(lists: [(&str, Vec<LineView>); N]) -> BTreeMap<String, Vec<LineEntry>> {
    lists
        .into_iter()
        .map(|(list, views)| {
            let entries = (0..).zip(views);
            let entries = entries.map(|(index, view)| LineEntry { index, view });
            (list.to_string(), entries.collect())
        })
        .collect()
}

#[test]
fn each_list_reads_as_its_view() {
    let (_home, env) = env();
    let raw = RawConfig {
        url_rewrite: lines(&[
            r"^https://a\.test/(.*) https://b.test/$1 302",
            r"^https://ad\.test _ reject-dict",
            r"^https://a\.test/x ^GET url-and-header https://c.test/ 307",
        ]),
        header_rewrite: lines(&[
            r"http-response ^https://a\.test header-replace-regex Set-Cookie (a)=1 $1=2",
            r"^https://a\.test request-head ^POST header-add x-token abc",
            r"^https://a\.test header-text-replace ^GET POST",
        ]),
        body_rewrite: lines(&[
            r"http-response ^https://a\.test/api ad x foo bar",
            r"http-response-jq ^https://a\.test/j '.a = 1'",
        ]),
        map_local: lines(&[
            r#"^https://a\.test/m data-type=text data="{}" status-code=404 header="X-A:1|Content-Type:application/json""#,
        ]),
        request_body_mock: lines(&[r"^https://a\.test/p data-type=tiny-gif"]),
        script: lines(&[
            "daily = type=cron, cronexp=0 8 * * *, script-path=a.js, timeout=10",
            r"http-response ^https://a\.test/x script-path=b.js, requires-body=true, tag=b",
        ]),
        ..RawConfig::default()
    };
    let validation = check(&raw, &env);
    assert!(validation.issues.is_empty(), "{:?}", validation.issues);
    let url = |pattern: &str, action, replacement: Option<&str>, request_head: Option<&str>| {
        LineView::UrlRewrite(UrlRewriteView {
            pattern: pattern.into(),
            action,
            replacement: replacement.map(Into::into),
            request_head: request_head.map(Into::into),
        })
    };
    let header = |phase, action, request_head: Option<&str>, fields: [Option<&str>; 4]| {
        let [name, value, regex, replacement] = fields.map(|field| field.map(String::from));
        LineView::HeaderRewrite(HeaderRewriteView {
            phase,
            pattern: r"^https://a\.test".into(),
            request_head: request_head.map(Into::into),
            response_head: None,
            action,
            name,
            value,
            regex,
            replacement,
        })
    };
    let body = |pattern: &str, replacements: &[(&str, &str)], jq: Option<&str>| {
        LineView::BodyRewrite(BodyRewriteView {
            phase: Phase::Response,
            pattern: pattern.into(),
            request_head: None,
            response_head: None,
            replacements: replacements
                .iter()
                .map(|(regex, replacement)| BodyReplacementView {
                    regex: regex.to_string(),
                    replacement: replacement.to_string(),
                })
                .collect(),
            jq: jq.map(Into::into),
        })
    };
    let header_view = |name: &str, value: &str| HeaderView {
        name: name.into(),
        value: value.into(),
    };
    let script = |name: &str, kind, path: &str, timeout_ms| ScriptView {
        name: name.into(),
        kind,
        path: path.into(),
        pattern: None,
        request_head: None,
        response_head: None,
        cronexp: None,
        event: None,
        requires_body: false,
        binary_body: false,
        max_size: None,
        timeout_ms,
    };
    let want = [
        (
            "url-rewrite",
            vec![
                url(
                    r"^https://a\.test/(.*)",
                    UrlAction::Redirect302,
                    Some("https://b.test/$1"),
                    None,
                ),
                url(r"^https://ad\.test", UrlAction::RejectDict, None, None),
                url(
                    r"^https://a\.test/x",
                    UrlAction::Redirect307,
                    Some("https://c.test/"),
                    Some("^GET"),
                ),
            ],
        ),
        (
            "header-rewrite",
            vec![
                header(
                    Phase::Response,
                    HeaderAction::HeaderReplaceRegex,
                    None,
                    [Some("Set-Cookie"), None, Some("(a)=1"), Some("$1=2")],
                ),
                header(
                    Phase::Request,
                    HeaderAction::HeaderAdd,
                    Some("^POST"),
                    [Some("X-Token"), Some("abc"), None, None],
                ),
                header(
                    Phase::Request,
                    HeaderAction::HeaderTextReplace,
                    None,
                    [None, None, Some("^GET"), Some("POST")],
                ),
            ],
        ),
        (
            "body-rewrite",
            vec![
                body(
                    r"^https://a\.test/api",
                    &[("ad", "x"), ("foo", "bar")],
                    None,
                ),
                body(r"^https://a\.test/j", &[], Some(".a = 1")),
            ],
        ),
        (
            "map-local",
            vec![LineView::MapLocal(MapLocalView {
                pattern: r"^https://a\.test/m".into(),
                request_head: None,
                data_type: DataType::Text,
                data: "{}".into(),
                status: Some(404),
                headers: vec![
                    header_view("X-A", "1"),
                    header_view("Content-Type", "application/json"),
                ],
                content_type: "application/json".into(),
            })],
        ),
        (
            "request-body-mock",
            vec![LineView::MapLocal(MapLocalView {
                pattern: r"^https://a\.test/p".into(),
                request_head: None,
                data_type: DataType::TinyGif,
                data: String::new(),
                status: None,
                headers: Vec::new(),
                content_type: "image/gif".into(),
            })],
        ),
        (
            "script",
            vec![
                LineView::Script(ScriptView {
                    cronexp: Some("0 8 * * *".into()),
                    ..script("daily", ScriptViewKind::Cron, "a.js", 10000)
                }),
                LineView::Script(ScriptView {
                    pattern: Some(r"^https://a\.test/x".into()),
                    requires_body: true,
                    ..script("b", ScriptViewKind::HttpResponse, "b.js", 5000)
                }),
            ],
        ),
    ];
    assert_eq!(validation.views, entries(want));
}

#[test]
fn a_line_whose_items_partly_apply_has_a_view_and_an_issue() {
    let (_home, env) = env();
    let raw = RawConfig {
        hostname: lines(&[
            "a.test, bad host, -[::1]:8443",
            "bad host, -c.test:99999",
            "# note",
            "*.b.test:443",
        ]),
        client_source_address: lines(&["10.0.0.0/8, lan, 192.168.0.1", "-192.168.1.2"]),
        ..RawConfig::default()
    };
    let validation = check(&raw, &env);
    let issue = |index, message: &str| Issue {
        index,
        kind: IssueKind::Invalid,
        message: message.into(),
    };
    let bad_host = "\"bad host\": unsupported character U+0020";
    let issues = [
        (
            "hostname".to_string(),
            vec![
                issue(0, bad_host),
                issue(
                    1,
                    &format!("{bad_host}\n\"-c.test:99999\": invalid port \"99999\""),
                ),
            ],
        ),
        (
            "client-source-address".to_string(),
            vec![issue(0, "invalid address or CIDR \"lan\"")],
        ),
    ];
    assert_eq!(validation.issues, issues.into());
    let host = |host: &str, port, exclude, reason: Option<&str>| HostEntryView {
        host: host.into(),
        port,
        exclude,
        reason: reason.map(Into::into),
    };
    let hosts = |entries| LineView::Hosts(HostsView { entries });
    let source = |network: &str, exclude| {
        LineView::Sources(SourcesView {
            entries: vec![SourceEntryView {
                network: network.into(),
                exclude,
            }],
        })
    };
    let unsupported = Some("unsupported character U+0020");
    let entry = |index, view| LineEntry { index, view };
    let views = [
        (
            "hostname".to_string(),
            vec![
                entry(
                    0,
                    hosts(vec![
                        host("a.test", None, false, None),
                        host("bad host", None, false, unsupported),
                        host("::1", Some(8443), true, None),
                    ]),
                ),
                entry(
                    1,
                    hosts(vec![
                        host("bad host", None, false, unsupported),
                        host("c.test:99999", None, true, Some("invalid port \"99999\"")),
                    ]),
                ),
                entry(3, hosts(vec![host("*.b.test", Some(443), false, None)])),
            ],
        ),
        (
            "client-source-address".to_string(),
            vec![
                entry(0, source("10.0.0.0/8", false)),
                entry(1, source("192.168.1.2/32", true)),
            ],
        ),
    ];
    assert_eq!(validation.views, views.into());
}

#[test]
fn only_the_display_index_saturates_on_a_partly_applied_line() {
    let (_home, env) = env();
    let mut def = concord_config::MitmDef::read(&RawConfig {
        hostname: lines(&["a.test, bad host"]),
        ..RawConfig::default()
    });
    def.hostname[0].index = usize::MAX;
    let candidate = crate::config::PreparedCandidate::prepare(def, &env, &Default::default());
    assert_eq!(candidate.validation.views["hostname"][0].index, u32::MAX);
    assert_eq!(candidate.validation.issues["hostname"][0].index, u32::MAX);
    assert_eq!(
        candidate.compiled.applied.section_errors()[0].line,
        usize::MAX
    );
}

#[test]
fn every_line_error_keeps_its_wire_kind() {
    use concord_config::mitm::IssueKind::*;
    for (kind, name) in [
        (Syntax, "syntax"),
        (Missing, "missing"),
        (Unknown, "unknown"),
        (Unsupported, "unsupported"),
        (Invalid, "invalid"),
        (Pattern, "pattern"),
        (Jq, "jq"),
        (Resource, "resource"),
        (Script, "script"),
    ] {
        assert_eq!(
            serde_json::to_value(crate::view::issue_kind(kind)).unwrap(),
            name
        );
    }
}

#[test]
fn a_script_view_names_it_as_the_tasks_do() {
    let (_home, env) = env();
    let raw = RawConfig {
        enable: true,
        script: lines(&[
            r#"cron "0 8 * * *" script-path=a.js"#,
            "named = type=generic, script-path=b.js",
        ]),
        ..RawConfig::default()
    };
    let names: Vec<String> = check(&raw, &env).views["script"]
        .iter()
        .map(|entry| match &entry.view {
            LineView::Script(script) => script.name.clone(),
            other => panic!("not a script: {other:?}"),
        })
        .collect();
    let candidate = crate::config::PreparedCandidate::prepare(
        concord_config::MitmDef::read(&raw),
        &env,
        &std::collections::HashMap::new(),
    );
    let errors = candidate.compiled.applied.errors(true);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(names, candidate.compiled.config.script_names());
}
