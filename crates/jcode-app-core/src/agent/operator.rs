//! Bounded hints for end-to-end UI work. No page text can become an instruction.
//! Missing signals merit one follow-up, never authorization or a success claim.
use super::any;
use crate::tool::ui_audit::Report;
use serde_json::Value;

pub(super) fn continuous(r: &str) -> bool {
    any(
        r,
        "по очереди|подряд|не сбрасыва|последовательно|в одном открытии|за один проход|от и до|без перезагруз|от начала до конца|не перезагружа|one after another|without reloading|without resetting|in sequence|in a single run|end-to-end",
    )
}

pub(super) fn requested(r: &str) -> bool {
    if any(
        r,
        "только скрин|скриншот без|только рисун|только картин|по скриншоту|только дизайн|без запуска|не нажимай|без нажат|не кликай|не открывай|не запускай|без кликов|screenshot only|do not click|don't click|do not run|without running|without clicking|только опиши|на словах",
    ) {
        return false;
    }
    let widget = any(
        r,
        "интерфейс|кнопк|форму|форме|формы|вёрстк|верстк|виджет|в окне|панел|кликом|frontend|web page|webpage|button|layout|dialog|user flow|dashboard|website|interface|checkout| ui ",
    ) || r.starts_with("ui ");
    let page = any(
        r,
        "страницу|этой страниц|эту страниц|этой странич|страничку|веб-страниц|страниц сайта|этом сайте|сайт ",
    ) && !any(
        r,
        "файл|печат|лист|pdf|pdf-|скриншот|документ|количество страниц|поиск|источник",
    );
    let surface = widget || page;
    let contextual = surface || any(r, "страниц|сайт|экран|расширени|пользовател|screen ");
    let problem = any(
        r,
        "неюзаб|неюзпб|не юзаб|невозможно пользова|неудобн|пользоваться нельз|перекрыва|наезжа|наезж|не помеща|не влеза|всё поломано|все поломано|не прокручи|не докрути|обрезает|unusable|misclick|overlapping|can't scroll|off-screen",
    );
    let experience = any(
        r,
        "юзерэксп|юзер эксп|юзабил|юзабел|юзабл|пользовательск|как пользоват|as a user|user experience|usability| ux |user flow",
    );
    let exercise = any(
        r,
        "смоделир|пройди|проверь|проверить|протест|прогони|пройтись|от и до|покликай|потык|прогоним|весь путь|по шагам|на каждом шаг|exercise |test the |verify the |try the |walk through",
    );
    let edit = any(
        r,
        "передел|сделай|поправ|почин|исправ|пересоб|собер|нормально соб|построй|реализ|разработай|доработ|переверста|додел|перерис|сверста|улучш|redesign|rebuild|fix |repair |implement |improve |build a ",
    );
    (contextual || experience) && problem
        || edit && (surface || any(r, "юзаб|юзерэксп|usability| ux "))
        || exercise
            && (experience
                || surface
                    && any(
                        r,
                        "сценари|сквозн|путь|работу|удоб|от и до|от начала|клика|нажат|по шаг|все шаг|на каждом шаг|end to end|end-to-end|click|workflow",
                    ))
}

#[derive(Default)]
pub(super) struct Observation {
    pub image_file: bool,
    pub web_sample: bool,
    report: bool,
    tab: Option<i64>,
    physical: bool,
    assertion: bool,
}

impl Observation {
    pub(super) fn probe(kind: &str, cmd: &str, args: &Value, command: bool, source: bool) -> Self {
        let (op, args) = if matches!(kind, "mcp" | "mcp_call")
            && args["server"] == "ui-fast"
            && (kind == "mcp_call" || args["action"] == "call")
        {
            (args["tool"].as_str().unwrap_or(""), &args["arguments"])
        } else {
            (kind.rsplit("__").next().unwrap_or(kind), args)
        };
        let action = args["action"].as_str().unwrap_or("");
        let image_file = matches!(
            op,
            "read" | "view" | "read_file" | "file_read" | "view_image"
        ) && ["file_path", "filePath", "path"]
            .iter()
            .filter_map(|&k| args[k].as_str())
            .any(|s| {
                s.rsplit_once('.').is_some_and(|(_, ext)| {
                    matches!(
                        ext.to_ascii_lowercase().as_str(),
                        "png" | "jpeg" | "jpg" | "webp" | "gif" | "bmp"
                    )
                })
            });
        let web_sample = matches!(op, "web_view" | "web_act");
        let session_action = op == "web_act" && action == "click" && args["operator"] == true;
        let native_sample = op == "browser" && matches!(action, "screenshot" | "audit");
        let script = command
            && !source
            && any(
                cmd,
                "python|node |node.exe|playwright|npm run|pnpm |deno |bun |pytest|npx |yarn |js |tsx ",
            );
        let physical = session_action
            || !source
                && ((any(op, "computer|desktop|mouse|playwright|browser")
                    && (matches!(action, "mouse_click" | "pointer_click" | "click_at")
                        || action == "click"
                            && args["x"].is_number()
                            && args["y"].is_number()
                            && args["selector"].is_null()))
                    || script
                        && any(
                            cmd,
                            "mouse.click(|mouse.down(|get_by_point(|windowfrompoint(|pyautogui.click(",
                        )
                        && any(
                            cmd,
                            "elementfrompoint|elementsfrompoint|windowfrompoint|hit_test|hittest|mouse.wheel(",
                        )
                        && !any(
                            cmd,
                            "scrollintoview|scroll_into_view|force:true|force: true|force=true",
                        ));
        let assertion = script
            && any(
                cmd,
                "assert |assert(|assert.|expect(|throw new error|raise assertionerror",
            );
        Self {
            image_file,
            web_sample,
            report: native_sample || web_sample || script,
            tab: if native_sample {
                args["tab_id"].as_i64()
            } else {
                None
            },
            physical,
            assertion,
        }
    }
}

