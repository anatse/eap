#[path = "../worker.rs"]
mod worker;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt::init();
    let result = worker::WorkerConfig::from_env()
        .and_then(worker::Worker::new)
        .map_err(|error| async move {
            tracing::error!(%error, "managed worker configuration failed");
            error
        });
    let result = match result {
        Ok(worker) => worker.run().await,
        Err(error) => Err(error.await),
    };
    if let Err(error) = result {
        eprintln!(
            "{}",
            serde_json::json!({
                "event": "failed",
                "error": error.to_string()
            })
        );
        std::process::exit(1);
    }
}
