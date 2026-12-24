#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyCommand {
    pub program: String,
    pub args: Vec<String>,
    pub optional: bool,
}

/// False on Linux, where the app runs the `plan_*` commands instead.
pub fn start_system_proxy(
    port: u32,
    bypass_domain: Vec<String>,
    pac_script: Option<String>,
) -> bool {
    crate::proxy::start(port, &bypass_domain, pac_script.as_deref())
}

pub fn stop_system_proxy() -> bool {
    crate::proxy::stop()
}

pub fn plan_start_system_proxy(
    port: u32,
    bypass_domain: Vec<String>,
    pac_script: Option<String>,
) -> Option<Vec<ProxyCommand>> {
    crate::proxy::plan_start(port, &bypass_domain, pac_script.as_deref())
}

pub fn plan_stop_system_proxy() -> Option<Vec<ProxyCommand>> {
    crate::proxy::plan_stop()
}
