use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tokio::task::JoinHandle;

use super::client::CdpClient;
use crate::error::SourceError;

/// Use the inspector layer so guidance does not change the page or move focus.
pub(super) async fn show(
    client: Arc<CdpClient>,
    session: String,
    node: u64,
) -> Result<JoinHandle<()>, SourceError> {
    client.send("DOM.enable", json!({}), Some(&session)).await?;
    client
        .send("Overlay.enable", json!({}), Some(&session))
        .await?;
    client
        .send(
            "Overlay.highlightNode",
            json!({
                "backendNodeId": node,
                "highlightConfig": {
                    "contentColor": {"r": 40, "g": 130, "b": 255, "a": 0.18},
                    "contentOutlineColor": {"r": 40, "g": 130, "b": 255, "a": 1.0},
                    "showInfo": false
                }
            }),
            Some(&session),
        )
        .await?;
    Ok(tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(5)).await;
        let _ = hide(&client, &session).await;
    }))
}

pub(super) async fn hide(client: &CdpClient, session: &str) -> Result<(), SourceError> {
    client
        .send("Overlay.hideHighlight", json!({}), Some(session))
        .await?;
    Ok(())
}
