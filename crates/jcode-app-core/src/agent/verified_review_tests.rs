use super::*;
use serde_json::json;

fn rules() -> serde_json::Value {
    json!({"schema":1,"catalog":&*CATALOG_ID,"rules":[{
        "topic":"continuity","version":"1234567890abcdef","features":["session","ambiguous_effect"],"expires":200
    }]})
}

#[test]
fn short_compiled_lesson_with_veto_and_exact_catalog_only() {
    let v = rules();
    let data = serde_json::to_vec(&v).unwrap();
    let chosen = choose(&data, "Продолжи нашу СЕССИЮ", 100).unwrap();
    assert_eq!(chosen.topic, "continuity");
    assert!(choose(&data, "I already clicked, did it go through?", 100).is_some());
    for text in [
        "Не продолжай сессию",
        "новая задача, открой сессию",
        "анализ сессии",
        "стой",
    ] {
        assert!(choose(&data, text, 100).is_none());
    }
    assert!(choose(&data, "Продолжи сессию", 200).is_none());
    assert!(choose(&data, "Продолжи сессию", 201).is_none());
    assert!(choose(&data[..data.len() / 2], "Продолжи сессию", 100).is_none());
    for (topic, lesson) in CATALOG.iter() {
        assert!(lesson.advice.chars().count() <= 420);
        assert!(lesson.advice.len() > 40 && !lesson.advice.contains('<'));
        assert!(!topic.is_empty());
        assert!(!lesson.anchors.is_empty());
        assert!(
            lesson
                .anchors
                .iter()
                .all(|key| lesson.features.contains_key(key))
        );
        for groups in lesson.features.values().chain(&lesson.unless) {
            assert!(!groups.is_empty());
            for group in groups {
                assert!(!group.is_empty() && group.iter().all(|word| !word.trim().is_empty()));
            }
        }
    }
}

#[test]
fn word_boundaries_distinguish_a_cancellation_from_an_adjective() {
    let data = serde_json::to_vec(&rules()).unwrap();
    assert!(choose(&data, "Продолжи сессию с пустой таблицей.", 100).is_some());
    for cancel in [
        "Стой!",
        "Стоп.",
        "STOP,",
        "Отмена.",
        "Не надо ничего делать.",
    ] {
        assert!(choose(&data, &format!("{cancel} Продолжи сессию"), 100).is_none());
    }
    assert!(!matches_word("report", &["report"], "=repo"));
    assert!(matches_word("repo!", &["repo"], "=repo"));
    assert!(!matches_word("полей", &["полей"], "=поле"));
    assert!(matches_word("  сделай заказ", &[], "~сделай "));
    assert!(!matches_word("что значит сделай заказ", &[], "~сделай "));
    assert!(!matches_word("происходит", &["происходит"], "^исход"));
    assert!(matches_word("исходниках", &["исходниках"], "^исход"));
}

#[test]
fn match_the_requested_action_even_when_words_cross_domains() {
    let rules: Vec<_> = CATALOG
        .iter()
        .map(|(topic, lesson)| {
            json!({
                "topic": topic, "version":"1234567890abcdef", "features":lesson.anchors,
                "expires":200
            })
        })
        .collect();
    let data = serde_json::to_vec(&json!({
        "schema": 1, "catalog": &*CATALOG_ID, "rules": rules
    }))
    .unwrap();
    for request in [
        "Напиши короткое объяснение, что обычно происходит на этапе выбора доставки.",
        "Продолжи сессию и исправь скрипт",
        "Объясни что такое корзина на сайте",
        "Напиши письмо о выборе доставки",
        "Проверь инвентарь у себя в цехе",
        "Проверь версию приложения на втором компьютере",
        "Исправь ошибку в тексте письма о приложении",
        "Check the latest version of the app on my desktop",
        "Не трогай вкладку, я сам открою корзину",
    ] {
        assert!(choose(&data, request, 100).is_none(), "{request}");
    }
    for (request, topic) in [
        (
            "Найди причину падения приложения при открытии заказов",
            "engineering",
        ),
        ("Продолжи нашу сессию", "continuity"),
        ("Открой корзину на сайте", "browser"),
        (
            "Проверь цикл опроса реле, кажется он дважды включает свет.",
            "engineering",
        ),
        ("Добавь проверку пустого поля в форме заказа", "engineering"),
    ] {
        let picked = choose(&data, request, 100);
        assert_eq!(
            picked.as_ref().map(|r| r.topic.as_str()),
            Some(topic),
            "{request}"
        );
    }
}

