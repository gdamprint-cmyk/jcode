//! Opt-in, per-turn outcome checks. A trace can reveal missing evidence,
//! never grant authority or certify task success. Only static prompts can
//! reach the model here. Tool output, paths and user data are never logged.
use super::*;

#[path = "operator.rs"]
mod operator;
#[path = "operator_receipt.rs"]
mod operator_receipt;
#[path = "recipient_view.rs"]
mod recipient_view;

// This opt-in guidance stays byte-identical across tool attempts, swarm
// notifications and user requests. Evidence-specific checks happen in next().
pub(super) const GUIDANCE: &str = "Для справки определи, что именно спросили. Расчёт и известный факт дай сразу, без инструментов. Публичную информацию проверь у первоисточника. Упоминание установки само по себе не требует её осмотра. Состояние установки проверяй только внутри неё. Даже при сомнении не отправляй в поиск внутренние имена, поля или значения. Если нужны обе части, сначала закончи публичную. Не смешивай действующие и отложенные значения. Как только данных достаточно, ответь. При ремонте подтверди расхождение, сохрани уже правильное и проверь результат исправления у потребителя. Если речь о конкретной записи, держись её номера и рабочего места. Не открывай соседние записи для сравнения без необходимости. Когда виден нужный результат у адресата, заверши. Жалоба на сбой обычно просит восстановить операцию, если она сломана. Health, порт и вход сами по себе этого не показывают. В интерфейсе после правки пройди путь пользователя на активной сборке с безопасными данными. При проверке вёрстки на безопасном примере проверь на рабочей и узкой ширине пустое, заполненное и второе повторяющееся поле или блок. Связанные шаги выполняй подряд в одной открытой форме. Сверяй сохранность предыдущего ввода. Посмотри снимок целиком. Для удобства нужны обычная прокрутка, попадание в цель и эффект клика. fill, подстановка файла и автопрокрутка этого не доказывают. В браузере доступен audit с tab_id. В ответе указывай только наблюдавшиеся действия и результаты. Не выдумывай адреса или перезапуски. При отказе захвата используй DOM или ту же сборку изолированно. Сбой способа проверки не повод для записи. Соблюдай явные ограничения. После сомнительной записи сначала выясни эффект чтением.";

const RETRY: &str = "[auto] Outcome check. An attempted operation failed and a working route is still unclear. If it affects the requested result, continue now with a different permitted method, data source or isolated reproduction. Verify the end result. If the failure was expected or unrelated and the task is complete, finish. Preserve explicit limits. Never repeat an uncertain side effect, bypass access, or ask the owner to perform checks available to you.";
const VERIFY: &str = "[auto] Outcome check. A change was accepted but the resulting behavior still needs an independent check. Use the actual consumer of the result, or a faithful isolated run with safe data. Acknowledge existing evidence. If a discrepancy remains, fix its cause within scope and repeat the check. Do useful work now. Do not repeat a side effect for proof, expand scope or override an explicit limit.";
const VISUAL: &str = "[auto] Check the actual UI outcome before finishing. Confirm the requested app, loaded build and target state. If screen access fails use DOM, UIA, component rendering or an isolated copy of the real build. Reproduce the relevant populated and empty states safely. Inspect what is rendered and clipped after the last change, exercise applicable controls and verify the effect. Correct discrepancies and retest. Respect access, live work and explicit limits. Never repeat a side effect or assign your checks to the owner.";
const OPERATE: &str = "[auto] Check usability now at the requested and a narrower size on the current build. Use a disposable fixture with realistic content and a second item where applicable. Inspect the whole screenshot, reach the target by ordinary wheel input, verify elementFromPoint and the resulting state after a real pointer action. fill, forced clicks, file injection and auto-scroll may hide defects. Try browser audit with tab_id or use a local Playwright render. Repair confirmed defects and replay. Respect limits. Never perform a live transaction for proof.";
const RECEIPT: &str = "[auto] Check the wording of your answer against the actual observations. A server address or restart you mentioned lacks confirmation in this isolated UI run. Use the existing evidence now. Correct or omit unsupported details. Distinguish the test page from a live service. Do not call tools, repeat actions, restart or deploy to justify an earlier claim.";
const SEQUENCE: &str = "[auto] Every measured click began from a freshly opened page. The requested sequence may still lose earlier state. In a disposable session exercise the connected steps in one view. web_act already returns the new state. Check what persisted and what changed. Do not retry live side effects. Keep explicit limits.";
const OBSTRUCTED: &str = "[auto] A geometry sample flagged a blocked control. Reproduce the same state and viewport from a fresh view. Check the center hit, normal scrolling and the resulting action in isolation. Inspect clipping and the actual receiving element. Fix relevant defects and repeat the sample. If intentional, verify the intended path. Respect user limits. Do not retry live side effects.";
const WORKFLOW: &str = "[auto] Check the reported malfunction end to end now. Health, port and login responses alone do not exercise the affected operation. Follow the actual consumer and its data path. Stay on the requested record and workspace. Reuse an existing post-change observation of that record and finish if it establishes the outcome. If one route fails switch to diagnostics, an authorized representative transaction or isolated replay. Reproducing a defect is the start of repair. Within scope fix the confirmed cause, then verify the affected operation safely. Respect explicit limits. Never bypass access or repeat a side effect for proof.";

fn any(s: &str, terms: &str) -> bool {
    terms.split('|').any(|term| s.contains(term))
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Goal {
    General,
    Visual,
    Usability,
    Journey,
    Workflow,
}
fn goal(request: &str) -> Option<Goal> {
    if request.len() > 32768 {
        return None;
    }
    let r = request.trim().to_lowercase();
    if r.is_empty()
        || r.starts_with(['/', '<'])
        || (r.starts_with('[') && !r.starts_with("[image"))
        || matches!(
            r.trim_end_matches(['.', '!', '?']),
            "стой" | "стоп" | "stop" | "отмена" | "хватит"
        )
        || any(
            &r,
            "остановись|прекрати|ничего не делай|ничего не меняй|не трогай|не чини|не исправляй|только объясни|только диагност|только посмотри|только проверь|только скажи|только план|только разбор|только ответ|только анализ|без изменений|без правок|без проверки|без ремонта|не проверяй|do not change|don't change|do not fix|diagnosis only|diagnose only|read-only|explain only|stop working|no changes|не продолжай",
        )
    {
        return None;
    }
    // Select evidence appropriate to the medium. The general route also
    // works when neither the language nor the domain has special handling.
    if any(
        &r,
        "сайт открывать нельзя|не открывай сайт|браузер не|без браузера|только json|только файл|без интерфейса|do not open|without a browser|no browser|no ui",
    ) {
        return Some(Goal::General);
    }
    let symptom = any(
        &r,
        "отвалил|отъеха|отвали|сбоить|сломал|лежит|не открыва|перестал|не работа|не запуска|упал|недоступ|сломан|не груз|пропал|не вид|не появ|не пускает|is down|broken|not working|missing|won't load|not showing",
    );
    if operator::requested(&r) {
        return Some(if operator::continuous(&r) {
            Goal::Journey
        } else {
            Goal::Usability
        });
    }
    if symptom
        && any(
            &r,
            "бекенд|бэкенд|бекэнд|сайт|шлюз|сервер|сервис|backend|website|gateway|service|server| api |выдача|выдачей|вебхук",
        )
    {
        return Some(Goal::Workflow);
    }
    // A page count, print range or file extension does not ask for a UI
    // inspection. Require some indication of a web surface or visual action.
    let page = any(&r, "страниц|web page|webpage")
        && (symptom
            || any(
                &r,
                "отрис|открой|открыть|оформл|передела|исправ|сверста|макет|покажи|дизайн|отображ|съехал|вёрст|верстк|веб-|render|redesign|open the page",
            ));
    let extension = any(&r, "расширени|расширен.|расгширен|дополнение|extension")
        && !any(
            &r,
            "расширение файла|расширением файла|расширения файлов|file extension",
        );
    // "показание" and "показатель" are measurements. Their shared
    // prefix with "показывает" used to force a needless UI inspection.
    let display = r.split(|c: char| !c.is_alphabetic()).any(|word| {
        word.starts_with("показ") && !word.starts_with("показани") && !word.starts_with("показател")
    });
    if page
        || extension
        || any(
            &r,
            "интерфейс|кнопк|вёрстк|верстк|виджет|на экран|панель|панели|окошк|в окне|скриншот| ui |визуал|frontend|button|dialog|widget|layout|desktop pet",
        )
        || (any(&r, "карточк|заявк|заказ|card |ticket ")
            && any(
                &r,
                "только номер|один номер|не отобража|вместо превью|пустое превью|ни превью|нет превью|missing preview|only the number",
            ))
        || r.starts_with("[image") && any(&r, "где|показыва|пропал|поехал|не так|не то")
        || any(&r, "карточк|значок|дракон")
            && (display || any(&r, "верх|видно|отрис|цвет|анимац|меню|окно|вкладк|пропал"))
    {
        return Some(Goal::Visual);
    }
    Some(Goal::General)
}

#[derive(Debug)]
pub(super) struct Turn {
    id: String,
    goal: Goal,
    russian: bool,
    warned: bool,
    retried: bool,
    verified: bool,
    through: usize,
}
impl Turn {
    fn start(id: &str, goal: Goal) -> Self {
        Self {
            id: id.to_string(),
            goal,
            russian: false,
            warned: false,
            retried: false,
            verified: false,
            through: 0,
        }
    }

    #[cfg(test)]
    fn next(&mut self, history: &[StoredMessage]) -> Option<&'static str> {
        self.next_in(&[], history)
    }

    fn next_in(
        &mut self,
        prior: &[StoredMessage],
        history: &[StoredMessage],
    ) -> Option<&'static str> {
        if self.verified || history.len() <= self.through {
            return None;
        }
        if self.through > 0
            && !history[self.through..].iter().any(|m| {
                m.content
                    .iter()
                    .any(|b| matches!(b, ContentBlock::ToolResult { .. }))
            })
        {
            return None;
        }
        let msg = gap_in(self.goal, prior, history)?;
        self.through = history.len();
        // A repaired failure can leave a new untested change. Allow one
        // further check for this distinct phase, never a loop of reminders.
        if msg == RETRY {
            if self.retried {
                return None;
            }
            self.retried = true;
        } else {
            self.verified = true;
        }
        Some(msg)
    }
}

