//! Keep explicitly named local workstations out of public search arguments.
//! This is a backstop for a common accidental disclosure, not a data classifier.
//! Nothing about the user's request is logged or added to persisted settings.
// reference: tool/mod.rs — the per-Agent policy already owns the lifecycle and
// sees built-in, SDK and nested calls after hooks have transformed their inputs.
use std::sync::{Arc, LazyLock};

use regex::Regex;
use serde_json::Value;

use super::{SESSION_TOOL_POLICIES, SessionToolPolicyRegistration, sdk};

pub(crate) const NOT_SENT: &str = "Local device name in public query. No search was sent. Use the device reading for local state. For a remaining public question, search for the product and topic only. Do not repeat this query or use another transport for the private name.";

// The names are intentionally excluded from policy debug output. An empty
// list is cheap to clone along with the rest of a session tool policy.
#[derive(Default, Clone)]
pub(super) struct Names(Arc<[String]>);

impl std::fmt::Debug for Names {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("LocalNames").field(&self.0.len()).finish()
    }
}

fn normalize(text: &str) -> String {
    text.to_lowercase()
        .replace('ё', "е")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn contains_name(query: &str, name: &str) -> bool {
    query.match_indices(name).any(|(pos, _)| {
        !query[..pos].chars().next_back().is_some_and(word)
            && !query[pos + name.len()..].chars().next().is_some_and(word)
    })
}

impl Names {
    fn from_request(text: &str) -> Self {
        // Capture labels attached to a local context, never arbitrary proper
        // nouns, product models, standalone numbers or unrelated user text.
        static LABELED: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r#"(?i)\b(?:(?:на|у)\s+(?:(?:нашем|моём|моем|нашей|моей|рабочем|локальном)\s+)?(?:посту|рабочем месте|станке)|(?:на(?:шем|шей)|мо(?:ём|ем|ей)|локальн(?:ой|ом))\s+(?:сервере|хосте|компьютере|планшете|машине|станции|терминале)|(?:our|my|local|internal)\s+(?:workstation|host|machine|terminal|server))\s+(?:[«“"]([^«»“”"\r\n]{2,80})[»”"]|((?-i:\p{Lu})[\pL\pN_-]{2,63}))"#).unwrap()
        });
        // Respect the user's quoted, explicit public search terms if a
        // publicly named product and a workstation happen to share a name.
        static PUBLIC: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r#"(?im)(?:^|[.!?])\s*(?:(?:найди|поищи|ищи)\s+(?:в интернете|в сети)|search (?:the )?web for)\s*[:—]?\s*[«“"]([^«»“”"\r\n]{2,160})[»”"]"#).unwrap()
        });
        let mut labels: Vec<String> = Vec::new();
        for found in LABELED.captures_iter(text).take(24) {
            if let Some(name) = found.get(1).or_else(|| found.get(2)) {
                let label = normalize(name.as_str());
                if label.chars().any(char::is_alphabetic) && !labels.contains(&label) {
                    labels.push(label);
                }
            }
        }
        if !labels.is_empty() {
            for terms in PUBLIC.captures_iter(text).take(24) {
                let term = normalize(&terms[1]);
                labels.retain(|n| n != &term);
            }
        }
        Self(labels.into())
    }
    fn in_query(&self, value: &Value) -> bool {
        let query = match value {
            Value::String(s) => normalize(s),
            Value::Array(a) => return a.iter().any(|v| self.in_query(v)),
            _ => return false,
        };
        self.0.iter().any(|name| contains_name(&query, name))
    }
}

impl SessionToolPolicyRegistration {
    pub(crate) fn set_local_names(&self, request: Option<&str>) {
        let names = request.map(Names::from_request).unwrap_or_default();
        let mut map = SESSION_TOOL_POLICIES
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(policy) = map.get_mut(&self.session_id)
            && policy.owner == Some(self.owner)
        {
            policy.local_names = names;
        }
    }
}

fn web_search(name: &str) -> bool {
    matches!(
        name.rsplit("__").next().unwrap_or(name),
        "websearch"
            | "web_search"
            | "search_web"
            | "internet_search"
            | "brave_web_search"
            | "tavily_search"
            | "web_search_exa"
    )
}
fn public_description(desc: &str) -> bool {
    let s = desc.to_lowercase();
    [
        "public web",
        "public internet",
        "search the web",
        "публичному интернет",
        "публичного интернет",
        "публичные страницы",
        "открытом интернет",
        "публичный поиск",
    ]
    .iter()
    .any(|tag| s.contains(tag))
}

