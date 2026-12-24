fn main() {
    let core_sha256 = std::env::var("CORE_SHA256").unwrap_or_default();
    let core_name = std::env::var("CORE_NAME").unwrap_or_else(|_| "Po0ClashCore.exe".to_string());
    println!("cargo:rustc-env=CORE_SHA256={}", core_sha256);
    println!("cargo:rustc-env=CORE_NAME={}", core_name);
    let core_library = std::env::var("CORE_LIBRARY").unwrap_or_default();
    println!("cargo:rustc-env=CORE_LIBRARY={}", core_library);
    println!("cargo:rerun-if-env-changed=CORE_LIBRARY");
    println!("cargo:rerun-if-env-changed=CORE_SHA256");
    println!("cargo:rerun-if-env-changed=CORE_NAME");

    println!("cargo:rerun-if-changed=names.txt");
    let names = std::fs::read_to_string("names.txt").expect("names.txt");
    for line in names.lines() {
        assert!(line.contains('='), "not NAME=value in names.txt: {line}");
        println!("cargo:rustc-env={line}");
    }
}
