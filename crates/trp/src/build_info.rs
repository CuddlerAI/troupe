use troupe_contract::params::ControlInfo;

pub fn identity() -> ControlInfo {
    ControlInfo {
        control_version: env!("CARGO_PKG_VERSION").into(),
        contract_version: troupe_contract::openrpc::version().into(),
        build_commit: Some(env!("TROUPE_BUILD_COMMIT").into()),
        build_channel: Some(env!("TROUPE_BUILD_CHANNEL").into()),
        control_machine_id: None,
        control_host_name: None,
        connected_other_clients: None,
        import_links_problem: None,
    }
}

pub fn version() -> String {
    format!(
        "{}+{}.{}.{}",
        env!("CARGO_PKG_VERSION"),
        env!("TROUPE_BUILD_COMMIT"),
        env!("TROUPE_BUILD_CHANNEL"),
        troupe_contract::openrpc::version().trim_start_matches("sha256:"),
    )
}
