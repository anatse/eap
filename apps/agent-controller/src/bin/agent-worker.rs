#[path = "../worker.rs"]
mod worker;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt::init();
    let result = match worker::WorkerConfig::from_env().and_then(worker::Worker::new) {
        Ok(worker) => worker.run().await,
        Err(error) => Err(error),
    };
    if let Err(error) = result {
        eprintln!(
            "{}",
            serde_json::json!({
                "event": "failed",
                "error": format!("{error:#}")
            })
        );
        std::process::exit(1);
    }
}
