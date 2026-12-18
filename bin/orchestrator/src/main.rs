fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    println!("orchestrator {}", env!("CARGO_PKG_VERSION"));
}