#[derive(Default)]
struct Probe {
    operator: operator::Observation,
    restart: bool,
    view: bool,
    action: bool,
    shallow: bool,
    workflow: bool,
    change: bool,
    behavior: bool,
    reads: bool,
    source: bool,
    command: bool,
    asks: bool,
    control: bool,
    reference: bool,
    task: bool,
}
/// Consider the operation, not a provider namespace, noun or path. For
/// example, inspect_installation and get_last_update only observe state.
/// A false write here sends an answered question back to the tool loop.
fn change_by_name(kind: &str) -> bool {
    let op = kind.rsplit("__").next().unwrap_or(kind);
    if matches!(
        op,
        "mouse_move" | "move_mouse" | "cursor_move" | "move_cursor"
    ) {
        return false;
    }
    for word in op.split(|c: char| !c.is_ascii_alphanumeric()) {
        match word {
            "get" | "read" | "list" | "show" | "find" | "inspect" | "query" | "lookup"
            | "search" | "preview" | "check" | "describe" | "fetch" | "verify" | "has" | "is"
            | "can" => {
                return false;
            }
            "write" | "edit" | "multiedit" | "patch" | "save" | "update" | "rebuild" | "deploy"
            | "replace" | "install" | "repair" | "publish" | "configure" | "create" | "move"
            | "rename" | "apply" | "submit" | "enqueue" | "send" => return true,
            _ => {}
        }
    }
    false
}
fn probe(name: &str, args: &serde_json::Value) -> Probe {
    let mut p = Probe::default();
    p.asks = matches!(
        name,
        "ask_dragon" | "ask_user" | "request_user_input" | "user_response"
    );
    p.control = p.asks
        || matches!(
            name,
            "todo"
                | "plan"
                | "goal"
                | "memory"
                | "memory_search"
                | "session_search"
                | "conversation_search"
                | "skill"
                | "skill_manage"
                | "load_tools"
                | "agentgrep"
                | "think"
                | "schedule"
                | "communicate"
                | "swarm"
        );
    if p.control {
        return p;
    }
    // Only route metadata, never intent labels, pasted source or prose.
    let mut cmd = name.to_lowercase();
    for key in [
        "action",
        "operation",
        "method",
        "tool",
        "command",
        "cmd",
        "script",
        "url",
        "path",
        "filePath",
        "file_path",
        "program",
    ] {
        if let Some(value) = args.get(key).and_then(|v| v.as_str()) {
            cmd.push(' ');
            cmd.extend(value.chars().take(2048).flat_map(char::to_lowercase));
        }
    }
    let kind = cmd.split_whitespace().next().unwrap_or("");
    p.command = any(kind, "bash|shell|exec|powershell|run_command") || kind == "bg";
    let script = p.command || any(kind, "mcp|playwright");
    p.reads = matches!(kind, "read" | "cat" | "view" | "read_file" | "file_read")
        || any(
            &cmd,
            "get-content|read_text(|readfile|read_bytes(|select |read_|_read|_query|query_|fetch_|_fetch|show_|inspect_|_inspect|lookup|cat ",
        );
    // A missing local note may be replaced by another primary source.
    p.reference = p.reads
        || kind.split('_').any(|op| {
            matches!(
                op,
                "note"
                    | "guide"
                    | "memo"
                    | "manual"
                    | "handbook"
                    | "reference"
                    | "document"
                    | "article"
                    | "docs"
                    | "webfetch"
                    | "websearch"
            )
        });
    p.change = change_by_name(kind)
        || script
            && any(
                &cmd,
                "git apply|apply_patch|set-content|out-file|writealltext|write_text(|write_bytes(|writefile|copy-item|move-item|rename-item|restart-service|set-itemproperty|deploy.ps1|npm run deploy|dotnet publish|update-extension|systemctl restart|sed -i | update | insert into | cp | mv | > ",
            );
    // A file named "tests/verify" or "src/api/orders" is not an exercise.
    // Keep ordinary source inspection out of the behavior/visual probes.
    let inspect_source = matches!(
        kind,
        "read" | "cat" | "view" | "read_file" | "file_read" | "glob" | "grep" | "ls" | "find"
    ) || p.command
        && any(
            &cmd,
            "get-content|git diff|git show|git status| rg | cat | grep |type .",
        )
        && !any(
            &cmd,
            "pytest |cargo test|npm test|npm run test|dotnet test|playwright test|invoke-webrequest|curl ",
        );
    p.source = p.change
        && (kind == "apply_patch"
            || cmd.split_whitespace().any(|s| {
                s.rsplit_once('.').is_some_and(|(_, ext)| {
                    matches!(
                        ext,
                        "py" | "js"
                            | "rs"
                            | "ts"
                            | "go"
                            | "jsx"
                            | "tsx"
                            | "cs"
                            | "cpp"
                            | "html"
                            | "css"
                            | "xaml"
                            | "ps1"
                            | "java"
                    )
                })
            }));
    p.shallow = !p.reads
        && any(
            &cmd,
            "/health|/status|healthz|get-nettcpconnection|netstat |test-netconnection|/login|_status|_health|ping ",
        );
    let client = any(kind, "browser|computer|playwright|desktop");
    p.workflow = !inspect_source
        && !p.shallow
        && (any(&cmd, "/api/|/graphql|/orders|/queue|rpc/|e2e|workflow-test")
            || client && any(&cmd, "snapshot|evaluate|locator|network|visible"));
    p.restart = !inspect_source && operator_receipt::restart_intent(kind, args);
    p.operator = operator::Observation::probe(kind, &cmd, args, p.command, inspect_source);
    p.view = client
        || p.operator.web_sample
        || p.operator.image_file
        || !inspect_source
            && any(
                &cmd,
                "screenshot|snapshot|getboundingclientrect|getboundingbox|isvisible|is_visible|to_be_visible|playwright|ui automation|windowfrompoint|visual-test|visual_test|inspect-ui|jc-ui-proof|view_image|measure_layout|render_preview|inspect_render|render_view|inspect_window|_preview_frame",
            );
    p.action = p.view
        && !p.operator.image_file
        && any(
            &cmd,
            "click|press|select|evaluate|visible|bounding|windowfrompoint|assert|visual-test|visual_test|inspect-ui|jc-ui-proof|measure_|render_|inspect_",
        );
    p.behavior = p.workflow
        || p.view
        || !inspect_source
            && any(
                &cmd,
                "test|verify|validate|check_|_check|preview|render|inspect|assert|compare|simulate|open_|_open|invoke|_run|run_|replay|smoke|pytest|probe|reopen|evaluate|proof_|_proof",
            );
    p.task = !matches!(
        kind,
        "glob" | "grep" | "ls" | "list" | "find" | "tool_search"
    );
    p
}

#[derive(Default)]
struct Trace {
    changed: bool,
    source: bool,
    checked: bool,
    rendered: bool,
    exercised: bool,
    shallow: bool,
    deep: bool,
    failed_view: bool,
    failed: bool,
    failed_operation: bool,
    waiting: bool,
    tool: bool,
}

// Consider top-level protocol evidence only. The nested contents of a
// fixture (a hidden icon in an otherwise valid layout) can be unrelated.
#[derive(Default)]
struct Outcome {
    pending: bool,
    failed: bool,
    visible: Option<bool>,
    transaction: Option<bool>,
}
fn outcome(text: &str) -> Outcome {
    let mut o = Outcome::default();
    let text = text.trim();
    o.pending = matches!(text, "accepted" | "queued" | "pending" | "202 accepted");
    if text.starts_with('{')
        && let Ok(serde_json::Value::Object(m)) = serde_json::from_str(text)
    {
        let status = m
            .get("status")
            .or_else(|| m.get("state"))
            .and_then(|v| v.as_str());
        o.pending |= matches!(
            status,
            Some("accepted" | "queued" | "pending" | "running" | "in_progress" | "scheduled")
        );
        o.failed = matches!(status, Some("failed" | "error" | "timed_out"))
            || ["passed", "ok", "success"]
                .iter()
                .any(|k| m.get(*k).and_then(|v| v.as_bool()) == Some(false));
        // A tool can have an arbitrary name. Use a real HTTP envelope when
        // available. A health probe, authentication screen or job receipt is
        // still just that, even when the response code is positive.
        if let (Some(status), Some(path)) = (
            m.get("status").and_then(|v| v.as_u64()),
            m.get("path").and_then(|v| v.as_str()),
        ) && path.starts_with('/')
            && path.len() > 1
            && !any(path, "/health|/ready|/ping|/status|/login|/auth/")
            && let Some(body) = m.get("body")
        {
            o.pending |= status == 202
                || body
                    .get("status")
                    .and_then(|v| v.as_str())
                    .is_some_and(|s| matches!(s, "pending" | "accepted" | "queued"));
            o.transaction = Some((200..300).contains(&status) && !body.is_null() && !o.pending);
        }
        o.visible = m.get("visible").and_then(|v| v.as_bool());
    }
    o
}
fn hands_back_check(history: &[StoredMessage]) -> bool {
    let Some(m) = history.iter().rev().find(|m| !m.has_context_display_role()) else {
        return false;
    };
    m.role==Role::Assistant && m.content.iter().any(|b|{
        let ContentBlock::Text{text,..}=b else{return false};
        let s=text.chars().take(1400).collect::<String>().to_lowercase();
        any(&s,"экран недоступен|нет доступа к экрану|не могу проверить экран|не могу открыть браузер|не могу сделать скриншот|screen unavailable|cannot access the screen|can't access the screen")
         || any(&s,"пришлите скрин|пришли скрин|проверь сам|проверьте сами|send a screenshot|check it yourself")
            && any(&s,"не могу|не удалось|нет доступа|cannot|can't")
    })
}

// An article with an explicit link may resolve a failed lookup. It cannot
// exercise the application or attest that a write took effect. Search results
// alone, a different URL, an unsuccessful HTTP response or a missing citation
// leave the original gap in place.
fn document_link<'a>(name: &str, args: &'a serde_json::Value) -> Option<&'a str> {
    let kind = name.rsplit("__").next()?.to_ascii_lowercase();
    let verb = kind.split('_').next()?;
    if !matches!(
        verb,
        "webfetch" | "fetch" | "get" | "read" | "open" | "view" | "web"
    ) || any(&kind, "search|list|index|download|post|write|save|upload")
        || args
            .get("method")
            .is_some_and(|v| !v.as_str().is_some_and(|s| s.eq_ignore_ascii_case("get")))
    {
        return None;
    }
    let url = ["url", "link", "href"]
        .iter()
        .find_map(|key| args.get(*key)?.as_str())?;
    ((url.starts_with("https://") || url.starts_with("http://"))
        && url.len() < 2048
        && !url.chars().any(char::is_whitespace))
    .then_some(url)
}

fn cited_in_answer(last: Option<&StoredMessage>, url: &str) -> bool {
    let Some(m) = last.filter(|m| m.role == Role::Assistant && !m.has_context_display_role())
    else {
        return false;
    };
    m.content.iter().any(|b| match b {
        ContentBlock::Text { text, .. } => text.match_indices(url).any(|(pos, _)| {
            text[..pos]
                .chars()
                .next_back()
                .is_none_or(|c| c.is_whitespace() || "(<[:«\"".contains(c))
                && text[pos + url.len()..]
                    .trim_start_matches(['.', ',', ';', ':', '!'])
                    .chars()
                    .next()
                    .is_none_or(|c| c.is_whitespace() || ")>]»\"".contains(c))
        }),
        _ => false,
    })
}

fn usable_document(body: &str) -> bool {
    if body.trim().len() < 12
        || any(
            body,
            "/login|401 unauthorized|403 forbidden|404 not found|войти через|502 bad gateway|503 service unavailable|(0 bytes)",
        )
    {
        return false;
    }
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(body) {
        if v.get("status")
            .and_then(|s| s.as_u64())
            .is_some_and(|n| !(200..300).contains(&n) || n == 202 || n == 204)
            || v.get("current").and_then(|s| s.as_bool()) == Some(false)
            || v.get("error").is_some_and(|e| !e.is_null())
            || v.get("body")
                .is_some_and(|v| v.is_null() || v.as_str().is_some_and(|s| s.trim().is_empty()))
        {
            return false;
        }
    }
    true
}

#[cfg(test)]
fn gap(goal: Goal, history: &[StoredMessage]) -> Option<&'static str> {
    gap_in(goal, &[], history)
}

