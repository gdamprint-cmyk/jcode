//! Optional local, one-shot check at natural end of a user turn. This only
//! requests more work from the model. It never calls tools, grants permission,
//! repeats a write, or certifies success. No transcript is exported.
use super::*;

const VISUAL: &str = "[auto] Check the actual UI outcome before finishing. Work forward now. Match the requested app, profile, loaded build and target state. A build, file, PID or saved screenshot cannot show that the user sees the right thing. Use the next independent route when one fails (app API, DOM/UIA, private browser or test desktop with the actual build). Reproduce a missing state with safe positive and negative data, inspect the rendered result and bounds after the last change, exercise relevant controls and verify their effect. Repair and retest within scope. Don't send the user to take screenshots or do your checks. Respect explicit limits, authorization, privacy and live work. Skip any checks already satisfied. Never repeat a side effect to obtain proof.";
const WORKFLOW: &str = "[auto] Check the reported malfunction end to end now. Treat a current failure report as a request to restore the affected workflow within existing authority. Health, port and login responses alone do not exercise it. Follow the actual client and its data path in the intended environment. If one route fails use independent evidence (app diagnostics, traces, a safe representative transaction, isolated replay). Fix a confirmed cause within scope, then repeat the affected operation safely. Respect explicit limits and existing access. Never bypass login, disrupt live work or repeat a side effect to get proof.";

fn any(s: &str, words: &[&str]) -> bool {
    words.iter().any(|word| s.contains(word))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Goal {
    Visual,
    Workflow,
}
impl Goal {
    pub(super) fn reminder(self) -> &'static str {
        match self {
            Goal::Workflow => {
                "Если это текущая жалоба на сбой, цель — восстановленная операция. Найденная причина и воспроизведённый сбой означают, что пора чинить. В пределах задачи и полномочий исправь причину и добейся прохождения исходного сценария. Если он исправен, докажи это реальным путём данных. Явные ограничения и запрос только на разбор соблюдай. Защищай рабочие операции и доступ."
            }
            Goal::Visual => {
                "Если задача про изменение или сбой интерфейса, доведи до работающего состояния на нужной поверхности. При отказе захвата экрана самостоятельно смени инструмент или воспроизведи ту же сборку изолированно. Найденное расхождение исправь и повтори проверку после последней правки. Осмотри отрисовку и границы, проверь состояние с данными и пустое. Соблюдай явные ограничения и полномочия."
            }
        }
    }
}

fn goal(request: &str) -> Option<Goal> {
    if request.len() > 12000 {
        return None;
    }
    let r = request.trim().to_lowercase();
    if r.is_empty()
        || r.starts_with('[') && !r.starts_with("[image")
        || r.starts_with('/')
        || r.starts_with('<')
        || matches!(
            r.trim_end_matches(['.', '!', '?']),
            "стой" | "стоп" | "stop" | "отмена" | "хватит"
        )
        || any(
            &r,
            &[
                "остановись",
                "прекрати",
                "ничего не делай",
                "ничего не меняй",
                "не трогай",
                "не чини",
                "не исправляй",
                "только объясни",
                "только диагност",
                "только посмотри",
                "только проверь",
                "только разбор",
                "разбери текст",
                "без ремонта",
                "только объяснение",
                "только ответ",
                "только анализ",
                "только скажи",
                "только план",
                "без изменений",
                "без правок",
                "без проверки",
                "не проверяй",
                "do not change",
                "don't change",
                "do not fix",
                "diagnosis only",
                "diagnose only",
                "read-only",
                "explain only",
                "stop working",
                "no changes",
                "не продолжай",
            ],
        )
    {
        return None;
    }
    let symptom = any(
        &r,
        &[
            "отвалил",
            "отъеха",
            "отвали",
            "сбоить",
            "сломал",
            "не пускает",
            "недоступен",
            "лежит",
            "не открыва",
            "перестал",
            "не работа",
            "не запуска",
            "упал",
            "недоступ",
            "сломан",
            "не груз",
            "пропал",
            "не вид",
            "не появ",
            "is down",
            "broken",
            "not working",
            "missing",
            "won't load",
            "not showing",
        ],
    );
    let visual = any(
        &r,
        &[
            "расширен",
            "расгширен",
            "дополнени",
            "значок",
            "карточк",
            "интерфейс",
            "кнопк",
            "вёрстк",
            "верстк",
            "виджет",
            "на экран",
            "дракон",
            "страниц",
            "панель",
            "панели",
            "окошк",
            "в окне",
            "скриншот",
            " ui ",
            "визуал",
            "frontend",
            "button",
            "extension",
            "dialog",
            "widget",
            "layout",
            "desktop pet",
        ],
    );
    let web = any(
        &r,
        &[
            "бекенд",
            "бэкенд",
            "выдача",
            "выдачей",
            "очередь",
            "очереди",
            "вебхук",
            "выгрузк",
            "бекэнд",
            "сайт",
            "шлюз",
            "сервер",
            "сервис",
            "backend",
            "website",
            "gateway",
            "service",
            "server",
            " api ",
        ],
    );
    if symptom && web {
        return Some(Goal::Workflow);
    }
    if visual
        || (r.starts_with("[image")
            && any(
                &r,
                &["где", "показыва", "пропал", "поехал", "не так", "не то"],
            ))
    {
        return Some(Goal::Visual);
    }
    None
}

