use serde::Serialize;
use std::time::Duration;
use tokio::time::{Instant, sleep};

#[derive(Debug, Serialize)]
pub struct Change {
    pub changed: bool,
    pub frames: u32,
    pub elapsed_ms: u128,
}

/// # Errors
///
/// Returns the first capture error. No frames are stored after the call.
pub async fn watch<E, F: Future<Output = Result<Vec<u8>, E>> + Send>(
    mut capture: impl FnMut() -> F,
    wait: Duration,
) -> Result<Change, E> {
    let start = Instant::now();
    let wait = wait.min(Duration::from_secs(5));
    let initial = capture().await?;
    let mut frames = 1;
    let mut changed = false;
    while start.elapsed() < wait {
        sleep(Duration::from_millis(200).min(wait.saturating_sub(start.elapsed()))).await;
        let next = capture().await?;
        frames += 1;
        if next != initial {
            changed = true;
            break;
        }
    }
    Ok(Change {
        changed,
        frames,
        elapsed_ms: start.elapsed().as_millis(),
    })
}
