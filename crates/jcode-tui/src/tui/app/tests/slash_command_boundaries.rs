#[test]
fn quit_command_asks_the_client_to_exit_instead_of_prompting_the_model() {
    // `/quit` was registered and advertised but had no dispatch, so typing it started
    // a model turn (same class as `/cancel` in issue #496).
    let mut app = create_test_app();

    assert!(
        super::commands_dispatch::dispatch_local_command(&mut app, "/quit"),
        "/quit must be claimed locally"
    );
    assert!(app.should_quit, "/quit must ask the client to exit");
    assert!(!app.pending_turn && !app.is_processing);
}

#[test]
fn every_local_ui_only_command_is_claimed_by_the_tui_dispatcher() {
    // `jcode_base::local_ui_command` is the shared list of commands that must never
    // reach a model: the TUI claims them here, and a transport without the picker
    // refuses them. If the TUI ever stops claiming one, a user typing it gets a
    // model prompt instead of the picker, which is the defect that list exists to
    // prevent.
    //
    // The picker commands spawn a blocking session-list load, so this needs a
    // runtime handle, exactly like the existing
    // `slash_resume_opens_session_picker_overlay_locally`.
    let runtime = tokio::runtime::Runtime::new().expect("test runtime");
    let _guard = runtime.enter();
    for command in crate::local_ui_command::LOCAL_UI_ONLY {
        let mut app = create_test_app();

        assert!(
            super::commands_dispatch::dispatch_local_command(&mut app, command.name),
            "{} must be claimed by the local slash-command dispatcher",
            command.name
        );
        assert!(
            !app.pending_turn && !app.is_processing,
            "{} must not start an agent turn",
            command.name
        );
        // `/screenshot-mode` flips a process-global capture flag. Leaving it on
        // would make later tests write signal files, so reset it after every
        // dispatch (a no-op for the other names).
        crate::tui::screenshot::disable();
    }
}

#[test]
fn bare_screenshot_command_shows_usage_instead_of_prompting_the_model() {
    // The bare name is registered and offered by autocomplete, but only
    // `/screenshot <state>` had a handler, so typing it and pressing Enter fell
    // through the dispatcher into a model turn.
    let mut app = create_test_app();

    assert!(
        super::commands_dispatch::dispatch_local_command(&mut app, "/screenshot"),
        "/screenshot must be claimed locally"
    );
    assert!(!app.pending_turn && !app.is_processing);
    let message = app
        .display_messages()
        .last()
        .cloned()
        .unwrap_or_else(|| panic!("/screenshot produced no display message"));
    assert!(
        message.content.contains("/screenshot <state>"),
        "the bare command must name its required argument: {message:?}"
    );
    assert!(
        message.content.contains("screenshot_watcher.sh"),
        "the bare command must say what performs the capture: {message:?}"
    );
}

#[test]
fn local_ui_only_list_and_the_dispatcher_agree_on_near_misses() {
    // The list must stay narrow: prompt text that merely mentions one of these
    // commands has to keep flowing to the model. `/model-status` is deliberately
    // NOT here - it is a real command (`/provider-test-coverage` alias), so the
    // dispatcher is supposed to claim it.
    for input in ["/resumes", "/savepoint", "/tmp/shot.png"] {
        assert!(
            crate::local_ui_command::classify(input).is_none(),
            "{input} must not be classified as a local UI command"
        );
        let mut app = create_test_app();
        assert!(
            !super::commands_dispatch::dispatch_local_command(&mut app, input),
            "{input} must not be claimed by the local dispatcher"
        );
    }
}

#[test]
fn known_slash_commands_dispatch_locally_without_starting_a_turn() {
    for (input, expected) in [
        ("/help compact", "/compact"),
        ("/help provider-test-coverage", "/provider-test-coverage"),
        ("/test help", "Usage: /test"),
    ] {
        let mut app = create_test_app();

        assert!(
            super::commands_dispatch::dispatch_local_command(&mut app, input),
            "{input} should be claimed by the local slash-command dispatcher"
        );
        assert!(
            !app.pending_turn && !app.is_processing,
            "{input} must not start an agent turn"
        );
        let message = app
            .display_messages()
            .last()
            .unwrap_or_else(|| panic!("{input} produced no display message"));
        assert_eq!(message.role, "system", "{input}: {message:?}");
        assert!(
            message.content.contains(expected),
            "{input}: expected {expected:?} in {:?}",
            message.content
        );
    }
}

