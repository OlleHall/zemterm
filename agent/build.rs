//! `ZEMTERM_AGENT_BUILD`: when the agent was built, so that a server is only replaced by a
//! newer agent (see `server::should_upgrade`).

fn main() {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    println!("cargo:rustc-env=ZEMTERM_AGENT_BUILD={now}");
    for p in [
        "src",
        "../src/proto.rs",
        "../src/pty.rs",
        "../src/screen.rs",
        "../src/inbox.rs",
        "../src/encoding.rs",
        "../src/lang.rs",
        "../src/queue.rs",
    ] {
        println!("cargo:rerun-if-changed={p}");
    }
}
