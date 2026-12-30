use adapter_transport_ws::{
    harness_llm_router, EnvHttpDebugCallback, HarnessLlmBridge, HarnessLlmBridgeConfig,
};
use axum::Router;
use domain::DebugCallbackPort;
use std::sync::Arc;
use tokio::net::TcpListener;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,harness_llm_bridge=debug,adapter_transport_ws=debug".into()),
        )
        .init();

    let bind_addr =
        std::env::var("HARNESS_LLM_BRIDGE_ADDR").unwrap_or_else(|_| "127.0.0.1:17422".into());
    let mut cfg = HarnessLlmBridgeConfig::from_env();
    if cfg.public_base_url.is_none() {
        cfg.public_base_url = Some(format!("http://{bind_addr}/harness-llm"));
    }

    let debug_cb: Arc<dyn DebugCallbackPort> = Arc::new(EnvHttpDebugCallback::from_env());
    let bridge = Arc::new(HarnessLlmBridge::new(cfg).with_debug_callback(debug_cb));

    // Mount both at root (`/v1/chat/completions`, `/respond/{id}`, `/routes`) and under `/harness-llm/*`
    // so both `http://127.0.0.1:17422/v1` and `http://127.0.0.1:17422/harness-llm/v1` work identically.
    let app = Router::new()
        .merge(harness_llm_router(bridge.clone()))
        .nest("/harness-llm", harness_llm_router(bridge));

    let listener = TcpListener::bind(&bind_addr).await?;
    tracing::info!(
        %bind_addr,
        "Standalone Harness-in-the-Loop LLM Bridge listening on http://{bind_addr}/v1/chat/completions"
    );

    tokio::select! {
        res = axum::serve(listener, app) => {
            res?;
        }
        _ = tokio::signal::ctrl_c() => {
            tracing::info!("Shutdown signal received; stopping Harness LLM Bridge.");
        }
    }
    Ok(())
}