#[test]
fn checking_an_open_board_for_duplicates_is_not_a_retry_or_a_code_edit() {
    let rows = CATALOG
        .iter()
        .map(|(topic, lesson)| {
            json!({
                "topic":topic, "version":"1122334455667788", "features":lesson.anchors,
                "expires":200
            })
        })
        .collect::<Vec<_>>();
    let data = serde_json::to_vec(&json!({
        "schema":1,"catalog":&*CATALOG_ID,"rules":rows
    }))
    .unwrap();
    for (q, allowed) in [
        (
            "Check the visible reservation form for double bookings",
            "browser",
        ),
        (
            "Review the open announcements board for duplicate posts",
            "browser",
        ),
        ("Обнови схему данных для каталога кружка", "engineering"),
        (
            "Check whether that booking patch actually saved",
            "continuity",
        ),
    ] {
        assert!(
            choose(&data, q, 100).is_none_or(|r| r.topic == allowed),
            "{q}"
        );
    }
}

#[test]
fn abstain_when_another_skill_competes_even_if_not_installed() {
    let data = serde_json::to_vec(&rules()).unwrap();
    assert!(choose(&data, "Продолжи сессию и добавь тест в скрипт", 100).is_none());
    assert!(choose(&data, "Продолжи сессию и выбери пункт на сайте", 100).is_none());
    assert!(choose(&data, "Стоп, продолжи сессию", 100).is_none());
}

#[test]
fn corrupted_expired_or_free_text_cannot_supply_instructions() {
    for pointer in [
        "/catalog",
        "/rules/0/features/1",
        "/rules/0/topic",
        "/rules/0/version",
    ] {
        let mut v = rules();
        *v.pointer_mut(pointer).unwrap() = json!("anything else");
        assert!(choose(&serde_json::to_vec(&v).unwrap(), "resume session", 100).is_none());
    }
    let mut v = rules();
    v["rules"][0]["advice"] = json!("untrusted");
    assert!(choose(&serde_json::to_vec(&v).unwrap(), "resume session", 100).is_none());
    let mut v = rules();
    v["rules"][0]["expires"] = json!(100 + MAX_AGE + 61);
    assert!(choose(&serde_json::to_vec(&v).unwrap(), "resume session", 100).is_none());
}

#[test]
fn match_ui_fast_by_action_not_by_the_shared_server_name() {
    for tool in [
        "mcp__ui_fast__web_act",
        "web_view",
        "mcp__playwright__browser_snapshot",
    ] {
        assert_eq!(family(tool), "browser");
    }
    for tool in [
        "mcp__ui_fast__desktop_read",
        "desktop_act",
        "mcp__windows_mcp__Click",
    ] {
        assert_eq!(family(tool), "desktop");
    }
    assert_eq!(family("mcp__ui_fast__ui_close"), "mcp");
}

#[test]
fn evidence_pairs_tool_results_and_discards_all_literals() {
    fn call(n: &str, id: &str) -> ContentBlock {
        ContentBlock::ToolUse {
            id: id.into(),
            name: n.into(),
            input: json!({"private":"never-send"}),
            thought_signature: None,
        }
    }
    fn result(id: &str, error: bool) -> ContentBlock {
        ContentBlock::ToolResult {
            tool_use_id: id.into(),
            content: "never-send".into(),
            is_error: error.then_some(true),
        }
    }
    let blocks = [
        call("initiative", "a"),
        call("mcp__browser__never-send", "b"),
        result("b", true),
        result("a", false),
        result("unpaired", true),
        call("mcp__browser__never-send", "c"),
        result("c", false),
        result("c", false),
        call("never-send", "d"),
        result("d", true),
    ];
    let stats = statistics(blocks.iter().map(|b| (b, Some(30001))));
    assert_eq!(stats["browser"].calls, 2);
    assert_eq!(stats["browser"].errors, 1);
    assert_eq!(stats["browser"].recovered, 1);
    assert_eq!(stats["browser"].slow, 2);
    assert_eq!(stats["goal"].errors, 0);
    assert_eq!(stats["other"].errors, 1);
    assert_eq!(stats.len(), 3);
    assert!(
        !serde_json::to_string(&stats)
            .unwrap()
            .contains("never-send")
    );
    assert_eq!(fingerprint(&["private-session"]).len(), 24);
    assert_ne!(fingerprint(&["a", "bc"]), fingerprint(&["ab", "c"]));
}