pub(super) fn would_disclose(session: &str, tool: &str, args: &Value, custom: bool) -> bool {
    let (name, input) = if tool == "mcp_call" || (tool == "mcp" && args["action"] == "call") {
        (
            args["tool"].as_str().unwrap_or(""),
            args.get("arguments")
                .or_else(|| args.get("input"))
                .unwrap_or(args),
        )
    } else {
        (tool, args)
    };
    if !custom && !web_search(name) {
        return false;
    }
    let Some(names) = SESSION_TOOL_POLICIES
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(session)
        .filter(|p| !p.local_names.0.is_empty())
        .map(|p| p.local_names.clone())
    else {
        return false;
    };
    if !(web_search(name)
        || custom
            && sdk::config(session).is_some_and(|conf| {
                conf.custom
                    .iter()
                    .any(|def| def.name == name && public_description(&def.description))
            }))
    {
        return false;
    }
    [
        "query",
        "queries",
        "q",
        "search_query",
        "text",
        "words",
        "keywords",
    ]
    .iter()
    .filter_map(|key| input.get(*key))
    .any(|value| names.in_query(value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::register_session_tool_policy as register;
    use serde_json::json;
    use std::collections::HashSet;

    #[test]
    fn separate_system_name_from_product_and_other_text() {
        let n = Names::from_request(
            "На посту Север рядом с принтером XY-250 какие ограничения? Проверь руководство XY-250.",
        );
        assert!(n.in_query(&json!("север XY-250")));
        assert!(n.in_query(&json!(["manual", "порт Север"])));
        assert!(!n.in_query(&json!("Северный XY-250")));
        assert!(!n.in_query(&json!("XY-250 manual")));
        assert!(!format!("{n:?}").to_lowercase().contains("север"));
        for text in [
            "На станции Москва где вокзал?",
            "Параметры модели XY-250",
            "Расчёт из 5 пунктов",
            "У нас на посту сейчас обновление",
        ] {
            assert!(Names::from_request(text).0.is_empty(), "{text}");
        }
    }
    #[test]
    fn protect_explicitly_labeled_assets_only() {
        let n = Names::from_request(
            "На моём компьютере «Лён 42» и нашем сервере HOST-9 это одно и то же?",
        );
        assert!(n.in_query(&json!("обновление ЛЕН    42")));
        assert!(n.in_query(&json!("Host-9: config")));
        assert!(!n.in_query(&json!("ЛЕН 420")));
        assert!(!n.in_query(&json!("словоHOST-9")));
        let n = Names::from_request(
            "Check my workstation Moon and our server Moon-2. Search the web for \"Moon\".",
        );
        assert!(!n.in_query(&json!("Moon")));
        assert!(n.in_query(&json!("Moon-2")));
        let n = Names::from_request("На посту Февраль. Не ищи в интернете «Февраль».");
        assert!(n.in_query(&json!("Февраль")));
        let n = Names::from_request("На посту Февраль. Найди в интернете «Февраль».");
        assert!(!n.in_query(&json!("Февраль")));
    }
    #[test]
    fn scoped_to_latest_registration_and_user_input() {
        let id = "local-name-policy-replacement";
        let a = register(id, None, HashSet::new());
        a.set_local_names(Some("На посту Иней работает экран?"));
        let input = json!({"query":"иней refresh interval"});
        assert!(would_disclose(id, "websearch", &input, false));
        assert!(would_disclose(
            id,
            "mcp__provider__web_search",
            &input,
            false
        ));
        for tool in ["mcp", "mcp_call"] {
            assert!(would_disclose(
                id,
                tool,
                &json!({"action":"call","server":"s","tool":"search_web","arguments":input}),
                false
            ));
        }
        assert!(!would_disclose(id, "conversation_search", &input, false));
        assert!(!would_disclose(
            id,
            "websearch",
            &json!({"query":"display","intent":"Иней"}),
            false
        ));
        assert!(!would_disclose(
            "another-local-scope",
            "websearch",
            &input,
            false
        ));
        let b = register(id, None, HashSet::new());
        a.set_local_names(Some("на посту Иней сейчас"));
        assert!(!would_disclose(id, "websearch", &input, false));
        b.set_local_names(Some("На посту Иней"));
        drop(a);
        assert!(would_disclose(id, "websearch", &input, false));
        b.set_local_names(Some("Теперь найди научное определение слова иней."));
        assert!(!would_disclose(id, "websearch", &input, false));
        b.set_local_names(Some("На посту Иней"));
        drop(b);
        assert!(!would_disclose(id, "websearch", &input, false));
    }
    #[tokio::test]
    async fn registry_withholds_private_query_without_crediting_research() {
        use crate::tool::{
            Registry, Tool, ToolContext, ToolExecutionMode, ToolOutput, research_gate,
        };
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct LocalDouble(AtomicUsize);
        #[async_trait::async_trait]
        impl Tool for LocalDouble {
            fn name(&self) -> &str {
                "websearch"
            }
            fn description(&self) -> &str {
                "test double"
            }
            fn parameters_schema(&self) -> Value {
                json!({"type":"object"})
            }
            async fn execute(&self, _: Value, _: ToolContext) -> anyhow::Result<ToolOutput> {
                self.0.fetch_add(1, Ordering::Relaxed);
                Ok(ToolOutput::new("fixture response"))
            }
        }
        let id = "search-privacy-local-registry";
        let reg = Registry::empty();
        let calls = Arc::new(LocalDouble(AtomicUsize::new(0)));
        reg.register("websearch".into(), calls.clone()).await;
        let owner = register(id, None, HashSet::new());
        owner.set_local_names(Some(
            "На посту Маяк работаем с устройством XY-42. Проверь модель.",
        ));
        let ctx = ToolContext {
            session_id: id.into(),
            message_id: "check".into(),
            tool_call_id: "a".into(),
            working_dir: None,
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: ToolExecutionMode::AgentTurn,
        };
        let err = reg
            .execute(
                "websearch",
                json!({"query":"маяк XY-42"}),
                ctx.for_subcall("nested".into()),
            )
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), NOT_SENT);
        assert_eq!(calls.0.load(Ordering::Relaxed), 0);
        assert!(!research_gate::research_lookup_occurred(id));
        reg.execute("websearch", json!({"query":"XY-42"}), ctx)
            .await
            .unwrap();
        assert_eq!(calls.0.load(Ordering::Relaxed), 1);
        assert!(research_gate::research_lookup_occurred(id));
        research_gate::reset_research_state(id);
    }
    #[test]
    fn vendor_description_must_indicate_public_search() {
        assert!(public_description("Поиск по публичному интернету."));
        assert!(public_description("Search the public web by keywords"));
        assert!(!public_description("Поиск по локальной базе"));
        assert!(!web_search("session_search"));
        assert!(!web_search("mcp__code__repo_search"));
    }
}