#[derive(Default)]
struct Trace {
    changed: bool,
    rendered: bool,
    exercised: bool,
    shallow: bool,
    deep: bool,
    failed_view: bool,
    waiting: bool,
    tool: bool,
}
#[derive(Default)]
struct Probe {
    view: bool,
    action: bool,
    health: bool,
    workflow: bool,
    change: bool,
    asks: bool,
}

fn probe(name: &str, args: &serde_json::Value) -> Probe {
    let mut p = Probe::default();
    p.asks = matches!(name, "ask_dragon" | "ask_user" | "request_user_input");
    p.change = matches!(
        name,
        "write" | "edit" | "apply_patch" | "multiedit" | "file_write"
    );
    if p.change || p.asks {
        return p;
    }
    if !any(
        name,
        &[
            "bash",
            "shell",
            "exec",
            "browser",
            "mcp",
            "computer",
            "image",
            "screenshot",
            "webfetch",
            "playwright",
            "bg",
            "view",
            "powershell",
            "http",
            "read",
        ],
    ) {
        return p;
    }
    // Ignore intent strings. They describe expectations, never observations.
    let cmd = args
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(key, _)| !matches!(key.as_str(), "intent" | "description" | "reason" | "stdin"))
        .filter_map(|(_, v)| v.as_str())
        .flat_map(|s| s.chars().chain([' ']))
        .take(8192)
        .collect::<String>()
        .to_lowercase();
    let is_client = any(name, &["browser", "computer", "playwright"]);
    let script = any(
        name,
        &[
            "bash",
            "shell",
            "exec",
            "powershell",
            "bg",
            "mcp",
            "playwright",
        ],
    );
    p.health = name != "read"
        && any(
            &cmd,
            &[
                "/health",
                "/status",
                "healthz",
                "get-nettcpconnection",
                "netstat ",
                "test-netconnection",
                "/login",
            ],
        );
    p.workflow = name != "read"
        && !p.health
        && (any(
            &cmd,
            &[
                "/api/",
                "/graphql",
                "/orders",
                "/queue",
                "rpc/",
                "e2e",
                "workflow-test",
            ],
        ) || is_client
            && any(
                &cmd,
                &["snapshot", "evaluate", "locator", "network", "visible"],
            ));
    p.change = script
        && any(
            &cmd,
            &[
                "git apply",
                "apply_patch",
                "set-content",
                "writealltext",
                "write_text(",
                "copy-item",
                "deploy.ps1",
                "npm run deploy",
                "dotnet publish",
                "update-extension",
            ],
        );
    p.view = is_client
        || any(name, &["screenshot", "view_image"])
        || any(
            &cmd,
            &[
                "screenshot",
                "snapshot",
                "getboundingclientrect",
                "getboundingbox",
                "isvisible",
                "is_visible",
                "to_be_visible",
                "playwright",
                "ui automation",
                "windowfrompoint",
                "visual-test",
                "visual_test",
                "inspect-ui",
                "jc-ui-proof",
            ],
        );
    p.action = p.view
        && any(
            &cmd,
            &[
                "click",
                "press",
                "select",
                "evaluate",
                "visible",
                "bounding",
                "windowfrompoint",
                "assert",
                "visual-test",
                "visual_test",
                "inspect-ui",
                "jc-ui-proof",
            ],
        );
    p
}
fn gap(goal: Goal, history: &[StoredMessage]) -> Option<&'static str> {
    let mut t = Trace::default();
    let mut pending = HashMap::new();
    let mut allow_image = false;
    for m in history {
        if m.has_context_display_role() {
            continue;
        }
        if m.role == Role::User && m.content.iter().any(|b| matches!(b,ContentBlock::Text{text,..} if !text.trim().is_empty() && !text.starts_with("[auto]"))) && !m.content.iter().any(|b| matches!(b,ContentBlock::ToolResult{..})) {
            // A newer instruction, including a stop, wins over this turn's goal.
            return None;
        }
        for b in &m.content {
            match b {
                ContentBlock::ToolUse {
                    id, name, input, ..
                } if m.role == Role::Assistant => {
                    pending.insert(id.as_str(), probe(name, input));
                    allow_image = false;
                }
                ContentBlock::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                } => {
                    let Some(p) = pending.remove(tool_use_id.as_str()) else {
                        continue;
                    };
                    let output = content
                        .chars()
                        .take(3072)
                        .collect::<String>()
                        .to_lowercase();
                    let failed = *is_error == Some(true)
                        || any(
                            &output,
                            &[
                                "access denied",
                                "permission denied",
                                "refused",
                                "timed out",
                                "unavailable",
                                "нет доступа",
                                "недоступен",
                                "\"ok\":false",
                                "\"ok\": false",
                                "traceback (most recent call",
                                "failed to capture",
                                "not connected",
                            ],
                        );
                    t.tool = true;
                    t.shallow |= p.health;
                    if p.workflow {
                        t.shallow = true;
                        t.deep = !failed
                            && !output.trim().is_empty()
                            && !any(
                                &output,
                                &[
                                    "/login",
                                    "401 unauthorized",
                                    "403 forbidden",
                                    "войти через",
                                    "502",
                                    "500 internal",
                                    "status 500",
                                    "http 500",
                                    "http/1.1 5",
                                    "503 service",
                                    "error:",
                                    "failed",
                                    "ошибка",
                                    "timeout",
                                    "status=500",
                                    "\"status\":500",
                                    "\"status\": 500",
                                ],
                            );
                    }
                    allow_image = p.view && !failed;
                    if failed {
                        if p.view {
                            t.failed_view = true;
                        }
                        continue;
                    }
                    if p.asks && any(&output, &["pending", "queued", "waiting"]) {
                        t.waiting = true;
                    }
                    if p.change {
                        t.changed = true;
                        t.rendered = false;
                        t.exercised = false;
                        t.deep = false;
                        t.failed_view = false;
                    }
                    let observed = !output.trim().is_empty();

                    if p.view && observed {
                        t.exercised |= p.action;
                        // A path or a mention of a screenshot is insufficient.
                        if any(
                            &output,
                            &[
                                "\"visible\":true",
                                "\"visible\": true",
                                "\"in_viewport\":true",
                                "\"in_viewport\": true",
                                "rendered bounds",
                                "visual checks passed",
                                "visual-proof ok",
                                "\"onscreen\":true",
                                "\"onscreen\": true",
                                "\"isoffscreen\":false",
                            ],
                        ) {
                            t.rendered = true;
                            t.failed_view = false;
                        }
                    }
                }
                ContentBlock::Image { data, .. }
                    if allow_image && !data.is_empty() && m.role == Role::User =>
                {
                    t.rendered = true;
                    t.failed_view = false;
                    allow_image = false;
                }
                _ => (),
            }
        }
    }
    if t.waiting || !pending.is_empty() || !t.tool {
        return None;
    }
    match goal {
        Goal::Workflow if t.shallow && !t.deep => Some(WORKFLOW),
        Goal::Visual
            if (t.changed || t.failed_view) && !(t.rendered && t.exercised && !t.failed_view) =>
        {
            Some(VISUAL)
        }
        _ => None,
    }
}