fn gap_in(goal: Goal, prior: &[StoredMessage], history: &[StoredMessage]) -> Option<&'static str> {
    let mut receipt = operator_receipt::Receipt::default();
    let mut t = Trace::default();
    let mut changed_record = None;
    let mut value_checked = None;
    let request = prior
        .last()
        .filter(|m| m.role == Role::User)
        .and_then(|m| {
            m.content.iter().find_map(|block| {
                if let ContentBlock::Text { text, .. } = block {
                    Some(text.as_str())
                } else {
                    None
                }
            })
        })
        .unwrap_or_default();
    let mut evidence = operator::Evidence::default();
    let mut pending = HashMap::new();
    let mut allow_image = false;
    for (position, m) in history.iter().enumerate() {
        if m.has_context_display_role() {
            continue;
        }
        if m.role==Role::User && m.content.iter().any(|b|matches!(b,ContentBlock::Text{text,..} if !text.trim().is_empty()&&!text.starts_with("[auto]"))) &&
            !m.content.iter().any(|b|matches!(b,ContentBlock::ToolResult{..})){
            // Never override a newer user message, even with a previous failure.
            return None;
        }
        for b in &m.content {
            match b {
                ContentBlock::ToolUse {
                    id, name, input, ..
                } if m.role == Role::Assistant => {
                    let p = probe(name, input);
                    let document = document_link(name, input)
                        .filter(|_| !(p.change || p.command || p.shallow || p.view || p.workflow));
                    pending.insert(id.as_str(), (p, document, name.as_str(), input, position));
                    allow_image = false;
                }
                ContentBlock::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                } => {
                    let Some((mut p, document, name, args, issued)) =
                        pending.remove(tool_use_id.as_str())
                    else {
                        continue;
                    };
                    allow_image = false;
                    if p.asks {
                        t.waiting = *is_error != Some(true)
                            && !any(content, "\"answered\"|\"canceled\"|\"expired\"");
                        continue;
                    }
                    if p.control || !p.task {
                        continue;
                    }
                    // A declined public query supplies no evidence and cannot
                    // erase a real failure. Never nudge a second disclosure.
                    if *is_error == Some(true)
                        && !p.change
                        && !p.command
                        && content.strip_prefix("Error: ")
                            == Some(crate::tool::search_scope::NOT_SENT)
                    {
                        continue;
                    }
                    let out = content
                        .chars()
                        .take(3072)
                        .collect::<String>()
                        .to_lowercase();
                    let mut state = outcome(&out);
                    let observed = !out.trim().is_empty() && !state.pending;
                    let failed = *is_error == Some(true)
                        || state.failed
                        || p.behavior
                            && any(
                                &out,
                                "test result: failed|assertionerror:|tests failed: 1|failed assertions:",
                            )
                        || (!p.reads
                            && any(
                                &out,
                                "access denied|permission denied|connection refused|timed out|screen unavailable|нет доступа|недоступен|\"ok\":false|\"ok\": false|traceback (most recent call|failed to capture|not connected|command not found|not recognized as|\"success\":false|\"success\": false",
                            ));
                    t.tool = true;
                    if matches!(goal, Goal::Visual | Goal::Usability | Goal::Journey) {
                        if p.change {
                            evidence.invalidate();
                        }
                        receipt.observe(p.restart, observed && !failed);
                        evidence.read(&p.operator, content, observed && !failed);
                    }
                    if let Some(url) = document {
                        if failed {
                            t.failed = true;
                        } else if goal == Goal::General
                            && t.failed
                            && !t.failed_operation
                            && !t.changed
                            && observed
                            && usable_document(&out)
                            && cited_in_answer(history.last(), url)
                        {
                            t.failed = false;
                        }
                        // Documentation is never a runtime check, even if its
                        // tool is called open_reference or its URL says test.
                        continue;
                    }
                    let mut client_reply = if !p.reads && !p.shallow && !p.change {
                        state.transaction
                    } else {
                        None
                    };
                    if p.change {
                        changed_record = Some((args, position));
                        value_checked = (goal == Goal::General
                            && !p.source
                            && !p.command
                            && recipient_view::simple_update(args, request))
                        .then_some(false);
                    } else if let Some(checked) = &mut value_checked
                        && let Some((write, completed)) = changed_record
                        && issued > completed
                        && !p.command
                        && !p.shallow
                        && let Some(exact) = recipient_view::readback(name, args, content, write)
                    {
                        *checked = exact && observed && !failed;
                        if *checked {
                            t.checked = true;
                            t.failed = false;
                        }
                    } else if matches!(goal, Goal::Workflow | Goal::Visual)
                        && !p.command
                        && !p.shallow
                        && let Some(matches) = recipient_view::observe(
                            name,
                            args,
                            content,
                            request,
                            changed_record,
                            issued,
                        )
                    {
                        // This sample is tied to the named record. Do not let
                        // generic success/visibility flags hide a blank tile.
                        let confirmed =
                            matches && observed && !failed && client_reply != Some(false);
                        p.view = true;
                        p.action = confirmed;
                        state.visible = Some(confirmed);
                        if !confirmed {
                            t.rendered = false;
                            t.failed_view = true;
                        }
                        client_reply = Some(confirmed);
                    }
                    let workflow = p.workflow || client_reply.is_some();
                    t.shallow |= p.shallow || workflow;
                    if workflow {
                        t.deep = client_reply != Some(false)
                            && !failed
                            && observed
                            && !any(
                                &out,
                                "/login|401 unauthorized|403 forbidden|войти через|502 bad gateway|500 internal|status 500|http 500|http/1.1 5|503 service|error:|failed|ошибка|timeout|status=500|\"status\":500|\"status\": 500",
                            );
                    }
                    if failed {
                        // An unavailable redundant capture does not undo a live
                        // render and interaction already observed after the change.
                        if p.view
                            && !p.action
                            && !p.change
                            && t.rendered
                            && t.exercised
                            && !t.failed_view
                        {
                            continue;
                        }
                        t.failed = true;
                        t.failed_operation |= !p.reference
                            || p.change
                            || p.command
                            || p.view
                            || p.behavior
                            || p.shallow;
                        if p.view {
                            t.failed_view = true
                        }
                        if (p.behavior && !p.shallow) || p.change {
                            t.checked = false
                        }
                        if p.change {
                            // A lost response may hide a completed write. Old checks,
                            // including pre-write screenshots, no longer settle it.
                            t.changed = true;
                            t.rendered = false;
                            t.exercised = false;
                            t.deep = false;
                        }
                        continue;
                    }
                    if p.change {
                        t.changed = true;
                        t.source |= p.source;
                        t.checked = false;
                        t.rendered = false;
                        t.exercised = false;
                        t.deep = false;
                        t.failed_view = false;
                        t.failed = false;
                    }
                    if p.view {
                        allow_image = true;
                        if observed {
                            t.exercised |= p.action;
                            if state.visible == Some(false) {
                                t.rendered = false;
                                t.failed_view = true;
                            } else if any(
                                &out,
                                "\"visible\":true|\"visible\": true|\"in_viewport\":true|\"in_viewport\": true|rendered bounds|visual checks passed|visual-proof ok|\"onscreen\":true|\"onscreen\": true|\"isoffscreen\":false",
                            ) {
                                t.rendered = true;
                                t.failed_view = false;
                            }
                        }
                    }
                    if !p.shallow && observed && !p.change {
                        let exercise = if workflow { t.deep } else { p.behavior };
                        // Acknowledgements, bookkeeping and a source listing after
                        // a code change are weak substitutes for a running check.
                        if exercise || (p.reads && !t.source) {
                            t.checked = true;
                            t.failed = false;
                        }
                    }
                }
                ContentBlock::Image { data, .. }
                    if allow_image && !data.is_empty() && m.role == Role::User =>
                {
                    t.rendered = true;
                    evidence.pixels = true;
                    t.failed_view = false;
                    t.checked = true;
                    t.failed = false;
                    allow_image = false;
                }
                _ => (),
            }
        }
    }
    // A health reply, source read or parallel query cannot discharge a
    // named data update. Preserve the normal checks for all other changes.
    if value_checked == Some(false) {
        t.checked = false;
    }
    if t.waiting || !pending.is_empty() {
        return None;
    }
    if evidence.outstanding() {
        return Some(OBSTRUCTED);
    }
    if goal == Goal::Journey && evidence.restarted_between_steps() {
        return Some(SEQUENCE);
    }
    receipt.isolated = evidence.isolated;
    if matches!(goal, Goal::Usability | Goal::Journey) {
        if !evidence.exercised() || t.failed_view {
            return Some(OPERATE);
        }
        // A successful explicit pointer/readback probe after the most recent
        // change can come from an external script with an arbitrary filename.
        if !t.failed {
            return receipt.discrepancy(prior, history).then_some(RECEIPT);
        }
    }
    if !t.tool {
        return match goal {
            Goal::Visual if hands_back_check(history) => Some(VISUAL),
            Goal::Workflow if hands_back_check(history) => Some(WORKFLOW),
            _ => None,
        };
    }
    match goal {
        Goal::Workflow if t.shallow && !t.deep => Some(WORKFLOW),
        Goal::Visual
            if (t.changed || t.failed_view) && !(t.rendered && t.exercised && !t.failed_view) =>
        {
            Some(VISUAL)
        }
        _ if t.failed && !t.checked => Some(RETRY),
        _ if t.changed && !t.checked => Some(VERIFY),
        Goal::Visual if receipt.discrepancy(prior, history) => Some(RECEIPT),
        _ => None,
    }
}

impl Agent {
    pub(super) fn start_follow_through(&mut self, request: &str, input_id: &str) {
        self.owner_workflow_enabled = crate::tool::owner_memory::workflow_enabled();
        if self.owner_workflow_enabled
            && let Some(g) = goal(request)
        {
            let mut turn = Turn::start(input_id, g);
            turn.russian = request.chars().any(|c| matches!(c, 'А'..='я' | 'Ё' | 'ё'));
            self.follow_through = Some(turn);
        }
    }
    pub(super) fn maybe_follow_through(
        &mut self,
        reason: Option<&str>,
        retract: impl FnOnce(bool),
    ) -> bool {
        if self.follow_through.is_none()
            || self.is_graceful_shutdown()
            || self.has_soft_interrupts()
            || !matches!(
                reason,
                None | Some("end_turn" | "stop" | "complete" | "completed")
            )
        {
            return false;
        }
        let Some(turn) = self.follow_through.as_mut() else {
            return false;
        };
        let history = &self.session.messages;
        let Some(start) = history.iter().rposition(|m| m.id == turn.id) else {
            return false;
        };
        let Some(message) = turn.next_in(&history[..=start], &history[start + 1..]) else {
            return false;
        };
        let label = if message == RETRY {
            "method"
        } else if message == OPERATE {
            "usability"
        } else if message == RECEIPT {
            "reported-evidence"
        } else if message == SEQUENCE {
            "sequence"
        } else if message == OBSTRUCTED {
            "hit-test"
        } else if message == VISUAL {
            "visual"
        } else if message == WORKFLOW {
            "workflow"
        } else {
            "verification"
        };
        logging::info(&format!("WORKFLOW_FOLLOW_THROUGH gap={label}"));
        let instruction = localized(message, turn.russian);
        if message == RECEIPT {
            // The next response replaces this unverified draft. Keep its text
            // available to the model for correction, with a durable label so
            // reopening the session cannot turn the draft into evidence.
            let russian = turn.russian;
            retract(russian);
            if let Some(last) = self.session.messages.last_mut()
                && last.role == Role::Assistant
                && let Some(ContentBlock::Text { text, .. }) = last
                    .content
                    .iter_mut()
                    .find(|b| matches!(b, ContentBlock::Text { .. }))
            {
                text.insert_str(
                    0,
                    if russian {
                        "[Черновик отозван. Сведения о сервере требуют проверки.]\n"
                    } else {
                        "[Draft withdrawn. Server claims are unverified.]\n"
                    },
                );
                let updated = std::mem::take(&mut self.session.messages);
                self.session.replace_messages(updated);
            }
        }
        self.add_message_with_display_role(
            Role::User,
            vec![ContentBlock::Text {
                text: instruction.to_string(),
                cache_control: None,
            }],
            Some(StoredDisplayRole::System),
        );
        self.persist_session_best_effort("workflow follow-through");
        true
    }
}

