//! Read-only operator evidence. No arbitrary page strings in the report. An
//! audit is a sample of geometry, never authority or proof of a user's task.
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub(crate) const SCRIPT: &str = concat!("return ", include_str!("browser_audit.js"));
pub(crate) const PREFIX: &str = "JCODE_UI_AUDIT ";

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Problem {
    WrongControl,
    Covered,
    Clipped,
    OutsideGroup,
    Cropped,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    A,
    Button,
    Textarea,
    Input,
    Label,
    Select,
    Summary,
    Form,
    Article,
    Fieldset,
    Control,
    Other,
    None,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Issue {
    reason: Problem,
    n: u16,
    target: Kind,
    by: Kind,
    #[serde(rename = "box")]
    bounds: [i32; 4],
    px: i32,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Report {
    v: u8,
    pub viewport: [u32; 2],
    pub(crate) checked: u16,
    pub hit: u16,
    deferred: u16,
    pub blocked: u16,
    pub warnings: u16,
    pub partial: bool,
    issues: Vec<Issue>,
}

impl Report {
    fn valid(&self) -> bool {
        self.v == 1
            && self.viewport.iter().all(|n| *n > 0)
            && self.checked <= 256
            && self.warnings <= 512
            && self.issues.len() <= 8
            && self
                .issues
                .iter()
                .all(|i| i.n < 768 && i.bounds[2] >= 0 && i.bounds[3] >= 0 && i.px >= 0)
            && (self.blocked > 0)
                == self.issues.iter().any(|i| {
                    matches!(
                        i.reason,
                        Problem::WrongControl | Problem::Covered | Problem::Clipped
                    )
                })
            && u32::from(self.checked)
                == u32::from(self.hit) + u32::from(self.deferred) + u32::from(self.blocked)
            && (self.checked > 0 || self.partial)
            && (self.blocked == 0 && self.warnings == 0) == self.issues.is_empty()
    }

    pub(crate) fn from_bridge(result: &Value) -> Option<Self> {
        let v = result.get("result").unwrap_or(result);
        let report: Self = if let Some(s) = v.as_str() {
            if s.len() > 4096 {
                return None;
            }
            serde_json::from_str(s).ok()?
        } else {
            Self::deserialize(v).ok()?
        };
        report.valid().then_some(report)
    }

    pub(crate) fn from_line(line: &str) -> Option<Self> {
        let s = line.strip_prefix(PREFIX)?;
        if s.len() > 4096 {
            return None;
        }
        let report: Self = serde_json::from_str(s).ok()?;
        report.valid().then_some(report)
    }

    pub(crate) fn render(&self) -> String {
        let note = if self.blocked > 0 {
            "Blocked centers. Inspect collisions and clipped ancestors. Reproduce from a fresh view with normal scrolling before accepting."
        } else if self.warnings > 0 {
            "Check bounds and label cropping in the screenshot."
        } else {
            "Center sample only. Deferred targets need normal scrolling and another hit test."
        };
        format!(
            "{PREFIX}{}\n{note}",
            serde_json::to_string(self).expect("typed geometry")
        )
    }
}