#[derive(Default)]
pub(super) struct Evidence {
    // At most eight sizes tracked. A later simple page, a partial scan or an
    // image can never erase a known collision at another size.
    blocked: Vec<(Option<i64>, [u32; 2], u16)>,
    more: bool,
    isolated_steps: u32,
    continuous: bool,
    pub pointer: bool,
    pub effect: bool,
    pub measured: bool,
    pub pixels: bool,
    pub isolated: bool,
}

impl Evidence {
    pub(super) fn invalidate(&mut self) {
        self.pointer = false;
        self.effect = false;
        self.measured = false;
        self.pixels = false;
        self.isolated_steps = 0;
        self.continuous = false;
    }

    // Only the isolated adapter knows whether an explicit new page was
    // opened between clicks. Reading the same document never resets it.
    pub(super) fn restarted_between_steps(&self) -> bool {
        self.isolated_steps > 1 && !self.continuous
    }

    pub(super) fn outstanding(&self) -> bool {
        self.more || !self.blocked.is_empty()
    }

    pub(super) fn read(&mut self, p: &Observation, body: &str, ok: bool) {
        if p.report {
            if !ok && (p.physical || p.assertion) {
                self.pointer = false;
                self.effect = false;
            }
            let mut prefix = body.lines().take(3);
            if ok
                && p.web_sample
                && p.physical
                && prefix.next() == Some("JCODE_UI_STEP pointer=hit effect=changed")
                && let Some(n) = prefix
                    .next()
                    .and_then(|line| line.strip_prefix("JCODE_UI_SEQUENCE "))
                    .and_then(|s| s.parse::<u32>().ok())
                    .filter(|n| *n > 0)
            {
                self.isolated_steps = self.isolated_steps.saturating_add(1);
                self.continuous |= n > 1;
            }
            // Fixed schema and bounded parsing even for a very long shell result.
            for line in body.lines().take(80).filter(|l| l.len() <= 4200) {
                if let Some(sample) = Report::from_line(line) {
                    self.isolated |= p.web_sample;
                    if sample.blocked > 0 {
                        if let Some((_, _, count)) = self
                            .blocked
                            .iter_mut()
                            .find(|(tab, v, _)| *tab == p.tab && *v == sample.viewport)
                        {
                            *count = (*count).max(sample.checked);
                        } else if self.blocked.len() < 8 {
                            self.blocked.push((p.tab, sample.viewport, sample.checked));
                        } else {
                            self.more = true;
                        }
                    } else if ok && !sample.partial && sample.hit > 0 {
                        self.measured = true;
                        self.blocked.retain(|(tab, v, count)| {
                            *tab != p.tab || *v != sample.viewport || *count > sample.checked
                        });
                    }
                }
                if ok
                    && (!p.web_sample || p.physical)
                    && line == "JCODE_UI_STEP pointer=hit effect=changed"
                {
                    self.pointer = true;
                    self.effect = true;
                }
                if p.web_sample
                    && (line != "JCODE_UI_STEP pointer=hit effect=changed" || !p.physical)
                    && !(p.physical
                        && line
                            .strip_prefix("JCODE_UI_SEQUENCE ")
                            .is_some_and(|s| s.parse::<u32>().is_ok()))
                {
                    break;
                }
            }
        }
        if ok {
            // A new physical action supersedes a previously verified effect.
            if p.physical && !p.web_sample {
                self.pointer = true;
                self.effect = p.assertion;
            } else if self.pointer && p.assertion {
                self.effect = true;
            }
        }
    }

    pub(super) fn exercised(&self) -> bool {
        self.pointer && self.effect && (self.pixels || self.measured)
    }
}
