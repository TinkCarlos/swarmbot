// Opt in only on hosts with the desktop dependencies. The existing daemon must
// have shut down before Electron opens the same isolated database.
pub fn verify(data: &std::path::Path, scenario: &str) {
    if std::env::var("SWARM_PHASE4_DESKTOP").as_deref() != Ok("1") {
        return;
    }
    let status = std::process::Command::new("node")
        .arg("tests/integration/swarm/run.mjs")
        .arg(data)
        .arg(scenario)
        .arg(env!("CARGO_BIN_EXE_swarmbot"))
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/desktop"))
        .status()
        .expect("run the isolated desktop contract");
    assert!(status.success(), "desktop contract failed for {scenario}");
}
