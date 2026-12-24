use concord_tsnet::Library;

#[test]
fn querying_memory_does_not_start_go() {
    assert!(Library::loaded().is_none());
    assert_eq!(concord_tsnet::runtime_bytes(), None);
    assert!(Library::loaded().is_none());
}

#[test]
fn loaded_go_reports_memory() {
    let Some(name) = option_env!("CONCORD_TSNET_LIBRARY") else {
        return;
    };
    let library = std::path::Path::new(env!("OUT_DIR")).join(name);
    if std::env::var_os("TSNET_MEMORY_TEST_CHILD").is_some() {
        assert_eq!(std::env::var_os("CONCORD_TSNET_LIB").unwrap(), library);
        Library::get().unwrap();
        assert!(concord_tsnet::runtime_bytes().is_some_and(|bytes| bytes > 0));
        return;
    }
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .env("CONCORD_TSNET_LIB", library)
        .env("TSNET_MEMORY_TEST_CHILD", "1")
        .args(["--exact", "loaded_go_reports_memory"])
        .status()
        .unwrap();
    assert!(status.success());
}