impl Agent {
    pub(super) fn start_follow_through(&mut self, request: &str, input_id: &str) {
        if self.suppress_skill_review
            || self.session.is_debug
            || self.session.is_canary
            || self.session.parent_id.is_some()
            || self.session.system_prompt.is_some()
            || self.provider.owns_agent_loop()
        {
            return;
        }
        if let Some(g) = goal(request)
            && crate::storage::jcode_dir()
                .is_ok_and(|h| h.join("tools/jc-health/finish.enabled").is_file())
        {
            self.follow_through = Some((input_id.to_owned(), g));
        }
    }

    pub(super) fn maybe_follow_through(&mut self, reason: Option<&str>) -> bool {
        let Some((id, g)) = self.follow_through.take() else {
            return false;
        };
        if self.is_graceful_shutdown()
            || self.has_soft_interrupts()
            || !matches!(
                reason,
                None | Some("end_turn" | "stop" | "complete" | "completed")
            )
        {
            return false;
        }
        let tail = &self.session.messages;
        let Some(start) = tail.iter().rposition(|m| m.id == id) else {
            return false;
        };
        let Some(message) = gap(g, &tail[start + 1..]) else {
            return false;
        };
        logging::info(&format!("WORKFLOW_FOLLOW_THROUGH gap={g:?}"));
        self.add_message_with_display_role(
            Role::User,
            vec![ContentBlock::Text {
                text: message.to_string(),
                cache_control: None,
            }],
            Some(StoredDisplayRole::System),
        );
        self.persist_session_best_effort("workflow follow-through");
        true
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
            "В чём смысл жизни?",
            "[auto] проверь экран",
        ] {
            assert_eq!(goal(s), None, "{s}");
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
                    assert!(msgs.iter().flat_map(|m|m.content.iter()).any(|b| matches!(b,ContentBlock::Text{text,..} if text.contains("Check the actual UI outcome"))));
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
            assert_eq!(
                agent
                    .session
                    .messages
                    .iter()
                    .filter(|m| m.has_context_display_role()
                        && m.content
                            .iter()
                            .any(|b| matches!(b,ContentBlock::Text{text,..} if text==VISUAL)))
                    .count(),
                usize::from(enable)
            );
        }
        Ok(())
    }
}
