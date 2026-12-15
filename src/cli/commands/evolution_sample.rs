//! Small, deterministic interface between a local evaluation harness and JCode.
//! No session or agent. Use the same native transport as an explicit run.
use std::io::Read;
use std::time::Duration;

use anyhow::{Result, bail, ensure};
use futures::StreamExt;
use serde::Deserialize;

use crate::cli::{compatible_runtime, provider_init::ProviderChoice};
use crate::message::{Message, StreamEvent};

const MODEL: &str = "hy4-flash";
const MAX_BYTES: usize = 32768;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sample {
    system: String,
    prompt: String,
}

#[derive(Default)]
struct Answer {
    text: String,
    reported: Option<String>,
    done: bool,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
}

impl Answer {
    fn push(&mut self, ev: StreamEvent) -> Result<()> {
        match ev {
            StreamEvent::ResolvedModel { model } => {
                // Refuse to treat the configured model as attribution.
                ensure!(
                    model == MODEL,
                    "unexpected model reported by OpenCode Go: {model:?}"
                );
                self.reported = Some(model);
            }
            StreamEvent::TextDelta(text) => {
                ensure!(
                    !self.done && self.text.len() + text.len() <= MAX_BYTES,
                    "invalid text stream"
                );
                self.text.push_str(&text);
            }
            StreamEvent::RetryRollback { .. } => *self = Self::default(),
            StreamEvent::TokenUsage {
                input_tokens,
                output_tokens,
                ..
            } => {
                self.input_tokens = input_tokens.or(self.input_tokens);
                self.output_tokens = output_tokens.or(self.output_tokens);
            }
            StreamEvent::MessageEnd { stop_reason } => {
                ensure!(
                    matches!(
                        stop_reason.as_deref(),
                        Some("stop" | "end_turn" | "completed")
                    ),
                    "sample incomplete: {stop_reason:?}"
                );
                self.done = true;
            }
            StreamEvent::Error { .. } => bail!("sample provider returned an error"),
            StreamEvent::ToolUseStart { .. }
            | StreamEvent::ToolResult { .. }
            | StreamEvent::GeneratedImage { .. } => bail!("only text samples allowed"),
            _ => {}
        }
        Ok(())
    }

    fn result(self) -> Result<serde_json::Value> {
        ensure!(
            self.done && !self.text.trim().is_empty(),
            "sample ended without a complete answer"
        );
        ensure!(
            self.reported.as_deref() == Some(MODEL),
            "provider did not report the resolved sample model"
        );
        Ok(serde_json::json!({
            "provider":"opencode-go", "model": MODEL, "resolved_model": self.reported,
            "text": self.text, "input_tokens": self.input_tokens, "output_tokens": self.output_tokens
        }))
    }
}

pub(in crate::cli) async fn run_evolution_sample() -> Result<()> {
    for var in [
        "JCODE_NAMED_PROVIDER_PROFILE",
        "JCODE_PROVIDER_PROFILE_NAME",
        "JCODE_PROVIDER_PROFILE_ACTIVE",
    ] {
        ensure!(
            jcode_env::var_os(var).is_none(),
            "sample profile override refused"
        );
    }
    let mut data = Vec::new();
    std::io::stdin()
        .lock()
        .take((MAX_BYTES + 1) as u64)
        .read_to_end(&mut data)?;
    ensure!(data.len() <= MAX_BYTES, "sample too large");
    let sample: Sample = serde_json::from_slice(&data)?;
    ensure!(
        !sample.system.trim().is_empty() && !sample.prompt.trim().is_empty(),
        "empty sample"
    );
    let result = tokio::time::timeout(Duration::from_secs(90), async {
        let provider =
            compatible_runtime::init_compatible_runtime(&ProviderChoice::OpencodeGo, &|_| {})
                .await?;
        provider.set_model(MODEL)?;
        // Only this isolated process. Normal turns keep the user's effort
        // setting. In particular a tiny choice must not consume a full
        // high-effort reasoning budget before returning its label.
        if provider.available_efforts().contains(&"none") {
            provider.set_reasoning_effort("none")?;
        }
        ensure!(
            provider.runtime_display_name() == "OpenCode Go" && provider.model() == MODEL,
            "sample provider or model mismatch"
        );
        let mut answer = Answer::default();
        let mut events = provider
            .complete(&[Message::user(&sample.prompt)], &[], &sample.system, None)
            .await?;
        while let Some(event) = events.next().await {
            answer.push(event?)?;
        }
        answer.result()
    })
    .await??;
    println!("{result}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn end() -> StreamEvent {
        StreamEvent::MessageEnd {
            stop_reason: Some("stop".into()),
        }
    }

    #[test]
    fn sample_requires_upstream_attribution_and_rejects_replacement() {
        let mut a = Answer::default();
        a.push(StreamEvent::TextDelta("ok".into())).unwrap();
        a.push(end()).unwrap();
        assert!(a.result().is_err());
        let mut b = Answer::default();
        b.push(StreamEvent::ResolvedModel {
            model: MODEL.into(),
        })
        .unwrap();
        assert!(
            b.push(StreamEvent::ResolvedModel {
                model: "fallback".into()
            })
            .is_err()
        );
        assert!(
            b.push(StreamEvent::ToolUseStart {
                id: "1".into(),
                name: "edit".into()
            })
            .is_err()
        );
        assert!(
            b.push(StreamEvent::MessageEnd {
                stop_reason: Some("length".into())
            })
            .is_err()
        );
    }

    #[test]
    fn sample_drops_failed_attempt_and_thinking() {
        let mut a = Answer::default();
        a.push(StreamEvent::TextDelta("partial".into())).unwrap();
        a.push(StreamEvent::RetryRollback { attempt: 1, max: 2 })
            .unwrap();
        a.push(StreamEvent::ResolvedModel {
            model: MODEL.into(),
        })
        .unwrap();
        a.push(StreamEvent::ThinkingDelta("hidden".into())).unwrap();
        a.push(StreamEvent::TextDelta("ok".into())).unwrap();
        a.push(end()).unwrap();
        assert_eq!(a.result().unwrap()["text"], "ok");
    }
}
