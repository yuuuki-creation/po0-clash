use super::*;

#[test]
fn a_saved_header_reads_back_as_it_was_written() {
    let dir = tempfile::tempdir().unwrap();
    let home = Arc::new(HomeDir::new(dir.path()));
    let (body, _) = write_body(
        &home,
        Content {
            profile: b"mode: rule\n".to_vec(),
            ..Content::default()
        },
    )
    .unwrap();
    let unsaved = SavedController {
        secret: None,
        ..SavedController::default()
    };
    let mut header = Header::new(
        &CoreOptions::default(),
        unsaved,
        BTreeMap::from([("G".to_owned(), "DIRECT".to_owned())]),
    );
    header.body = Some(body.clone());
    assert_eq!(save_header(&home, &header).unwrap(), Durable::Yes);
    assert_eq!(read_header(&home).unwrap(), header);
    assert_eq!(read_body(&home, &body).unwrap().profile, b"mode: rule\n");
}

const OLD_FULL: &str = concat!(
    r#"{"version":1,"outcome":"accepted","settings":{"general":{"#,
    r#""tun":{"enable":true,"device":"utun9","autoRoute":false},"allowLan":true,"#,
    r#""bindAddress":"192.168.1.2","lanAllowedIps":["192.168.0.0/16","fd00::/8"],"#,
    r#""lanDisallowedIps":["192.168.1.1/32"],"mixedPort":7890,"findProcessMode":"always","#,
    r#""mode":"global","logLevel":"warning","ipv6":true,"tcpConcurrent":true,"#,
    r#""unifiedDelay":false,"authentication":["user:pass"],"geoAutoUpdate":true,"#,
    r#""geoUpdateInterval":12,"geoxUrl":{"mmdb":"https://example.com/country.mmdb"}},"#,
    r#""options":{"testUrl":"https://example.com/204","skipCertVerify":true,"#,
    r#""delayTestTimeout":3000,"mitmCapture":true,"memoryWatchdog":true,"#,
    r#""memoryLimit":268435456,"memorySafetyMargin":16777216,"memoryReportOnly":false},"#,
    r#""controller":{"address":"127.0.0.1:9090","allowOrigins":["http://board"],"#,
    r#""allowPrivateNetwork":false}},"selection":{"G":"DIRECT"},"#,
    r#""inbound":{"tcp":[22,8080],"udp":[53]}}"#,
);

const OLD_BARE: &str = concat!(
    r#"{"version":1,"outcome":"accepted","settings":{"general":{},"#,
    r#""options":{"skipCertVerify":false,"delayTestTimeout":0,"mitmCapture":false},"#,
    r#""controller":{"address":"","allowOrigins":["*"],"allowPrivateNetwork":true}},"#,
    r#""selection":{},"inbound":{"tcp":[],"udp":[]}}"#,
);

#[test]
fn a_header_an_older_core_wrote_is_written_again_byte_for_byte() {
    for written in [OLD_FULL, OLD_BARE] {
        let header: Header = serde_json::from_str(written).unwrap();
        assert_eq!(serde_json::to_string(&header).unwrap(), written);
    }
}

#[test]
fn a_fresh_header_is_written_as_an_older_core_wrote_it_without_the_trusted_ca() {
    let trusted = CoreOptions {
        mitm_trusted_ca: Some("CA".to_owned()),
        ..CoreOptions::default()
    };
    let mut header = Header::new(&trusted, SavedController::default(), BTreeMap::new());
    assert_eq!(header.settings.options, CoreOptions::default());
    assert_eq!(serde_json::to_string(&header).unwrap(), OLD_BARE);
    header.settings.options = trusted;
    assert_eq!(serde_json::to_string(&header).unwrap(), OLD_BARE);
}

#[test]
fn a_saved_value_that_does_not_read_makes_the_header_damaged() {
    let dir = tempfile::tempdir().unwrap();
    let home = HomeDir::new(dir.path());
    for (from, to) in [
        (r#""general":{}"#, r#""general":{"mode":"bogus"}"#),
        (r#""general":{}"#, r#""general":{"logLevel":"bogus"}"#),
        (
            r#""general":{}"#,
            r#""general":{"findProcessMode":"bogus"}"#,
        ),
        (
            r#""general":{}"#,
            r#""general":{"lanAllowedIps":["10.0.0.0/8","bogus"]}"#,
        ),
        (
            r#""general":{}"#,
            r#""general":{"lanDisallowedIps":["bogus"]}"#,
        ),
        (r#""options":{"#, r#""options":{"testUrl":" ","#),
    ] {
        std::fs::write(dir.path().join(HEADER), OLD_BARE.replace(from, to)).unwrap();
        let Err(Unreadable::Damaged(reason)) = read_header(&home) else {
            panic!("{to} reads");
        };
        assert!(reason.contains("does not read"), "{to}: {reason}");
    }
}

#[test]
fn a_saved_value_reads_whatever_its_case_and_is_written_again_as_the_core_writes_it() {
    let written = OLD_BARE.replace(
        r#""general":{}"#,
        r#""general":{"mode":"GLOBAL","lanAllowedIps":["FD00::/8"]}"#,
    );
    let header: Header = serde_json::from_str(&written).unwrap();
    let general = &header.settings.general;
    assert_eq!(general.mode, Some(concord_common::TunnelMode::Global));
    assert_eq!(
        serde_json::to_string(general).unwrap(),
        r#"{"lanAllowedIps":["fd00::/8"],"mode":"global"}"#
    );
}