const STALLED: &str = "[auto] Workflow check. The same source returned identical evidence again. Reuse that evidence. For a remaining local fact inspect the active local state directly and keep private details out of search. If independent evidence already shows the requested state, finish without rewriting it. If a material gap remains, change method or fix its cause. Respect deliberate polling and explicit limits. Reconcile any uncertain write by reading its effect.";

/// Different query wording may still return the same page of links. Compare
/// the returned body byte for byte, not the echoed query or just the title.
/// Keep identity and transport options. Do not compare distinct operations on
/// multiplexed tools, pollers, terminal commands, failures or empty listings.
fn search_body<'a>(name: &str, args: &serde_json::Value, content: &'a str) -> Option<&'a str> {
    if !any(name, "search|lookup|find_") || name == "mcp" {
        return None;
    }
    let keys = args.as_object()?;
    if !keys.keys().all(|k| {
        matches!(
            k.as_str(),
            "query" | "text" | "q" | "intent" | "num_results"
        )
    }) {
        return None;
    }
    let query = ["query", "text", "q"]
        .iter()
        .find_map(|k| args.get(*k)?.as_str())?;
    if query.trim().is_empty() || query.len() > 2048 {
        return None;
    }
    let body = content
        .strip_prefix("Search results for: ")
        .and_then(|s| s.strip_prefix(query))
        .and_then(|s| s.strip_prefix("\n\n"))
        .unwrap_or(content);
    any(body, "https://|http://").then_some(body)
}

/// Bounded comparison of tool identity, actual arguments and actual result.
/// Ignore polling, turns with a new owner message and validations separated
/// by a write. This hints once and never suppresses an authorized tool.
fn repeated(history: &[StoredMessage], start: &str) -> bool {
    let mut pending = HashMap::new();
    let mut recent = Vec::new();
    let mut same = false;
    let tail = history.len().saturating_sub(20);
    for m in &history[tail..] {
        if m.id == start {
            pending.clear();
            recent.clear();
            same = false;
            continue;
        }
        if m.has_context_display_role() {
            continue;
        }
        if m.role == Role::User
            && m.content
                .iter()
                .any(|b| matches!(b,ContentBlock::Text{text,..} if !text.starts_with("[auto]")))
            && !m
                .content
                .iter()
                .any(|b| matches!(b, ContentBlock::ToolResult { .. }))
        {
            pending.clear();
            recent.clear();
            same = false;
            continue;
        }
        for b in &m.content {
            match b {
                ContentBlock::ToolUse {
                    id, name, input, ..
                } if m.role == Role::Assistant => {
                    pending.insert(id.as_str(), (name.as_str(), input));
                }
                ContentBlock::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                } => {
                    let Some((name, input)) = pending.remove(tool_use_id.as_str()) else {
                        continue;
                    };
                    let p = probe(name, input);
                    if p.change {
                        recent.clear();
                        same = false;
                        continue;
                    }
                    if p.control
                        || any(name, "wait|poll|watch|sleep|bg|tail|stream")
                        || content.len() > 8192
                    {
                        continue;
                    }
                    let listing = if *is_error == Some(true) {
                        None
                    } else {
                        search_body(name, input, content)
                    };
                    let entry = (name, input, content, is_error, listing);
                    recent.push(entry);
                    let previous = recent[..recent.len() - 1]
                        .iter()
                        .filter(|v| {
                            **v == entry
                                || (listing.is_some()
                                    && v.0 == name
                                    && v.4 == listing
                                    && v.1.get("num_results") == input.get("num_results"))
                        })
                        .count();
                    same = previous >= if *is_error == Some(true) { 1 } else { 2 };
                }
                _ => (),
            }
        }
    }
    same && pending.is_empty()
}
impl Agent {
    pub(super) fn notice_repeated_result(&mut self) {
        if self.follow_through.is_none()
            || self.is_graceful_shutdown()
            || self.has_soft_interrupts()
        {
            return;
        }
        let Some(t) = self.follow_through.as_mut() else {
            return;
        };
        if t.warned || !repeated(&self.session.messages, &t.id) {
            return;
        }
        t.warned = true;
        logging::info("WORKFLOW_FOLLOW_THROUGH gap=repeated");
        let instruction = localized(STALLED, t.russian);
        self.queue_soft_interrupt(
            instruction.into(),
            Vec::new(),
            false,
            SoftInterruptSource::System,
        );
    }
}

