mod chatgpt;
mod inference;
mod plan;
mod providers;
mod signin;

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
#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    service::serve().await
}
