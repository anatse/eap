use agent_controller::RuntimeConfig;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt::init();
    let config = RuntimeConfig::from_env().unwrap_or_else(|error| panic!("{error}"));
    let result = if config.controller.enabled {
        let brokers =
            std::env::var("APP_KAFKA_BROKERS").unwrap_or_else(|_| "127.0.0.1:9092".into());
        agent_controller::run_event_loop(config, &brokers).await
    } else {
        agent_controller::run_until_shutdown(config)
            .await
            .map_err(Into::into)
    };
    if let Err(error) = result {
        panic!("agent controller failed: {error}");
    }
}
