mod automation;
mod chatgpt;
mod doctor;
mod inference;
mod jobs;
mod mcp;
mod pair;
mod plan;
mod plugins;
mod providers;
mod signin;

#[expect(
    clippy::disallowed_methods,
    reason = "Backend credentials must never follow redirects, including same-host redirects"
)]
fn client() -> Result<reqwest::Client, String> {
    use std::time::Duration;
    let _ = rustls::crypto::ring::default_provider().install_default();
    let builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .read_timeout(Duration::from_secs(120))
        .connect_timeout(Duration::from_secs(10))
        .user_agent(concat!("AgentXCode/", env!("CARGO_PKG_VERSION")));
    // The JVM-based platform verifier is unavailable in a standalone Termux process.
    #[cfg(target_os = "android")]
    let builder = builder.tls_certs_only(
        webpki_root_certs::TLS_SERVER_ROOT_CERTS
            .iter()
            .map(|cert| reqwest::Certificate::from_der(cert.as_ref()).expect("pinned root certificate")),
    );
    builder.build().map_err(|e| e.to_string())
}
mod routes;
mod service;
mod session;
mod skills;
mod terminal;
mod vcs;
mod worktree;
#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn run_service() -> Result<(), Box<dyn std::error::Error>> {
    service::serve().await
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(unix)]
    if std::env::args_os().nth(1).is_some_and(|a| a == "--agentxcode-pty-child") {
        return Err(terminal::run_child().into());
    }
    if std::env::args_os().nth(1).is_some_and(|arg| arg == "doctor") {
        doctor::run();
        return Ok(());
    }
    run_service()
}