#[test]
fn multiple_known_slash_commands_dispatch_in_order() {
    let mut app = create_test_app();

    assert!(super::commands_dispatch::dispatch_local_command(
        &mut app,
        "/help compact /test help"
    ));

    let messages = app.display_messages();
    assert_eq!(messages.len(), 2, "both slash commands should be handled");
    assert_eq!(messages[0].role, "system");
    assert!(messages[0].content.contains("/compact"));
    assert_eq!(messages[1].role, "system");
    assert!(messages[1].content.contains("Usage: /test"));
    assert!(!app.pending_turn && !app.is_processing);
}

#[test]
fn embedded_known_slash_command_after_whitespace_is_dispatched() {
    let mut app = create_test_app();

    assert!(super::commands_dispatch::dispatch_local_command(
        &mut app,
        "prefix /help"
    ));

    assert_eq!(app.display_messages().len(), 1);
    assert_ne!(app.display_messages()[0].role, "user");
    assert!(!app.pending_turn && !app.is_processing);
}

#[test]
fn embedded_autocomplete_replaces_only_the_active_token() {
    let mut app = create_test_app();
    app.input = "keep this /can and the rest".to_string();
    app.cursor_pos = "keep this /can".len();

    assert!(app.autocomplete());
    assert_eq!(app.input(), "keep this /cancel and the rest");
    assert_eq!(app.cursor_pos, "keep this /cancel".len());
}

#[test]
fn embedded_suggestions_follow_the_cursor_not_the_whole_buffer() {
    let mut app = create_test_app();
    app.input = "prefix /hel suffix".to_string();
    app.cursor_pos = "prefix /hel".len();

    let suggestions = app.get_suggestions_for(&app.input);
    assert!(suggestions.iter().any(|(command, _)| command == "/help"));
}

#[test]
fn quoted_and_code_known_slash_commands_remain_prompt_text() {
    let mut app = create_test_app();
    let prompt = "Explain the literal strings \"/help\", `/test`, and /tmp/shot.png.";
    app.input = prompt.to_string();
    app.cursor_pos = app.input.len();

    app.submit_input();

    assert!(
        app.pending_turn,
        "ordinary text should enter the local turn path"
    );
    assert!(app.is_processing);
    assert!(
        app.display_messages()
            .iter()
            .any(|message| { message.role == "user" && message.content == prompt })
    );
    assert!(matches!(
        app.session.messages.last().and_then(|message| message.content.last()),
        Some(crate::message::ContentBlock::Text { text, .. }) if text == prompt
    ));
    assert!(
        app.display_messages()
            .iter()
            .all(|message| message.role != "system" && message.role != "error"),
        "embedded command-looking text must not be dispatched locally"
    );
}

#[test]
fn command_prefix_literals_do_not_match_known_slash_commands() {
    for input in [
        "/helpful",
        "/testimony",
        "/pluginatic",
        "/compactly",
        "https://example.com/help",
        "/tmp/shot.png",
        "`/help`",
        "\"/test\"",
    ] {
        let mut app = create_test_app();

        assert!(
            !super::commands_dispatch::dispatch_local_command(&mut app, input),
            "{input} must not match a built-in command by prefix"
        );
        assert!(
            app.display_messages().is_empty(),
            "unmatched command-shaped text should not produce a built-in response: {input}"
        );
    }
}

#[test]
fn parser_handles_unicode_and_fenced_code_boundaries() {
    let commands = ["/help", "/review"];
    assert_eq!(
        super::slash_command_parser::find_known_commands("élan /help", &commands)
            .into_iter()
            .map(|matched| (matched.start, matched.name_end))
            .collect::<Vec<_>>(),
        vec![(6, 11)]
    );
    assert_eq!(
        super::slash_command_parser::find_known_commands("```\n/help\n``` /review", &commands),
        vec![super::slash_command_parser::SlashCommandMatch {
            start: "```\n/help\n``` ".len(),
            name_end: "```\n/help\n``` /review".len(),
        }]
    );
}
