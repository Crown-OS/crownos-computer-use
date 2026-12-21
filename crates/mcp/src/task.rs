use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::time::Duration;
use tokio::time::{Instant, sleep_until};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Mode {
    #[default]
    Operate,
    Guide,
}

#[derive(Debug, Default)]
pub(crate) struct Task {
    mode: Mode,
    interval: Duration,
    last_action: Option<Instant>,
}

impl Task {
    pub(crate) const fn new(mode: Mode, pace_ms: u64) -> Result<Self, &'static str> {
        if pace_ms > 2000 {
            return Err("pace_ms must be between 0 and 2000");
        }
        Ok(Self {
            mode,
            interval: Duration::from_millis(pace_ms),
            last_action: None,
        })
    }

    pub(crate) async fn before_action(
        &mut self,
        tool: &str,
        args: &Map<String, Value>,
    ) -> Result<(), &'static str> {
        let highlight = tool == "act"
            && matches!(
                args.get("action")
                    .and_then(|value| value.get("action"))
                    .and_then(Value::as_str),
                Some("highlight" | "clear_highlight")
            );
        self.permit(highlight).await
    }

    pub(crate) async fn permit(&mut self, highlight: bool) -> Result<(), &'static str> {
        if self.mode == Mode::Guide && !highlight {
            return Err(
                "Guide mode allows reads and browser highlights only. Change to operate only if the user requests an edit.",
            );
        }
        if !self.interval.is_zero()
            && let Some(previous) = self.last_action
        {
            sleep_until(previous + self.interval).await;
        }
        self.last_action = Some(Instant::now());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn guide_rejects_edits_and_accepts_only_browser_marks() -> anyhow::Result<()> {
        let mut task = Task::new(Mode::Guide, 0).map_err(anyhow::Error::msg)?;
        let mut args = Map::new();
        for tool in [
            "launch",
            "open_url",
            "close",
            "make_hidden",
            "type_secret",
            "act",
        ] {
            assert!(task.before_action(tool, &args).await.is_err());
        }
        args.insert("action".into(), json!({"action":"click"}));
        assert!(task.before_action("act", &args).await.is_err());
        args.insert("action".into(), json!({"action":"highlight"}));
        assert!(task.before_action("act", &args).await.is_ok());
        assert!(task.before_action("close", &args).await.is_err());
        assert!(Task::new(Mode::Operate, 2001).is_err());
        Ok(())
    }
}