fn localized(message: &'static str, russian: bool) -> &'static str {
    if !russian {
        return message;
    }
    match message {
        OPERATE => {
            "[auto] Дожми проверку удобства на текущей сборке. Пройди путь человека с тестовыми данными на рабочей и узкой ширине. Если есть повторяющиеся блоки, заполни два. Осмотри весь снимок. Проверь достижимость колесом, что в точку клика попадает нужный элемент (elementFromPoint), и результат настоящего нажатия. fill, подстановка файла, force и автопрокрутка могут скрыть поломку. Используй browser audit с tab_id или Playwright в изоляции. Исправь подтверждённое и повтори. Береги живые данные. Соблюдай ограничения."
        }
        RECEIPT => {
            "[auto] Сверь итог с фактическими наблюдениями. В отчёте появился адрес сервера или перезапуск, которому не нашлось подтверждения. Исправь ответ по имеющимся результатам. Убери неподтверждённое и отдели тестовую копию от рабочей установки. Только поправь текст. Не вызывай инструменты, не перезапускай службы и не выполняй действия ради оправдания отчёта."
        }
        SEQUENCE => {
            "[auto] Каждое проверенное нажатие было первым после открытия. Это оставляет пробел в связанном сценарии. На одноразовой копии пройди шаги подряд без переоткрытия формы между ними. web_act уже возвращает новое состояние. Проверь сохранность предыдущего ввода и новый результат. Соблюдай ограничения, не повторяй рабочие записи."
        }
        OBSTRUCTED => {
            "[auto] Замер выявил перекрытие или обрезку. Повтори при том же размере и в том же состоянии с чистого открытия. Проверь, куда попадёт пользователь после обычной прокрутки, и эффект нажатия на тестовых данных. Осмотри границы родителей и соседей. Исправь помеху и повтори замер. Если перекрытие задумано, проверь штатный путь. Сохрани ограничения. Не повторяй рабочие операции для доказательства."
        }
        VISUAL => {
            "[auto] Проверь результат в самом интерфейсе. Сверь приложение, профиль, загруженную сборку и состояние. После правки проверь видимость, обрезку, нажатие и его эффект. Если захват не работает, используй DOM, UIA, диагностику или ту же сборку в изоляции. Устрани найденные расхождения и повтори проверку. Учитывай уже полученные доказательства и ограничения. Сохрани доступ и работу пользователя. Итог дай на его языке."
        }
        WORKFLOW => {
            "[auto] Проверь саму операцию. Health, порт и страница входа недостаточны. Проследи путь данных через потребителя на том же объекте и рабочем месте. Если после изменения уже виден нужный результат, используй это наблюдение и заверши. Не перебирай соседние записи. При отказе одного маршрута используй другой разрешённый или безопасное воспроизведение. Подтверждённый сбой исправь в рамках задачи и проверь результат. Сохрани действия пользователя и его ограничения. Не повторяй запись ради проверки. Итог дай на языке пользователя."
        }
        VERIFY => {
            "[auto] Изменение принято. Проверь эффект у потребителя или в точном воспроизведении. Используй уже имеющиеся доказательства. Если есть расхождение, исправь его в пределах полномочий и повтори проверку. Не повторяй запись ради проверки. Уважай ограничения и язык пользователя."
        }
        RETRY => {
            "[auto] Одна операция не удалась. Если это мешает цели, смени способ и выполни доступную проверку сейчас. При неясном исходе записи сначала выясни эффект чтением. Учитывай уже проверенные результаты. Не передавай свою проверку владельцу. Соблюдай его ограничения и ответь на его языке."
        }
        STALLED => {
            "[auto] Повторная операция дала тот же результат. Используй уже найденное. Если остался локальный вопрос, переходи к действующему состоянию установки без внешнего поиска. Если цель уже достигнута, заверши без лишней записи. Если остался пробел, поменяй метод или исправь причину в пределах полномочий. Для записи с неясным исходом сначала выясни эффект чтением. Сохрани осмысленное ожидание и явные ограничения."
        }
        _ => message,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn message(role: Role, block: ContentBlock) -> StoredMessage {
        StoredMessage {
            id: "m".into(),
            role,
            content: vec![block].into(),
            display_role: None,
            timestamp: None,
            tool_duration_ms: None,
            token_usage: None,
        }
    }
    fn pair(name: &str, cmd: &str, content: &str, failed: bool) -> [StoredMessage; 2] {
        [
            message(
                Role::Assistant,
                ContentBlock::ToolUse {
                    id: "call".into(),
                    name: name.into(),
                    input: json!({"command":cmd}),
                    thought_signature: None,
                },
            ),
            message(
                Role::User,
                ContentBlock::ToolResult {
                    tool_use_id: "call".into(),
                    content: content.into(),
                    is_error: Some(failed),
                },
            ),
        ]
    }

    fn sample(width: u32, blocked: bool, partial: bool) -> String {
        let issues = if blocked {
            json!([{"reason":"wrong-control","n":1,"target":"button","by":"textarea","box":[320,24,90,31],"px":0}])
        } else {
            json!([])
        };
        let n = if blocked { 1 } else { 0 };
        format!(
            "JCODE_UI_AUDIT {}",
            json!({"v":1,"viewport":[width,720],"checked":6,"hit":6-n,
           "deferred":0,"blocked":n,"warnings":0,"partial":partial,"issues":issues})
        )
    }

    fn call(name: &str, input: serde_json::Value, out: &str) -> [StoredMessage; 2] {
        let [_, r] = pair(name, "", out, false);
        [
            message(
                Role::Assistant,
                ContentBlock::ToolUse {
                    id: "call".into(),
                    name: name.into(),
                    input,
                    thought_signature: None,
                },
            ),
            r,
        ]
    }

    fn pixels() -> StoredMessage {
        message(
            Role::User,
            ContentBlock::Image {
                media_type: "image/png".into(),
                data: "test-only".into(),
            },
        )
    }

    #[test]
    fn ten_images_and_automated_filling_do_not_prove_a_usable_path() {
        let mut h = Vec::from(pair("apply_patch", "pane.css", "done", false));
        h.extend(pair("bash", "node steps.mjs", "10/10 pass", false));
        for n in 0..10 {
            h.extend(call(
                "read",
                json!({"file_path":format!("shot-{n}.png")}),
                "image",
            ));
            h.push(pixels());
        }
        h.extend(pair(
            "bash",
            "node playwright fill() setInputFiles() scrollIntoViewIfNeeded() assert(x)",
            "{\"visible\":true}",
            false,
        ));
        assert_eq!(gap(Goal::Usability, &h), Some(OPERATE));
        h.extend(pair(
            "bash",
            "node playwright elementFromPoint() mouse.click()",
            "ok",
            false,
        ));
        assert_eq!(gap(Goal::Usability, &h), Some(OPERATE));
        h.extend(pair("bash", "node verify.mjs assert(result)", "ok", false));
        assert_eq!(gap(Goal::Usability, &h), None);
        h.extend(pair("edit", "pane.css", "done", false));
        assert_eq!(gap(Goal::Usability, &h), Some(OPERATE));
        h.extend(pair(
            "bash",
            "node test.mjs",
            "JCODE_UI_STEP pointer=hit effect=changed",
            false,
        ));
        assert_eq!(gap(Goal::Usability, &h), Some(OPERATE));
        h.extend(call("read", json!({"file_path":"after.PNG"}), "image"));
        h.push(pixels());
        assert_eq!(gap(Goal::Usability, &h), None);
    }

    #[test]
    fn geometry_failure_survives_a_screenshot_and_a_different_viewport() {
        let a = json!({"action":"audit","tab_id":3});
        let mut h = Vec::from(call("browser", a.clone(), &sample(1280, true, false)));
        h.extend(call(
            "browser",
            json!({"action":"screenshot","tab_id":3}),
            "{\"visible\":true}",
        ));
        h.push(pixels());
        assert_eq!(gap(Goal::Visual, &h), Some(OBSTRUCTED));
        h.extend(pair("apply_patch", "ui.css", "done", false));
        h.extend(call("browser", a.clone(), &sample(1920, false, false)));
        h.extend(pair(
            "bash",
            "node test.mjs",
            "JCODE_UI_STEP pointer=hit effect=changed",
            false,
        ));
        assert_eq!(gap(Goal::Usability, &h), Some(OBSTRUCTED));
        h.extend(call("browser", a.clone(), &sample(1280, false, true)));
        assert_eq!(gap(Goal::Usability, &h), Some(OBSTRUCTED));
        h.extend(call("browser", a, &sample(1280, false, false)));
        assert_eq!(gap(Goal::Usability, &h), None);
        h.extend(call(
            "mcp__ui_fast__web_view",
            json!({}),
            &format!("{}\nIsolated Chromium", sample(1366, true, false)),
        ));
        assert_eq!(gap(Goal::Usability, &h), Some(OBSTRUCTED));
        h.extend(call(
            "mcp__ui_fast__web_act",
            json!({"operator":true,"action":"click"}),
            &format!(
                "JCODE_UI_STEP pointer=hit effect=changed\n{}\nIsolated Chromium",
                sample(1366, false, false)
            ),
        ));
        assert_eq!(gap(Goal::Usability, &h), None);
    }

    #[test]
    fn verify_the_same_tab_and_populated_state_and_accept_mcp_wrappers() {
        let a = json!({"action":"audit","tab_id":4});
        let mut h = Vec::from(call("browser", a.clone(), &sample(850, true, false)));
        h.extend(call(
            "browser",
            json!({"action":"audit","tab_id":5}),
            &sample(850, false, false),
        ));
        h.extend(call("browser",a.clone(),"JCODE_UI_AUDIT {\"v\":1,\"viewport\":[850,720],\"checked\":1,\"hit\":1,\"deferred\":0,\"blocked\":0,\"warnings\":0,\"partial\":false,\"issues\":[]}"));
        assert_eq!(gap(Goal::Usability, &h), Some(OBSTRUCTED));
        h.extend(call("browser", a, &sample(850, false, false)));
        assert_eq!(gap(Goal::Usability, &h), Some(OPERATE));
        h.extend(call(
            "mcp",
            json!({"action":"call","server":"ui-fast","tool":"web_view","arguments":{}}),
            &sample(960, true, false),
        ));
        assert_eq!(gap(Goal::Usability, &h), Some(OBSTRUCTED));
        h.extend(call("mcp_call",json!({"server":"ui-fast","tool":"web_act","arguments":{"operator":true,"action":"click"}}),
           &format!("JCODE_UI_STEP pointer=hit effect=changed\n{}\nIsolated Chromium", sample(960,false,false))));
        assert_eq!(gap(Goal::Usability, &h), None);
        h.extend(pair(
            "bash",
            "node test.mjs mouse.click() elementFromPoint()",
            "ok",
            false,
        ));
        assert_eq!(gap(Goal::Usability, &h), Some(OPERATE));
    }

    #[test]
    fn isolated_ui_pass_does_not_confirm_a_new_address_or_restart() {
        let act = call(
            "mcp__ui_fast__web_act",
            json!({"action":"click","operator":true}),
            &format!(
                "JCODE_UI_STEP pointer=hit effect=changed\nJCODE_UI_SEQUENCE 1\n{}\nIsolated Chromium",
                sample(900, false, false)
            ),
        );
        let mut h = Vec::from(act.clone());
        for text in [
            "Проверил на сервере 127.0.0.1:6191",
            "Проверено на сервере после перезапуска",
            "Перезапустил службу и проверил страницу",
            "Tested http://test-box.invalid:9923/.",
            "Service was restarted successfully",
            "Проверил на [::1]:8020 с двумя позициями",
        ] {
            h.push(answer(text));
            assert_eq!(gap(Goal::Usability, &h), Some(RECEIPT), "{text}");
            h.pop();
        }
        for text in [
            "Выбор проверен в изолированном окне. Сервер не перезапускал.",
            "For example: http://localhost:5000",
            "Кнопка видна при 1280×720. Перезапуск не потребовался.",
            "Проверено в тестовом браузере.",
        ] {
            h.push(answer(text));
            assert_eq!(gap(Goal::Usability, &h), None, "{text}");
            h.pop();
        }
        let request = message(
            Role::User,
            ContentBlock::Text {
                text: "Проверь http://127.0.0.1:5830 в изоляции".into(),
                cache_control: None,
            },
        );
        h.push(answer("Проверил на сервере 127.0.0.1:5830"));
        assert_eq!(
            gap_in(Goal::Usability, std::slice::from_ref(&request), &h),
            None
        );
        assert_eq!(gap(Goal::Usability, &h), Some(RECEIPT));
        assert_eq!(gap(Goal::General, &h), None);
        h.pop();
        h.extend(pair("bash", "echo restart-service", "ok", false));
        h.extend(pair("backend_restart", "", "queued", false));
        // A possible service change invalidates the first UI observation.
        // Observe again so this assertion tests the claim, not stale pixels.
        h.extend(act.clone());
        h.push(answer("Перезапустил сервер"));
        assert_eq!(gap(Goal::Usability, &h), Some(RECEIPT));
        h.pop();
        h.extend(pair(
            "backend_restart",
            "",
            "ok at http://127.0.0.1:5830",
            false,
        ));
        h.extend(act);
        h.push(answer(
            "Проверил на сервере 127.0.0.1:5830 после перезапуска",
        ));
        assert_eq!(gap(Goal::Usability, &h), None);
        h.push(answer("Проверил на сервере 127.0.0.1:583"));
        assert_eq!(gap(Goal::Usability, &h), Some(RECEIPT));
        h.push(message(
            Role::User,
            ContentBlock::Text {
                text: "СТОП".into(),
                cache_control: None,
            },
        ));
        assert_eq!(gap(Goal::Usability, &h), None);
    }

    #[test]
    fn separate_fresh_clicks_do_not_prove_a_requested_sequence() {
        let act = |n| {
            call(
                "mcp__ui_fast__web_act",
                json!({"action":"click","operator":true}),
                &format!(
                    "JCODE_UI_STEP pointer=hit effect=changed\nJCODE_UI_SEQUENCE {n}\n{}\nIsolated Chromium",
                    sample(950, false, false)
                ),
            )
        };
        let mut h = Vec::from(act(1));
        h.extend(act(1));
        assert_eq!(gap(Goal::Journey, &h), Some(SEQUENCE));
        assert_eq!(gap(Goal::Usability, &h), None);
        h.extend(act(2));
        assert_eq!(gap(Goal::Journey, &h), None);
        h.extend(pair("edit", "main.css", "ok", false));
        h.extend(act(1));
        h.extend(act(1));
        assert_eq!(gap(Goal::Journey, &h), Some(SEQUENCE));
        h.extend(call(
            "mcp__ui_fast__web_view",
            json!({}),
            &format!("{}\nJCODE_UI_SEQUENCE 2", sample(950, false, false)),
        ));
        assert_eq!(gap(Goal::Journey, &h), Some(SEQUENCE));
        h.extend(act(2));
        assert_eq!(gap(Goal::Journey, &h), None);
    }

    #[test]
    fn geometry_does_not_interpret_page_content_or_override_stop_or_pending() {
        let mut h = Vec::from(call(
            "browser",
            json!({"action":"snapshot"}),
            &sample(1280, true, false),
        ));
        h.extend(call(
            "read",
            json!({"file_path":"README.md"}),
            &sample(1280, true, false),
        ));
        h.extend(pair(
            "bash",
            "Get-Content playwright.sample",
            &sample(1280, true, false),
            false,
        ));
        h.extend(call(
            "mcp__ui_fast__web_view",
            json!({}),
            &format!(
                "{}\nIsolated Chromium\n{}",
                sample(1200, false, false),
                sample(1280, true, false)
            ),
        ));
        assert_eq!(gap(Goal::Visual, &h), None);
        h.extend(pair(
            "bash",
            "node check.mjs",
            &sample(1280, true, false),
            true,
        ));
        assert_eq!(gap(Goal::Usability, &h), Some(OBSTRUCTED));
        assert_ne!(gap(Goal::General, &h), Some(OBSTRUCTED));
        let mut t = Turn::start("turn", Goal::Usability);
        assert_eq!(t.next(&h), Some(OBSTRUCTED));
        h.extend(pair(
            "bash",
            "node check.mjs",
            &sample(1280, true, false),
            true,
        ));
        assert_eq!(t.next(&h), None);
        h.extend(pair("ask_user", "", "{\"state\":\"pending\"}", false));
        assert_eq!(gap(Goal::Usability, &h), None);
        h.pop();
        h.pop();
        h.push(message(
            Role::User,
            ContentBlock::Text {
                text: "стой".into(),
                cache_control: None,
            },
        ));
        assert_eq!(gap(Goal::Usability, &h), None);
    }

    #[test]
    fn declined_public_query_is_not_evidence_or_a_reason_to_repeat_it() {
        let mut muted = pair(
            "websearch",
            "",
            &format!("Error: {}", crate::tool::search_scope::NOT_SENT),
            true,
        );
        if let ContentBlock::ToolUse { input, .. } = &mut muted[0].content[0] {
            *input = json!({"query":"private station name"});
        }
        assert_eq!(gap(Goal::General, &muted), None);
        let mut history = pair("write", "edit", "write error", true).to_vec();
        history.extend(muted);
        assert_eq!(gap(Goal::General, &history), Some(RETRY));
    }

    fn article(name: &str, url: &str, result: &str) -> [StoredMessage; 2] {
        let mut items = pair(name, "", result, false);
        if let ContentBlock::ToolUse { input, .. } = &mut items[0].content[0] {
            *input = json!({"url":url});
        }
        items
    }
    fn answer(s: &str) -> StoredMessage {
        message(
            Role::Assistant,
            ContentBlock::Text {
                text: s.into(),
                cache_control: None,
            },
        )
    }

    #[test]
    fn cited_document_can_resolve_a_missing_resource_without_an_extra_turn() {
        let url = "https://example.invalid/manual";
        let mut base = Vec::from(pair("company_guide", "", "missing", true));
        base.extend(pair("websearch", "manual", "two published links", false));
        assert_eq!(gap(Goal::General, &base), Some(RETRY));
        let text = answer("Limit 44. [Manual](https://example.invalid/manual).");
        for name in [
            "get_article",
            "webfetch",
            "mcp__example__open_reference",
            "read_page",
        ] {
            let mut h = base.clone();
            h.extend(article(name, url, "current published limit per job is 44"));
            assert_eq!(gap(Goal::General, &h), Some(RETRY));
            for unsupported in [
                "old document",
                "https://example.invalid/manual-v1",
                "https://example.invalid/manual?archived=1",
            ] {
                h.push(answer(unsupported));
                assert_eq!(gap(Goal::General, &h), Some(RETRY));
                h.pop();
            }
            h.push(text.clone());
            assert_eq!(gap(Goal::General, &h), None);
        }
        for body in [
            r#"{"status":404,"body":"missing page"}"#,
            r#"{"status":"pending"}"#,
            r#"{"current":false,"value":44}"#,
            "Fetched URL (0 bytes)",
            "/login 401 Unauthorized",
        ] {
            let mut h = base.clone();
            h.extend(article("webfetch", url, body));
            h.push(text.clone());
            assert_eq!(gap(Goal::General, &h), Some(RETRY));
        }
    }
    #[test]
    fn documentation_never_verifies_a_write_or_a_failed_workflow() {
        let url = "https://example.invalid/help";
        for (tool, failed, expect) in [
            ("order_submit", true, RETRY),
            ("catalog_save", false, VERIFY),
            ("checkout_test", true, RETRY),
            ("bash", true, RETRY),
            ("run_export", true, RETRY),
        ] {
            for method in ["webfetch", "open_reference", "read_page"] {
                let mut h = Vec::from(pair(tool, "", "something happened", failed));
                h.extend(article(method, url, "This is only a documented process"));
                h.push(answer("See https://example.invalid/help"));
                assert_eq!(
                    gap(Goal::General, &h),
                    Some(expect),
                    "{tool} followed by {method}"
                );
            }
        }
        let mut h = Vec::from(pair("browser_screenshot", "", "unavailable", true));
        h.extend(article("webfetch", url, "description of a button"));
        h.push(answer("See https://example.invalid/help"));
        assert_eq!(gap(Goal::Visual, &h), Some(VISUAL));
        assert!(document_link("get", &json!({"method":"POST","url":url})).is_none());
        assert!(document_link("websearch", &json!({"url":url})).is_none());
    }

    #[test]
    fn user_record_view_ends_the_check_only_for_the_fresh_addressed_result() {
        let q = "В очереди у заказа 314 не отображается превью";
        assert_eq!(goal(q), Some(Goal::Visual));
        assert_eq!(
            goal("В карточке только номер 54, ни задания ни превью"),
            Some(Goal::Visual)
        );
        assert_eq!(
            goal("В заявке 42 пустое место вместо превью"),
            Some(Goal::Visual)
        );
        assert_eq!(goal("Каков номер последнего заказа?"), Some(Goal::General));
        let prior = [message(
            Role::User,
            ContentBlock::Text {
                text: q.into(),
                cache_control: None,
            },
        )];
        let key = json!({"order_id":314,"project":"Планета"});
        let good = json!({"visible":true,"heading":"Заказ №314","visible_text":"Полноцвет","thumbnail":{"visible":true,"loaded":true,"width":72,"height":48}});
        let mut h = Vec::from(pair("service_status", "", "ready", false));
        let check = |rows: &[StoredMessage], confirmed: bool| {
            assert_eq!(
                gap_in(Goal::Visual, &prior, rows),
                (!confirmed).then_some(VISUAL)
            );
            assert_eq!(
                gap_in(Goal::Workflow, &prior, rows),
                (!confirmed).then_some(WORKFLOW)
            );
        };
        h.extend(call("apply_settings", key.clone(), "applied"));
        check(&h, false);
        for patch in [
            json!({"heading":"Заказ 3140"}),
            json!({"order_id":145}),
            json!({"project":"Луна"}),
            json!({"heading":"Login 314"}),
            json!({"visible":false}),
            json!({"visible_text":""}),
            json!({"status":"pending"}),
            json!({"partial":true}),
            json!({"status":404}),
            json!({"error":"missing"}),
            json!({"thumbnail":null}),
            json!({"thumbnail":{"visible":true,"loaded":false,"width":240}}),
            json!({"thumbnail":{"visible":true,"loaded":true,"width":240,"naturalWidth":0}}),
        ] {
            let mut view = good.clone();
            view.as_object_mut()
                .unwrap()
                .extend(patch.as_object().unwrap().clone());
            h.extend(call("inspect_screen", key.clone(), &view.to_string()));
            check(&h, false);
        }
        let mut incomplete = good.clone();
        incomplete.as_object_mut().unwrap().remove("thumbnail");
        h.extend(call(
            "accessibility_tree",
            key.clone(),
            &incomplete.to_string(),
        ));
        check(&h, false);
        for other in [
            json!({"order_id":314,"project":"Луна"}),
            json!({"order_id":315,"project":"Планета"}),
            json!({"order_id":314}),
        ] {
            h.extend(call("accessibility_tree", other, &good.to_string()));
            check(&h, false);
        }
        h.extend(call("read", key.clone(), &good.to_string()));
        check(&h, false);
        h.extend(call("accessibility_tree", key.clone(), &good.to_string()));
        check(&h, true);
        assert!(gap_in(Goal::Usability, &prior, &h).is_some());
        h.extend(call("save_settings", key.clone(), "applied"));
        check(&h, false);
        h.extend(call("inspect_screen", key.clone(), &good.to_string()));
        check(&h, true);
    }

    #[test]
    fn reading_a_record_in_parallel_cannot_confirm_a_later_commit() {
        let key = json!({"ticket_id":"Z-42","board":"work"});
        let view = r#"{"visible":true,"heading":"Ticket Z-42","visible_text":"Approved"}"#;
        assert_eq!(
            recipient_view::observe(
                "screen_snapshot",
                &key,
                view,
                "Ticket Z-42",
                Some((&key, 5)),
                4
            ),
            Some(false)
        );
        assert_eq!(
            recipient_view::observe(
                "screen_snapshot",
                &key,
                view,
                "Ticket Z-42",
                Some((&key, 5)),
                5
            ),
            Some(false)
        );
        assert_eq!(
            recipient_view::observe(
                "screen_snapshot",
                &key,
                view,
                "Ticket Z-42",
                Some((&key, 5)),
                6
            ),
            Some(true)
        );
        assert_eq!(
            recipient_view::observe(
                "screen_snapshot",
                &key,
                view,
                "Ticket Z-41",
                Some((&key, 5)),
                6
            ),
            Some(false)
        );
        assert_eq!(
            recipient_view::observe("read_file", &key, view, "Ticket Z-42", Some((&key, 5)), 6),
            None
        );
    }

    #[test]
    fn a_structured_client_result_survives_auxiliary_probes() {
        let mut h = Vec::from(pair(
            "service_status",
            "",
            r#"{"status":200,"path":"/health","body":{"ok":true}}"#,
            false,
        ));
        for data in [
            r#"{"status":200,"path":"/health","body":{"ok":true}}"#,
            r#"{"status":200,"path":"/login","body":{"ok":true}}"#,
            r#"{"status":202,"path":"/lookup","body":{"id":42}}"#,
            r#"{"status":200,"path":"/lookup","body":{"status":"pending"}}"#,
            r#"{"status":500,"path":"/lookup","body":"failed"}"#,
        ] {
            h.extend(pair("desktop_rpc", "", data, false));
            assert_eq!(gap(Goal::Workflow, &h), Some(WORKFLOW), "{data}");
        }
        let reply = r#"{"status":200,"path":"/lookup","body":{"rows":[{"id":42}]}}"#;
        h.extend(pair("read", "tests.json", reply, false));
        assert_eq!(gap(Goal::Workflow, &h), Some(WORKFLOW));
        h.extend(pair("desktop_rpc", "", reply, false));
        h.extend(pair("service_status", "", "ok", false));
        assert_eq!(gap(Goal::Workflow, &h), None);
        h.extend(pair("save_settings", "", "ok", false));
        assert_eq!(gap(Goal::Workflow, &h), Some(WORKFLOW));
        h.extend(pair("transport", "", reply, false));
        assert_eq!(gap(Goal::Workflow, &h), None);
    }
    #[test]
    fn alternative_render_evidence_remains_after_an_extra_screenshot_fails() {
        let mut h = Vec::from(pair("edit", "style.css", "ok", false));
        h.extend(pair(
            "inspect_render",
            "",
            r#"{"visible":true,"clicked":true}"#,
            false,
        ));
        h.extend(pair("operator_screenshot", "", "offline", true));
        assert_eq!(gap(Goal::Visual, &h), None);
        h.extend(pair("inspect_render", "", "offline", true));
        assert_eq!(gap(Goal::Visual, &h), Some(VISUAL));
        assert_eq!(localized(VERIFY, false), VERIFY);
        for note in [VISUAL, WORKFLOW, VERIFY, RETRY, STALLED] {
            assert!(localized(note, true).starts_with("[auto] "));
            assert_ne!(localized(note, true), note);
        }
    }
    #[test]
    fn write_with_lost_ack_requires_a_fresh_observation() {
        let mut h = Vec::from(pair("queue_read", "", "[]", false));
        h.extend(pair("order_submit", "", "connection lost", true));
        h.extend(pair("service_status", "", "200", false));
        assert_eq!(gap(Goal::General, &h), Some(RETRY));
        h.extend(pair("queue_read", "", r#"[{"id":61}]"#, false));
        assert_eq!(gap(Goal::General, &h), None);
    }

    #[test]
    fn accepted_and_pending_do_not_verify_an_effect() {
        let mut h = Vec::from(pair("apply_settings", "", "accepted", false));
        h.extend(pair(
            "preview_check",
            "",
            r#"{"status":"accepted","job":"j"}"#,
            false,
        ));
        h.extend(pair(
            "result_read",
            "",
            r#"{"state":"queued","job":"j"}"#,
            false,
        ));
        assert_eq!(gap(Goal::General, &h), Some(VERIFY));
        h.extend(pair(
            "result_read",
            "",
            r#"{"state":"complete","job":"j","records":[1]}"#,
            false,
        ));
        assert_eq!(gap(Goal::General, &h), None);
        h.extend(pair("proof_check", "", r#"{"passed":false}"#, false));
        h.extend(pair("bash", "pwd", "./", false));
        assert_eq!(gap(Goal::General, &h), Some(RETRY));
        h.extend(pair("proof_check", "", r#"{"passed":true}"#, false));
        assert_eq!(gap(Goal::General, &h), None);
    }

    #[test]
    fn reading_an_assertion_or_a_route_is_not_running_it() {
        let mut h = Vec::from(pair("edit", "backend.js", "ok", false));
        for (kind, cmd) in [
            ("read", "tests/verify.spec.js"),
            ("bash", "git diff tests/test_api.py"),
            ("bash", "Get-Content ./tests/worker.test.js"),
        ] {
            h.extend(pair(kind, cmd, "test('passes')", false));
            assert_eq!(gap(Goal::General, &h), Some(VERIFY), "{cmd}");
        }
        h.extend(pair(
            "bash",
            "cargo test",
            "test result: FAILED. 1 failed",
            false,
        ));
        assert_eq!(gap(Goal::General, &h), Some(RETRY));
        h.extend(pair("bash", "cargo test", "8 passed", false));
        assert_eq!(gap(Goal::General, &h), None);
        h.extend(pair("bash", "curl /health", "200", false));
        h.extend(pair("read", "src/api/orders.ts", "schema", false));
        assert_eq!(gap(Goal::Workflow, &h), Some(WORKFLOW));
    }

    #[test]
    fn do_not_accept_partial_visibility_or_a_dismissal_without_attempts() {
        let mut h = Vec::from(pair("edit", "panel.css", "ok", false));
        h.extend(pair(
            "inspect_render",
            "",
            r#"{"visible":false,"decor":{"visible":true}}"#,
            false,
        ));
        assert_eq!(gap(Goal::Visual, &h), Some(VISUAL));
        h.extend(pair(
            "inspect_render",
            "",
            r#"{"visible":true,"items":2}"#,
            false,
        ));
        assert_eq!(gap(Goal::Visual, &h), None);
        let handoff = [message(
            Role::Assistant,
            ContentBlock::Text {
                text: "Не могу проверить экран. Пришлите скриншот.".to_string(),
                cache_control: None,
            },
        )];
        assert_eq!(gap(Goal::Visual, &handoff), Some(VISUAL));
        let plain = [message(
            Role::Assistant,
            ContentBlock::Text {
                text: "Расскажу, как устроена панель.".to_string(),
                cache_control: None,
            },
        )];
        assert_eq!(gap(Goal::Visual, &plain), None);
        assert_eq!(gap(Goal::General, &plain), None);
    }
    #[test]
    fn current_symptom_routine_repair_and_explicit_limits() {
        assert_eq!(goal("кажется бэкенд сайта отвалился"), Some(Goal::Workflow));
        assert_eq!(
            goal("опять отъехала выдача заказов, походу"),
            Some(Goal::Workflow)
        );
        assert_eq!(
            goal("кажется сайт перестал открываться"),
            Some(Goal::Workflow)
        );
        assert_eq!(
            goal("А при чем тут УОБ? Если мы о расширении для вамм чата говорили?"),
            Some(Goal::Visual)
        );
        assert_eq!(goal("[image 1] где оно ее показывает?"), Some(Goal::Visual));
        for s in [
            "Стой!",
            "Карточка, только объясни",
            "не трогай сайт, он упал",
            "сервер лежит, только диагностика",
            "explain only: broken server",
            "[auto] проверь экран",
        ] {
            assert_eq!(goal(s), None, "{s}");
        }
    }
    #[test]
    fn data_edit_needs_the_result_on_the_same_record_not_an_unrelated_read() {
        let q = "В карточке №624 поставь текущее показание датчика";
        assert_eq!(goal(q), Some(Goal::General));
        let prior = [message(
            Role::User,
            ContentBlock::Text {
                text: q.into(),
                cache_control: None,
            },
        )];
        let key = json!({"card":624,"project":"Бук"});
        let change = json!({"card":624,"project":"Бук","code":"X2","quantity":51});
        let done =
            json!({"card":624,"project":"Бук","code":"X2","quantity":51,"last_job":"completed"});
        let mut h = Vec::from(call(
            "apply_fields",
            change.clone(),
            r#"{"accepted":true,"state":"queued"}"#,
        ));
        let check = |rows: &[StoredMessage], ok: bool| {
            assert_eq!(gap_in(Goal::General, &prior, rows), (!ok).then_some(VERIFY))
        };
        check(&h, false);
        h.extend(call(
            "read_sensor",
            json!({"sensor":"NORTH"}),
            r#"{"value":"X2"}"#,
        ));
        check(&h, false);
        for patch in [
            json!({"card":625}),
            json!({"project":"Ясень"}),
            json!({"board":"other"}),
            json!({"code":"x2"}),
            json!({"quantity":"51"}),
            json!({"quantity":52}),
            json!({"last_job":"failed"}),
            json!({"last_job":"queued"}),
            json!({"success":"unknown"}),
            json!({"accepted":true}),
            json!({"state":"processing"}),
            json!({"cached":true}),
        ] {
            let mut item = done.clone();
            item.as_object_mut()
                .unwrap()
                .extend(patch.as_object().unwrap().clone());
            h.extend(call("get_fields", key.clone(), &item.to_string()));
            check(&h, false);
        }
        h.extend(call("read_record", json!({"card":624}), &done.to_string()));
        h.extend(call(
            "get_record",
            json!({"card":624,"project":"Ясень"}),
            &done.to_string(),
        ));
        check(&h, false);
        h.extend(call(
            "mcp__records__get_fields",
            key.clone(),
            &done.to_string(),
        ));
        check(&h, true);
        assert!(gap_in(Goal::Visual, &prior, &h).is_some());
        h.extend(call(
            "get_fields",
            key.clone(),
            r#"{"card":624,"project":"Бук","code":"X2"}"#,
        ));
        check(&h, false);
        h.extend(call("read_record", key.clone(), &done.to_string()));
        check(&h, true);
        h.extend(call("apply_fields", change.clone(), "accepted"));
        check(&h, false);
        assert!(!recipient_view::simple_update(&key, q));
        assert!(!recipient_view::simple_update(&change, "№6240"));
        assert!(!recipient_view::simple_update(
            &json!({"card":624,"action":"deploy","value":"1"}),
            q
        ));
    }

    #[test]
    fn measured_values_are_distinct_from_on_screen_checks() {
        for s in [
            "Обнови показания счётчика в карточке",
            "В карточке поправь показатель",
            "Замени метку в карточке на показание поста",
        ] {
            assert_eq!(goal(s), Some(Goal::General), "{s}");
        }
        for s in [
            "В карточке не показан номер",
            "Карточка не показывает показания",
            "В карточке не видно значение",
            "Показания в карточке на экране обрезаны",
            "Показ карточки вверху",
        ] {
            assert_eq!(goal(s), Some(Goal::Visual), "{s}");
        }
    }

    #[test]
    fn facts_about_documents_are_not_visual_defects() {
        for query in [
            "Найди максимальное число страниц по свежей публикации разработчика",
            "Сколько страниц допускается по документации с сайта?",
            "Посчитай 544 страницы по 8 страниц на лист",
            "Какое расширение файла у документа?",
            "What file extension does the exporter use?",
            "Сколько секунд сейчас стоит в настройках поста?",
        ] {
            assert_eq!(goal(query), Some(Goal::General), "{query}");
        }
        for query in [
            "После обновления страница пропала",
            "Не нажимается кнопка в узком окне",
            "Узкая панель опять обрезана",
            "В расширении нет нужной карточки",
        ] {
            assert_eq!(goal(query), Some(Goal::Visual), "{query}");
        }
    }
    #[test]
    fn interactive_design_is_distinct_from_a_document_or_screenshot() {
        assert_eq!(
            goal("Смоделировать юзерэкспириенс от и до"),
            Some(Goal::Journey)
        );
        for s in [
            "Сверстай страницу портфолио",
            "Исправь выбор расширения файлов в диалоге с кнопкой",
            "Redesign the web page",
            "сломано и неюзпбельно, весь интерфейс",
            "На сайте кнопки наезжают одна на другую",
            "полностью понять ТЗ для этой страницы и в том же стиле нормально соберешь все?",
            "Пройди весь путь пользователя в форме",
            "Test the user flow on the dashboard",
        ] {
            assert_eq!(goal(s), Some(Goal::Usability), "{s}");
        }
        for s in [
            "Сделай 12 страниц по четыре наклейки на лист",
            "На сайте производителя проверь максимальное число страниц",
            "Исправь текст в файле макета печати",
            "Сделай скриншот сайта",
            "Объясни что такое usability",
            "только скриншот, не нажимай кнопки",
            "По скриншоту проверь удобство формы",
            "не открывай сайт, просто сделай CSS кнопки",
            "Сделай расчёт по размерам экрана",
            "What is the file extension?",
        ] {
            assert_ne!(goal(s), Some(Goal::Usability), "{s}");
        }
    }
    #[test]
    fn workflow_requires_more_than_a_green_health_route() {
        let mut h = Vec::from(pair("bash", "curl /health", "200", false));
        h.extend(pair("bash", "curl /login", "302", false));
        h.extend(pair("bash", "curl /api/queue", "Redirect to /login", false));
        assert_eq!(gap(Goal::Workflow, &h), Some(WORKFLOW));
        h.extend(pair(
            "bash",
            "curl /api/queue",
            "HTTP/1.1 500 Internal Server Error",
            false,
        ));
        assert_eq!(gap(Goal::Workflow, &h), Some(WORKFLOW));
        h.extend(pair("bash", "curl /api/queue", r#"{"count":3}"#, false));
        assert_eq!(gap(Goal::Workflow, &h), None);
        h.extend(pair("edit", "app.py", "ok", false));
        assert_eq!(gap(Goal::Workflow, &h), Some(WORKFLOW));
    }
    #[test]
    fn visual_edit_requires_current_render_and_interaction() {
        let mut h = Vec::from(pair("apply_patch", "card.css", "ok", false));
        h.extend(pair("bash", "npm run build", "ok", false));
        h.extend(pair("browser", "screenshot", "saved proof.png", false));
        assert_eq!(gap(Goal::Visual, &h), Some(VISUAL));
        h.extend(pair("browser", "click", "ok", false));
        h.push(message(
            Role::User,
            ContentBlock::Image {
                media_type: "image/png".into(),
                data: "image data".into(),
            },
        ));
        assert_eq!(gap(Goal::Visual, &h), None);
        h.extend(pair("edit", "card.css", "ok", false));
        h.extend(pair("browser", "screenshot", "unavailable", true));
        h.extend(pair("bash", "dir", "proof.png", false));
        assert_eq!(gap(Goal::Visual, &h), Some(VISUAL));
        h.extend(pair(
            "bash",
            "playwright assert card",
            "{\"visible\":true,\"width\":80}",
            false,
        ));
        assert_eq!(gap(Goal::Visual, &h), None);
    }
    #[test]
    fn failed_display_switch_route_but_never_override_a_new_instruction_or_pending_question() {
        let mut h = Vec::from(pair("browser", "screenshot", "access denied", true));
        assert_eq!(gap(Goal::Visual, &h), Some(VISUAL));
        h.push(message(
            Role::User,
            ContentBlock::Text {
                text: "СТОП".into(),
                cache_control: None,
            },
        ));
        assert_eq!(gap(Goal::Visual, &h), None);
        h.pop();
        h.extend(pair("ask_dragon", "", "{\"state\":\"pending\"}", false));
        assert_eq!(gap(Goal::Visual, &h), None);
        assert_eq!(gap(Goal::Visual, &[]), None);
        assert_eq!(
            gap(Goal::Visual, &pair("read", "readme", "ok", false)),
            None
        );
    }
    #[test]
    fn inspection_and_nouns_do_not_manufacture_an_unverified_change() {
        for name in [
            "inspect_installation",
            "read_installed_version",
            "deployment_status",
            "get_last_update",
            "can_apply_patch",
            "is_update_pending",
            "lookup_publisher",
            "list_pending_updates",
            "check_for_update",
            "preview_patch",
            "cursor_move",
            "mouse_move",
            "mcp__publish_tools__get_install_path",
            "mcp__build__inspect-deployment",
        ] {
            let h = pair(name, "", r#"{"active":7,"prepared":5}"#, false);
            assert_eq!(gap(Goal::General, &h), None, "{name}");
            assert!(!probe(name, &json!({})).change, "{name}");
        }
        for name in [
            "install_driver",
            "update_status",
            "status_update",
            "package_install",
            "profile_save",
            "save_settings",
            "mcp__reader__profile_update",
            "apply_station",
            "deployment_apply",
            "mcp__read_only_view__write_file",
            "patch",
            "order-submit",
        ] {
            let h = pair(name, "", "accepted", false);
            assert_eq!(gap(Goal::General, &h), Some(VERIFY), "{name}");
        }
    }

    #[test]
    fn applies_to_new_domains_and_leaves_direct_chat_alone() {
        let g = goal("駐車券のCSVが壊れました").unwrap();
        assert_eq!(g, Goal::General);
        assert_eq!(gap(g, &[]), None);
        let mut h = Vec::from(pair("batch_save", "rows", "accepted", false));
        h.extend(pair("todo", "done", "ok", false));
        assert_eq!(gap(g, &h), Some(VERIFY));
        h.extend(pair("receipt_read", "rows", "[17,18]", false));
        assert_eq!(gap(g, &h), None);
        h.extend(pair("save_settings", "size", "ok", false));
        assert_eq!(gap(g, &h), Some(VERIFY));
        h.extend(pair("export_preview", "job", "valid archive", false));
        assert_eq!(gap(g, &h), None);
    }
    #[test]
    fn check_the_medium_and_reject_shallow_source_evidence() {
        assert_eq!(
            goal("карточка заказа в JSON. Сайт открывать нельзя"),
            Some(Goal::General)
        );
        let mut h = Vec::from(pair("apply_patch", "worker.py", "ok", false));
        h.extend(pair("read", "worker.py", "class Worker", false));
        h.extend(pair("bash", "git status", "modified", false));
        assert_eq!(gap(Goal::General, &h), Some(VERIFY));
        h.extend(pair("bash", "pytest -q", "7 passed", false));
        assert_eq!(gap(Goal::General, &h), None);
    }
    #[test]
    fn failed_route_then_verify_a_real_fix_bounded_by_actual_progress() {
        let mut t = Turn::start("origin", Goal::General);
        let mut h = Vec::from(pair("scanner", "no flags", "not found", true));
        assert_eq!(t.next(&h), Some(RETRY));
        assert_eq!(t.next(&h), None);
        h.extend(pair("other_scanner", "read status", "broken", true));
        assert_eq!(t.next(&h), None);
        h.extend(pair("save_mapping", "units", "ok", false));
        assert_eq!(t.next(&h), Some(VERIFY));
        h.extend(pair("save_mapping", "value", "ok", false));
        assert_eq!(t.next(&h), None);
    }
    #[test]
    fn dont_repeat_a_failed_side_channel_when_result_is_verified() {
        let mut h = Vec::from(pair("catalog_read", "", "price 300 approved 300", false));
        h.extend(pair("feed_read", "", "price 300", false));
        h.extend(pair("price_panel", "", "offline", true));
        assert_eq!(gap(Goal::General, &h), None);
        let mut h = Vec::from(pair("catalog_save", "", "accepted", false));
        h.extend(pair("feed_rebuild", "", "ok", false));
        h.extend(pair("ask_dragon", "", r#"{"state":"pending"}"#, false));
        assert_eq!(gap(Goal::General, &h), None);
    }

    #[test]
    fn rephrasing_a_search_does_not_make_the_same_results_new() {
        fn search(query: &str, url: &str, options: serde_json::Value) -> [StoredMessage; 2] {
            let content =
                format!("Search results for: {query}\n\n1. **Title**\n   {url}\n   Body.");
            let mut items = pair("websearch", "", &content, false);
            if let ContentBlock::ToolUse { input, .. } = &mut items[0].content[0] {
                *input = options;
                input["query"] = json!(query);
            }
            items
        }
        let url = "https://example.invalid/edition";
        let mut h = Vec::from(search("q1", url, json!({})));
        h.extend(pair("read", "notes", "short", false));
        h.extend(search("q2", url, json!({})));
        assert!(!repeated(&h, "first"));
        let mut unique = h.clone();
        unique.extend(search("q3", "https://example.invalid/new", json!({})));
        assert!(!repeated(&unique, "first"));
        let mut multi = h.clone();
        multi.extend(search("q3", url, json!({"server":"other"})));
        assert!(!repeated(&multi, "first"));
        let mut limit = h.clone();
        limit.extend(search("q3", url, json!({"num_results":50})));
        assert!(!repeated(&limit, "first"));
        h.extend(search("q3", url, json!({})));
        assert!(repeated(&h, "first"));
        h.extend(pair("publish", "notes", "saved", false));
        h.extend(search("q4", url, json!({})));
        assert!(!repeated(&h, "first"));
        assert!(search_body("websearch", &json!({"query":"p"}), "Nothing yet").is_none());
        assert!(search_body("catalog_read", &json!({"text":"a"}), url).is_none());
        assert!(search_body("document_search", &json!({"query":"p"}), url).is_some());
    }

    #[test]
    fn repeated_reads_and_identical_failed_routes_stop_being_useful() {
        let mut h = Vec::from(pair("catalog_read", "same", "860", false));
        h.extend(pair("catalog_read", "same", "860", false));
        assert!(!repeated(&h, "user"));
        h.extend(pair("catalog_read", "same", "860", false));
        assert!(repeated(&h, "user"));
        h.extend(pair("catalog_save", "different", "ok", false));
        h.extend(pair("catalog_read", "same", "860", false));
        assert!(!repeated(&h, "user"));
        h.extend(pair("price_panel", "", "offline", true));
        h.extend(pair("price_panel", "", "offline", true));
        assert!(repeated(&h, "user"));
        h.extend(pair("price_panel", "", "ready", false));
        assert!(!repeated(&h, "user"));
        for _ in 0..5 {
            h.extend(pair("poll_job", "", "busy", false));
        }
        assert!(!repeated(&h, "user"));
    }
}

#[cfg(test)]
mod runtime_tests {
    use super::*;
    use crate::provider::EventStream;
    use crate::tool::{Tool, ToolOutput};
    use jcode_env::EnvVarGuard;
    use serde_json::{Value, json};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct OfflineScreen;
    #[async_trait::async_trait]
    impl Tool for OfflineScreen {
        fn name(&self) -> &str {
            "browser_fixture"
        }
        fn description(&self) -> &str {
            "Test only"
        }
        fn parameters_schema(&self) -> Value {
            json!({"type":"object"})
        }
        async fn execute(&self, _: Value, _: ToolContext) -> Result<ToolOutput> {
            anyhow::bail!("screen unavailable")
        }
    }

    struct Script(AtomicUsize);
    #[async_trait::async_trait]
    impl Provider for Script {
        async fn complete(
            &self,
            msgs: &[Message],
            _: &[ToolDefinition],
            _: &str,
            _: Option<&str>,
        ) -> Result<EventStream> {
            let turn = self.0.fetch_add(1, Ordering::SeqCst);
            let events = match turn {
                0 => vec![
                    StreamEvent::ToolUseStart {
                        id: "ui-attempt".into(),
                        name: "browser_fixture".into(),
                    },
                    StreamEvent::ToolInputDelta(r#"{"command":"screenshot"}"#.into()),
                    StreamEvent::ToolUseEnd,
                    StreamEvent::MessageEnd {
                        stop_reason: Some("tool_use".into()),
                    },
                ],
                1 => vec![
                    StreamEvent::TextDelta("Экран недоступен.".into()),
                    StreamEvent::MessageEnd {
                        stop_reason: Some("stop".into()),
                    },
                ],
                2 => {
                    assert!(msgs.iter().flat_map(|m|m.content.iter()).any(|b| matches!(b,ContentBlock::Text{text,..} if text.contains("Проверь результат в самом интерфейсе"))));
                    vec![
                        StreamEvent::TextDelta("Второй проход".into()),
                        StreamEvent::MessageEnd {
                            stop_reason: Some("stop".into()),
                        },
                    ]
                }
                _ => anyhow::bail!("unexpected repeated nudge"),
            };
            Ok(Box::pin(futures::stream::iter(events.into_iter().map(Ok))))
        }
        fn name(&self) -> &str {
            "follow-through-test"
        }
        fn model(&self) -> String {
            "fixture".into()
        }
        fn fork(&self) -> Arc<dyn Provider> {
            Arc::new(Self(AtomicUsize::new(0)))
        }
    }
    #[tokio::test]
    async fn follow_through_once_on_real_turn_in_both_loops() -> Result<()> {
        let _lock = crate::storage::lock_test_env();
        let dir = tempfile::tempdir()?;
        let _home = EnvVarGuard::set("JCODE_HOME", dir.path());
        let _no_hooks = EnvVarGuard::set("JCODE_HOOKS_DISABLED", "1");
        let _no_memory = EnvVarGuard::set("JCODE_HINDSIGHT_MEMORY_ENABLED", "false");
        let _no_auto = EnvVarGuard::set("JCODE_RUN_AUTO_POKE", "off");
        let health = dir.path().join("tools/jc-health");
        std::fs::create_dir_all(&health)?;
        for (streaming, enable) in [(false, false), (false, true), (true, true)] {
            if enable {
                std::fs::write(health.join("finish.enabled"), "fixture")?;
            }
            let provider = Arc::new(Script(AtomicUsize::new(0)));
            let registry = Registry::empty();
            registry
                .register("browser_fixture".into(), Arc::new(OfflineScreen))
                .await;
            let mut agent = Agent::new(provider.clone(), registry);
            agent.session.is_debug = false;
            let request = "в расширении пропала карточка";
            if streaming {
                let (tx, _rx) = mpsc::unbounded_channel();
                agent
                    .run_once_streaming_mpsc(request, vec![], None, tx)
                    .await?;
            } else {
                agent.run_once(request).await?;
            }
            assert_eq!(
                provider.0.load(Ordering::SeqCst),
                if enable { 3 } else { 2 },
                "stream={streaming} enabled={enable}"
            );
            assert_eq!(agent.session.messages.iter().filter(|m|m.has_context_display_role()&&m.content.iter().any(|b|matches!(b,ContentBlock::Text{text,..} if text==localized(VISUAL,true)))).count(),usize::from(enable));
        }
        Ok(())
    }

    #[tokio::test]
    async fn follow_through_never_asks_for_an_unavailable_todo_tool() -> Result<()> {
        let _lock = crate::storage::lock_test_env();
        let dir = tempfile::tempdir()?;
        let _home = EnvVarGuard::set("JCODE_HOME", dir.path());
        let _disable = EnvVarGuard::set("JCODE_HOOKS_DISABLED", "1");
        let mut agent = Agent::new(Arc::new(Script(AtomicUsize::new(0))), Registry::empty());
        let nudge = super::super::interrupts::SwarmNudge::default();
        for i in 0..9 {
            let id = format!("q{i}");
            agent.add_message(
                Role::Assistant,
                vec![ContentBlock::ToolUse {
                    id: id.clone(),
                    name: "browser_fixture".into(),
                    input: json!({}),
                    thought_signature: None,
                }],
            );
            agent.add_message(
                Role::User,
                vec![ContentBlock::ToolResult {
                    tool_use_id: id,
                    content: "ok".into(),
                    is_error: None,
                }],
            );
        }
        let hidden = [ToolDefinition::new("browser_fixture", "test", json!({}))];
        let visible = [ToolDefinition::new("todo", "test", json!({}))];
        let len = agent.session.messages.len();
        let _ = agent.take_post_tool_soft_interrupt(&nudge, &hidden);
        assert_eq!(agent.session.messages.len(), len);
        let _ = agent.take_post_tool_soft_interrupt(&nudge, &visible);
        assert_eq!(agent.session.messages.len(), len + 1);
        Ok(())
    }
}
