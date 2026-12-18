use crate::ambient_runner::AmbientRunnerHandle;
use crate::config::SafetyConfig;
use crate::logging;
use async_trait::async_trait;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

#[async_trait]
pub trait MessageChannel: Send + Sync {
    fn name(&self) -> &str;

    fn is_send_enabled(&self) -> bool;

    fn is_reply_enabled(&self) -> bool;

    async fn send(&self, text: &str) -> anyhow::Result<()>;

    async fn reply_loop(&self, runner: AmbientRunnerHandle);
}

#[derive(Clone)]
pub struct ChannelRegistry {
    channels: Vec<Arc<dyn MessageChannel>>,
}

impl ChannelRegistry {
    pub fn from_config(config: &SafetyConfig) -> Self {
        let mut channels: Vec<Arc<dyn MessageChannel>> = Vec::new();

        if config.telegram_enabled
            && let (Some(token), Some(chat_id)) = (
                config.telegram_bot_token.clone(),
                config.telegram_chat_id.clone(),
            )
        {
            logging::info(&format!(
                "registering telegram notification channel reply_enabled={}",
                config.telegram_reply_enabled
            ));
            channels.push(Arc::new(TelegramChannel::new(
                token,
                chat_id,
                config.telegram_reply_enabled,
            )));
        }

        if config.discord_enabled
            && let (Some(token), Some(channel_id)) = (
                config.discord_bot_token.clone(),
                config.discord_channel_id.clone(),
            )
        {
            let ambient_channel_id = channel_id.clone();
            // A session channel can also be the legacy ambient channel id. It must
            // not get two reply loops polling the same Discord channel.
            if config
                .discord_session_channels
                .iter()
                .any(|b| binding_channel_id(b).as_deref() == Some(ambient_channel_id.as_str()))
            {
                logging::warn(&format!(
                    "discord channel {} is both ambient and session-bound; ambient reply is disabled",
                    channel_id
                ));
            } else {
                logging::info(&format!(
                    "registering discord notification channel reply_enabled={}",
                    config.discord_reply_enabled
                ));
                channels.push(Arc::new(DiscordChannel::new(
                    token.clone(),
                    channel_id,
                    config.discord_reply_enabled,
                    config.discord_bot_user_id.clone(),
                    None,
                )));
            }
        }

        for binding in &config.discord_session_channels {
            let Some(channel_id) = binding_channel_id(binding) else {
                continue;
            };
            let working_dir = binding_working_dir(binding);
            logging::info(&format!(
                "registering discord session channel channel_id={} working_dir={}",
                channel_id,
                working_dir.as_deref().unwrap_or("server-default")
            ));
            let Some(session_token) = config.discord_bot_token.clone() else {
                logging::warn(
                    "discord_session_channels configured without a bot token; skipping"
                );
                break;
            };
            channels.push(Arc::new(DiscordChannel::new(
                session_token,
                channel_id,
                true,
                config.discord_bot_user_id.clone(),
                Some(DiscordSessionConfig { working_dir }),
            )));
        }

        if config.jade_relay_enabled {
            match (
                config.jade_relay_api_base.clone(),
                config.jade_relay_token.clone(),
                config.jade_relay_session_id.clone(),
            ) {
                (Some(api_base), Some(token), Some(session_id)) => {
                    // user_id defaults to the token id when not explicitly set.
                    let user_id = config
                        .jade_relay_user_id
                        .clone()
                        .or_else(|| config.jade_relay_token_id.clone())
                        .unwrap_or_else(|| "default".to_string());
                    logging::info(&format!(
                        "registering jade relay channel user={} session={} reply_enabled={}",
                        user_id, session_id, config.jade_relay_reply_enabled
                    ));
                    channels.push(Arc::new(JadeRelayChannel::new(
                        api_base,
                        token,
                        config.jade_relay_token_id.clone(),
                        user_id,
                        session_id,
                        config.jade_relay_reply_enabled,
                    )));
                }
                _ => {
                    logging::warn(
                        "jade_relay_enabled but api_base/token/session_id incomplete; skipping",
                    );
                }
            }
        }

        logging::debug(&format!(
            "channel registry initialized channel_count={}",
            channels.len()
        ));
        Self { channels }
    }

    pub fn send_all(&self, text: &str) {
        if tokio::runtime::Handle::try_current().is_err() {
            logging::warn("skipping channel send_all because no Tokio runtime is active");
            return;
        }
        for ch in self.channels.iter().filter(|c| c.is_send_enabled()) {
            let ch = Arc::clone(ch);
            let text = text.to_string();
            tokio::spawn(async move {
                logging::debug(&format!("sending notification via {}", ch.name()));
                if let Err(e) = ch.send(&text).await {
                    logging::error(&format!("{} notification failed: {}", ch.name(), e));
                }
            });
        }
    }

    pub fn spawn_reply_loops(&self, runner: &AmbientRunnerHandle) {
        for ch in self.channels.iter().filter(|c| c.is_reply_enabled()) {
            let ch = Arc::clone(ch);
            let runner = runner.clone();
            tokio::spawn(async move {
                logging::info(&format!("{} reply loop spawned", ch.name()));
                ch.reply_loop(runner).await;
            });
        }
    }

    pub fn channel_names(&self) -> Vec<String> {
        self.channels.iter().map(|c| c.name().to_string()).collect()
    }

    pub fn find_by_name(&self, name: &str) -> Option<Arc<dyn MessageChannel>> {
        let channel = self.channels.iter().find(|c| c.name() == name).cloned();
        if channel.is_none() {
            logging::debug(&format!("channel lookup missed name={name}"));
        }
        channel
    }

    pub fn send_enabled(&self) -> Vec<Arc<dyn MessageChannel>> {
        self.channels
            .iter()
            .filter(|c| c.is_send_enabled())
            .cloned()
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Telegram channel
// ---------------------------------------------------------------------------

pub struct TelegramChannel {
    token: String,
    chat_id: String,
    reply_enabled: bool,
    client: reqwest::Client,
    /// `/stop` typed while a turn is in flight.
    ///
    /// The reply loop cannot poll updates while it awaits the turn, so the turn's
    /// own progress loop looks for the command between edits and raises this
    /// flag. It is cleared before every turn, so a stop can never hit the next
    /// one.
    stop_requested: Arc<AtomicBool>,
    /// Highest `update_id` that already interrupted a turn.
    ///
    /// The main poll loop reads the same update after the turn is over; without
    /// this it would answer a `/stop` that already worked as if nothing had
    /// happened.
    stop_handled_upto: Arc<AtomicI64>,
    /// The last delivery could not use the stored session and answered from a new
    /// one.
    ///
    /// MEASURED 2026-12-03 08:35: the stored session was busy, the chat was moved
    /// to a fresh session, and the owner got an answer that knew nothing about the
    /// earlier conversation — reported by him as "странный ответ, непонятно,
    /// сделал или нет". A one-line notice makes that visible instead of silent.
    answered_from_new_session: Arc<AtomicBool>,
}

impl TelegramChannel {
    pub fn new(token: String, chat_id: String, reply_enabled: bool) -> Self {
        Self {
            token,
            chat_id,
            reply_enabled,
            client: crate::provider::shared_http_client(),
            stop_requested: Arc::new(AtomicBool::new(false)),
            stop_handled_upto: Arc::new(AtomicI64::new(-1)),
            answered_from_new_session: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Subscribe to the stored session and wait for the server to assign it.
    ///
    /// reference: tokio::time::timeout docs (https://docs.rs/tokio/latest/tokio/time/fn.timeout.html,
    /// read 2026-12-02): it returns Result<T, Elapsed> and cancels the inner future on
    /// expiry, which is the bound that keeps the reply loop from stalling.
    async fn attach(
        client: &mut crate::server::Client,
        target: Option<String>,
    ) -> anyhow::Result<()> {
        use crate::protocol::ServerEvent;

        let working_dir = telegram_working_dir();
        client
            .subscribe_with_info(working_dir.clone(), None, target, false, false)
            .await?;

        let attach_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            let remaining = attach_deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                anyhow::bail!("server did not assign a session within 30s");
            }
            match tokio::time::timeout(remaining, client.read_event()).await {
                Ok(Ok(ServerEvent::SessionId { session_id })) => {
                    store_telegram_session(&session_id);
                    // MEASURED 2026-12-02: an inbound that attaches and then has its
                    // turn interrupted by a landing never reaches the completion log
                    // line, so the only trace left was a session file mtime. The
                    // attach itself is the proof that the message left the ambient
                    // path, so it gets a line of its own.
                    logging::info(&format!(
                        "telegram: attached to session {} working_dir={}",
                        session_id,
                        working_dir.as_deref().unwrap_or("server-default")
                    ));
                    return Ok(());
                }
                Ok(Ok(ServerEvent::Error { message, .. })) => anyhow::bail!(message),
                Ok(Ok(_)) => continue,
                Ok(Err(e)) => anyhow::bail!(e),
                Err(_) => anyhow::bail!("server did not assign a session within 30s"),
            }
        }
    }

    /// Send the text on an attached client and collect the assistant answer.
    ///
    /// `progress` is the live view of the answer as it arrives; the telegram
    /// surface reads it from another task and edits one message, so a phone sees
    /// the turn grow instead of a silent wait.
    async fn run_turn(
        client: &mut crate::server::Client,
        text: &str,
        progress: Option<std::sync::Arc<std::sync::Mutex<String>>>,
        stop: Option<Arc<AtomicBool>>,
    ) -> anyhow::Result<String> {
        use crate::protocol::ServerEvent;

        let request_id = client.send_message(text).await?;
        let mut answer = String::new();
        let idle = std::time::Duration::from_secs(180);
        let mut cancel_sent = false;
        loop {
            // `/stop` is checked between events rather than by dropping the read:
            // `Client::read_event` reads a line into a local buffer, so cancelling
            // it mid-frame would lose the first half of the next event and break
            // the stream for the rest of the connection.
            if !cancel_sent
                && let Some(stop) = &stop
                && stop.load(Ordering::Relaxed)
            {
                match client.cancel().await {
                    Ok(_) => logging::info("telegram: /stop sent to the running turn"),
                    Err(e) => logging::warn(&format!("telegram: cancel request failed: {}", e)),
                }
                cancel_sent = true;
            }
            match tokio::time::timeout(idle, client.read_event()).await {
                Ok(Ok(ServerEvent::TextDelta { text })) => {
                    answer.push_str(&text);
                    if let Some(shared) = &progress
                        && let Ok(mut view) = shared.lock()
                    {
                        view.push_str(&text);
                    }
                }
                Ok(Ok(ServerEvent::TextReplace { text })) => {
                    answer = text;
                    if let Some(shared) = &progress
                        && let Ok(mut view) = shared.lock()
                    {
                        *view = answer.clone();
                    }
                }
                Ok(Ok(ServerEvent::RetryRollback { .. })) => {
                    answer.clear();
                    if let Some(shared) = &progress
                        && let Ok(mut view) = shared.lock()
                    {
                        view.clear();
                    }
                }
                Ok(Ok(ServerEvent::Done { id })) if id == request_id => break,
                Ok(Ok(ServerEvent::Error { id, message, .. })) if id == request_id => {
                    anyhow::bail!(message)
                }
                Ok(Ok(_)) => continue,
                Ok(Err(e)) => anyhow::bail!(e),
                Err(_) => anyhow::bail!("session produced no completion within 180s"),
            }
        }
        Ok(answer)
    }

    /// Deliver one message to a real session and return the assistant text.
    ///
    /// MEASURED 2026-12-02: this path used to be `runner.inject_message(..)`, which
    /// pushes the text into the ambient cycle. The owner requires the telegram
    /// surface and ambient to stay independent, so the message goes to a session
    /// through the server protocol instead: subscribe (reusing the stored session
    /// id for continuity), send the text, collect the answer.
    ///
    /// A stored session id can outlive its session file (deleted by hand, garbage
    /// collected, or written under another home). Without recovery every later
    /// message would fail forever with only an error in the chat, so a failed
    /// attach drops the stored id and retries once with a fresh session. The
    /// retry happens before the text is sent, so a long turn is never repeated.
    async fn deliver_to_session(
        &self,
        text: &str,
        progress: Option<std::sync::Arc<std::sync::Mutex<String>>>,
        stop: Option<Arc<AtomicBool>>,
    ) -> anyhow::Result<String> {
        let target = load_telegram_session();
        let mut client = crate::server::Client::connect().await?;
        if let Err(first) = Self::attach(&mut client, target.clone()).await {
            if target.is_none() {
                return Err(first);
            }
            logging::warn(&format!(
                "telegram: stored session unusable ({}), retrying with a fresh session",
                first
            ));
            clear_telegram_session();
            let mut fresh = crate::server::Client::connect().await?;
            Self::attach(&mut fresh, None).await?;
            self.answered_from_new_session
                .store(true, Ordering::Relaxed);
            return Self::run_turn(&mut fresh, text, progress, stop).await;
        }
        match Self::run_turn(&mut client, text, progress.clone(), stop.clone()).await {
            Ok(answer) => Ok(answer),
            // MEASURED 2026-12-02: the live delivery check hit this after a landing
            // interrupted a turn in the stored session. Without recovery the chat
            // went silent: the channel accepted the message and no answer came
            // back, with only an error line in the log.
            Err(e) if target.is_some() && session_busy_error(&e.to_string()) => {
                // MEASURED 2026-12-03 08:35: switching to a fresh session loses the
                // conversation, and the answer then read as the agent ignoring what
                // was said before. "Already processing a message" usually means the
                // previous turn is still finishing, so wait for it and keep the
                // context; only a budget that runs out falls back to a new session.
                // reference: https://github.com/tokio-rs/tokio/blob/master/tokio/src/time/sleep.rs
                // (fetched 2026-12-03): `sleep(duration)` waits until the duration has
                // elapsed, millisecond granularity, cancelled by dropping the future.
                let mut attempt: u32 = 0;
                while let Some(delay) = busy_retry_delay(attempt) {
                    if stop
                        .as_ref()
                        .is_some_and(|flag| flag.load(Ordering::Relaxed))
                    {
                        anyhow::bail!("turn stopped while waiting for the busy session");
                    }
                    tokio::time::sleep(delay).await;
                    attempt += 1;
                    logging::info(&format!(
                        "telegram: stored session still busy, retry {attempt}"
                    ));
                    let mut retry_client = crate::server::Client::connect().await?;
                    if Self::attach(&mut retry_client, target.clone())
                        .await
                        .is_err()
                    {
                        break;
                    }
                    match Self::run_turn(&mut retry_client, text, progress.clone(), stop.clone())
                        .await
                    {
                        Ok(answer) => return Ok(answer),
                        Err(retry_error) if session_busy_error(&retry_error.to_string()) => {
                            continue;
                        }
                        Err(retry_error) => return Err(retry_error),
                    }
                }
                logging::warn("telegram: stored session stayed busy, retrying in a fresh session");
                clear_telegram_session();
                let mut fresh = crate::server::Client::connect().await?;
                Self::attach(&mut fresh, None).await?;
                self.answered_from_new_session
                    .store(true, Ordering::Relaxed);
                Self::run_turn(&mut fresh, text, progress, stop).await
            }
            Err(e) => Err(e),
        }
    }

    /// Look for a `/stop` typed while this chat's turn is still running.
    ///
    /// reference: Telegram Bot API, https://core.telegram.org/bots/api#getupdates
    /// (fetched 2026-12-03): `timeout` defaults to 0 ("short polling"), and "an
    /// update is considered confirmed as soon as getUpdates is called with an
    /// offset higher than its update_id". This probe passes the reply loop's own
    /// offset and never advances it, so it confirms nothing and leaves every
    /// update for the main loop; it only raises the flag and remembers which
    /// update it used.
    async fn consume_stop_command(&self, offset: Option<i64>) -> bool {
        // Without a poll position there is nothing to compare against: the API
        // would return every unconfirmed update, including a `/stop` from hours
        // ago, and the first turn after a restart would cancel itself. Better to
        // miss a stop than to kill a turn nobody asked to stop.
        let Some(offset) = offset else {
            return false;
        };
        let updates =
            match crate::telegram::get_updates(&self.client, &self.token, Some(offset), 0).await {
                Ok(updates) => updates,
                Err(e) => {
                    logging::debug(&format!("telegram: /stop probe failed: {}", e));
                    return false;
                }
            };
        for update in updates {
            let Some(message) = update.message else {
                continue;
            };
            if message.chat.id.to_string() != self.chat_id {
                continue;
            }
            let Some(text) = message.text else {
                continue;
            };
            if !is_stop_command(text.trim()) {
                continue;
            }
            if update.update_id <= self.stop_handled_upto.load(Ordering::Relaxed) {
                continue;
            }
            self.stop_handled_upto
                .store(update.update_id, Ordering::Relaxed);
            self.stop_requested.store(true, Ordering::Relaxed);
            return true;
        }
        false
    }

    /// Deliver a turn while the phone watches it: one message appears after a few
    /// seconds and is edited in place with the tail of the answer, and a typing
    /// status keeps the chat alive between edits.
    ///
    /// The edit carries plain text on purpose (see
    /// `crate::telegram::edit_message_text`): a half-written markdown answer is
    /// rejected by Telegram as unparseable, so the live view never uses it.
    async fn deliver_with_progress(
        &self,
        text: &str,
        offset: Option<i64>,
    ) -> anyhow::Result<String> {
        let progress = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let started = std::time::Instant::now();
        // The owner chooses how much the chat shows: `0` keeps the typing status
        // only, `1` follows the answer tail, `2` a longer tail.
        let verbose = telegram_verbose_level();
        let tail_chars = if verbose >= 2 { 1800 } else { 900 };
        let mut preview_id: i64 = 0;
        let mut last_sent = String::new();
        // A stop meant for a previous turn must never reach this one.
        self.stop_requested.store(false, Ordering::Relaxed);
        self.answered_from_new_session
            .store(false, Ordering::Relaxed);
        let stop = Some(Arc::clone(&self.stop_requested));
        let turn = self.deliver_to_session(text, Some(progress.clone()), stop);
        tokio::pin!(turn);
        let mut ticker = tokio::time::interval(std::time::Duration::from_millis(2500));
        loop {
            tokio::select! {
                result = &mut turn => {
                    if preview_id != 0 {
                        let summary = format!("✔ {} с", started.elapsed().as_secs());
                        let _ = crate::telegram::edit_message_text(
                            &self.client,
                            &self.token,
                            &self.chat_id,
                            preview_id,
                            &summary,
                        )
                        .await;
                    }
                    return result;
                }
                _ = ticker.tick() => {
                    // This loop is the only place that can still read Telegram while
                    // the turn runs: `deliver_to_session` owns the reply loop's task
                    // until it returns. Poll from the SAME offset the reply loop
                    // holds, so nothing is confirmed twice.
                    if self.consume_stop_command(offset).await {
                        logging::info("telegram: /stop received while a turn was running");
                    }
                    let _ = crate::telegram::send_chat_action(
                        &self.client,
                        &self.token,
                        &self.chat_id,
                    )
                    .await;
                    // A fast turn must not leave a progress bubble behind.
                    if started.elapsed() < std::time::Duration::from_secs(3) {
                        continue;
                    }
                    let partial = progress
                        .lock()
                        .map(|view| view.clone())
                        .unwrap_or_default();
                    if partial.trim().is_empty() || verbose == 0 {
                        continue;
                    }
                    let body = format!(
                        "⏳ {} с · {} символов\n\n{}",
                        started.elapsed().as_secs(),
                        partial.chars().count(),
                        clip_tail(&partial, tail_chars)
                    );
                    if body == last_sent {
                        continue;
                    }
                    if preview_id == 0 {
                        match crate::telegram::send_message_id(
                            &self.client,
                            &self.token,
                            &self.chat_id,
                            &body,
                        )
                        .await
                        {
                            Ok(id) => {
                                preview_id = id;
                                last_sent = body;
                            }
                            Err(e) => logging::warn(&format!(
                                "telegram: progress preview failed: {}",
                                crate::telegram::redact_bot_token(&format!("{e:#}"))
                            )),
                        }
                    } else if crate::telegram::edit_message_text(
                        &self.client,
                        &self.token,
                        &self.chat_id,
                        preview_id,
                        &body,
                    )
                    .await
                    .is_ok()
                    {
                        last_sent = body;
                    }
                }
            }
        }
    }

    /// One poll, with a single retry on an unpooled client when the request
    /// never reached Telegram.
    ///
    /// MEASURED 2026-12-02: the reply loop logged `error sending request for
    /// url .../getUpdates` a few times an hour on this host's VPN/proxy path,
    /// and the shared pooled client can hand the retry the same half-dead idle
    /// connection. The provider runtimes already retry transport faults on
    /// `fresh_transport_client()`; the poll loop uses the same remedy.
    async fn get_updates_resilient(
        &self,
        offset: Option<i64>,
    ) -> anyhow::Result<Vec<crate::telegram::Update>> {
        match crate::telegram::get_updates(&self.client, &self.token, offset, 30).await {
            Err(e) if transport_fault(&format!("{e:#}")) => {
                logging::warn(&format!(
                    "telegram: poll transport fault, retrying on a fresh connection ({})",
                    crate::telegram::redact_bot_token(&format!("{e:#}"))
                ));
                crate::telegram::get_updates(
                    &crate::provider::fresh_transport_client(),
                    &self.token,
                    offset,
                    30,
                )
                .await
            }
            other => other,
        }
    }
}

#[async_trait]
impl MessageChannel for TelegramChannel {
    fn name(&self) -> &str {
        "telegram"
    }

    fn is_send_enabled(&self) -> bool {
        true
    }

    fn is_reply_enabled(&self) -> bool {
        self.reply_enabled
    }

    async fn send(&self, text: &str) -> anyhow::Result<()> {
        logging::debug(&format!(
            "sending telegram notification bytes={}",
            text.len()
        ));
        crate::telegram::send_message(&self.client, &self.token, &self.chat_id, text).await
    }

    async fn reply_loop(&self, runner: AmbientRunnerHandle) {
        let mut offset: Option<i64> = None;

        loop {
            match self.get_updates_resilient(offset).await {
                Ok(updates) => {
                    if !updates.is_empty() {
                        logging::debug(&format!(
                            "telegram reply loop received update_count={}",
                            updates.len()
                        ));
                    }
                    for update in updates {
                        offset = Some(update.update_id + 1);

                        let msg = match update.message {
                            Some(m) => m,
                            None => continue,
                        };

                        if msg.chat.id.to_string() != self.chat_id {
                            warn_once_for_foreign_sender(&msg.chat.id.to_string(), &self.chat_id);
                            continue;
                        }

                        let text = match msg.text {
                            Some(t) => t,
                            None => continue,
                        };

                        let trimmed = text.trim();
                        if trimmed.is_empty() {
                            continue;
                        }

                        // A `/stop` that already interrupted a turn is still
                        // unconfirmed (the in-turn probe never advances the
                        // offset), so it comes back here. Answering it again would
                        // report a stop as if nothing had happened.
                        if is_stop_command(trimmed)
                            && update.update_id <= self.stop_handled_upto.load(Ordering::Relaxed)
                        {
                            continue;
                        }

                        // Commands are answered here. MEASURED 2026-12-02: without
                        // this, `/status` was injected into the ambient session as a
                        // prompt and the bot answered with a "message sent" ack, so a
                        // command looked like it worked and did nothing.
                        // The state is only serialized for the command that needs it.
                        let command = telegram_command_word(trimmed);
                        let reply = match command.as_deref() {
                            Some("/start") | Some("/help") => Some(TELEGRAM_HELP.to_string()),
                            Some("/status") => {
                                let stored = load_telegram_session();
                                let dir = telegram_working_dir();
                                Some(telegram_status_text(
                                    &runner.status_json().await,
                                    stored.as_deref(),
                                    dir.as_deref(),
                                ))
                            }
                            Some("/queue") => Some(telegram_queue_text(&runner.queue_json().await)),
                            Some("/cwd") => Some(telegram_cwd_command(trimmed)),
                            Some("/new") => Some(telegram_new_session_command()),
                            Some("/last") => Some(telegram_last_report_text()),
                            Some("/sessions") => Some(telegram_sessions_reply()),
                            Some("/use") => Some(telegram_use_reply(trimmed)),
                            Some("/verbose") => Some(telegram_verbose_command(trimmed)),
                            Some("/stop") => Some(
                                "Активного хода нет: останавливать нечего.\n\
                                 `/stop` во время работы прерывает текущий ход."
                                    .to_string(),
                            ),
                            _ => None,
                        };
                        if let Some(reply) = reply {
                            logging::info(&format!("telegram command answered: {}", trimmed));
                            let _ = self.send(&reply).await;
                            continue;
                        }

                        // MEASURED 2026-12-03: an unknown `/word` used to fall through to
                        // the session as a prompt, so a typo in a command name started a
                        // real turn and the answer had nothing to do with what was asked —
                        // the "странный ответ, непонятно, сделалось ли" complaint.
                        // reference: https://core.telegram.org/bots/features#commands
                        // (fetched 2026-12-03): updates "may contain commands that don't
                        // exist at all in your bot. Your backend should always verify that
                        // received commands are valid".
                        if let Some(word) = command.as_deref().filter(|word| word.len() > 1) {
                            logging::info(&format!(
                                "telegram unknown command answered: {}",
                                trimmed
                            ));
                            let _ = self.send(&telegram_unknown_command_text(word)).await;
                            continue;
                        }

                        if let Some(req_id) = crate::notifications::extract_permission_id(trimmed) {
                            let (approved, message) =
                                crate::notifications::parse_permission_reply(trimmed);
                            if let Err(e) = crate::safety::record_permission_via_file(
                                &req_id,
                                approved,
                                "telegram_reply",
                                message,
                            ) {
                                logging::error(&format!(
                                    "Failed to record permission from Telegram for {}: {}",
                                    req_id, e
                                ));
                            } else {
                                logging::info(&format!(
                                    "Permission {} via Telegram: {}",
                                    if approved { "approved" } else { "denied" },
                                    req_id
                                ));
                                let _ = self
                                    .send(&format!(
                                        "✅ Permission {} for `{}`",
                                        if approved { "approved" } else { "denied" },
                                        req_id
                                    ))
                                    .await;
                            }
                        } else {
                            // MEASURED 2026-12-02: this branch used to call
                            // `runner.inject_message(trimmed, "telegram")`, which pushes the
                            // text into the ambient cycle. The owner requires telegram and
                            // ambient to stay independent, so the text goes to a session.
                            match self.deliver_with_progress(trimmed, offset).await {
                                Ok(answer) if !answer.trim().is_empty() => {
                                    logging::info(&format!(
                                        "telegram message delivered to session reply_chars={}",
                                        answer.chars().count()
                                    ));
                                    if self
                                        .answered_from_new_session
                                        .swap(false, Ordering::Relaxed)
                                    {
                                        // MEASURED 2026-12-03 08:35: the switch was silent, so
                                        // an answer without the earlier context read as the
                                        // agent ignoring the conversation.
                                        if let Err(e) = self
                                            .send(
                                                "⚠️ Прошлая сессия была занята: отвечаю из новой, контекст прежнего разговора не подтянут.",
                                            )
                                            .await
                                        {
                                            logging::error(&format!(
                                                "telegram: session-switch notice failed: {}",
                                                e
                                            ));
                                        }
                                    }
                                    // MEASURED 2026-12-03: this error used to be dropped, so a
                                    // rejected answer left the chat silent and the log clean —
                                    // the owner's "сделал или нет" had no evidence either way.
                                    // reference: https://core.telegram.org/bots/api/formatting.md
                                    // (fetched 2026-12-03): in legacy Markdown a single unescaped
                                    // '_' opens an italic entity, so model text is rejected as
                                    // "can't parse entities" until it is sent without parse_mode.
                                    if let Err(e) = self.send(&answer).await {
                                        let reason =
                                            crate::telegram::redact_bot_token(&format!("{e:#}"));
                                        logging::error(&format!(
                                            "telegram: answer send failed ({} chars): {}",
                                            answer.chars().count(),
                                            reason
                                        ));
                                        // MEASURED 2026-12-03: with only the log line, a rejected
                                        // answer was still silence in the chat — the exact "сделал
                                        // или нет" question. Telling the chat is best effort: a
                                        // transport fault fails this send too.
                                        let _ = self
                                            .send(&telegram_answer_send_failure_notice(
                                                answer.chars().count(),
                                                &reason,
                                            ))
                                            .await;
                                    }
                                }
                                Ok(_) => {
                                    let _ = self
                                        .send("✅ Доставлено в сессию; текста в ответе нет.")
                                        .await;
                                }
                                Err(e) => {
                                    logging::error(&format!(
                                        "telegram delivery to session failed: {}",
                                        e
                                    ));
                                    let _ = self
                                        .send(&format!("❌ Не удалось дойти до сессии: {}", e))
                                        .await;
                                }
                            }
                        }
                    }
                }
                Err(e) => {
                    // MEASURED 2026-12-02: a leftover throwaway server kept
                    // long-polling the same bot. Telegram answers every other
                    // poller with `409 Conflict`, the reply loop logged one
                    // identical line every 10s among hundreds of others, and
                    // the owner's message was silently consumed by the other
                    // process. Name that cause instead of repeating it as a
                    // generic poll error.
                    let text = crate::telegram::redact_bot_token(&e.to_string());
                    if duplicate_poller_error(&text) {
                        if !DUPLICATE_POLLER_WARNED.swap(true, std::sync::atomic::Ordering::Relaxed)
                        {
                            logging::warn(&format!(
                                "telegram: another jcode process is polling this bot; \
                                 inbound updates can be lost until it exits ({})",
                                text
                            ));
                        }
                    } else {
                        logging::error(&format!("Telegram poll error: {}", text));
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Discord channel
// ---------------------------------------------------------------------------

pub struct DiscordSessionConfig {
    working_dir: Option<String>,
}

pub struct DiscordChannel {
    token: String,
    channel_id: String,
    reply_enabled: bool,
    bot_user_id: Option<String>,
    client: reqwest::Client,
    /// Stable registry name. Session channels are named with their channel id so
    /// an explicit send can target one of several without ambiguity.
    name: String,
    /// When set, messages go to a dedicated session instead of ambient.
    session: Option<DiscordSessionConfig>,
}

impl DiscordChannel {
    pub fn new(
        token: String,
        channel_id: String,
        reply_enabled: bool,
        bot_user_id: Option<String>,
        session: Option<DiscordSessionConfig>,
    ) -> Self {
        let name = if session.is_some() {
            format!("discord_session:{}", channel_id)
        } else {
            "discord".to_string()
        };
        Self {
            token,
            channel_id,
            reply_enabled,
            bot_user_id,
            client: crate::provider::shared_http_client(),
            name,
            session,
        }
    }

    async fn poll_messages(&self, after: Option<&str>) -> anyhow::Result<Vec<DiscordMessage>> {
        logging::debug(&format!(
            "polling discord messages after_present={}",
            after.is_some()
        ));
        let mut url = format!(
            "https://discord.com/api/v10/channels/{}/messages?limit=10",
            self.channel_id
        );
        if let Some(after_id) = after {
            url.push_str(&format!("&after={}", after_id));
        }

        let resp = self
            .client
            .get(&url)
            .header("Authorization", format!("Bot {}", self.token))
            .send()
            .await?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            logging::warn(&format!("discord message poll returned status={status}"));
            anyhow::bail!("Discord messages error ({}): {}", status, body);
        }

        let messages: Vec<DiscordMessage> = resp.json().await?;
        logging::debug(&format!(
            "discord message poll returned count={}",
            messages.len()
        ));
        Ok(messages)
    }
    /// Official endpoint: POST /channels/{channel.id}/typing, 204 on success.
    /// reference: Discord Channels Resource, Trigger Typing Indicator
    /// (https://discord.com/developers/docs/resources/channel#trigger-typing-indicator,
    /// fetched 2026-12-12): expires after 10s.
    fn clone_for_typing(&self) -> Self {
        Self {
            token: self.token.clone(),
            channel_id: self.channel_id.clone(),
            reply_enabled: false,
            bot_user_id: None,
            client: self.client.clone(),
            name: format!("discord_typing:{}", self.channel_id),
            session: None,
        }
    }

    async fn trigger_typing(&self) -> anyhow::Result<()> {
        let resp = self
            .client
            .post(discord_typing_url(&self.channel_id))
            .header("Authorization", format!("Bot {}", self.token))
            .send()
            .await?;
        if !resp.status().is_success() {
            anyhow::bail!("Discord typing indicator returned {}", resp.status());
        }
        Ok(())
    }

    /// Deliver a message to the session bound to this Discord channel.
    ///
    /// This path deliberately does NOT use `AmbientRunnerHandle::inject_message`:
    /// the owner requires ambient notifications and chat sessions to stay
    /// independent. It reuses the Telegram session delivery pattern (subscribe,
    /// send, collect answer) with one stored session per channel id.
    ///
    /// reference: tokio::time::timeout docs
    /// (https://docs.rs/tokio/latest/tokio/time/fn.timeout.html, fetched
    /// 2026-12-12): bounded attach cannot hang the reply loop.
    async fn deliver_to_discord_session(&self, text: &str) -> anyhow::Result<String> {
        let Some(session) = &self.session else {
            anyhow::bail!("channel is not bound to a session");
        };
        let target = load_discord_session(&self.channel_id);
        let mut client = crate::server::Client::connect().await?;
        if let Err(first) = Self::attach_discord(
            &mut client,
            target.clone(),
            session.working_dir.as_deref(),
            &self.channel_id,
        )
        .await
        {
            if target.is_none() {
                return Err(first);
            }
            logging::warn(&format!(
                "discord_session: stored session unusable ({}), retrying fresh",
                first
            ));
            clear_discord_session(&self.channel_id);
            let mut fresh = crate::server::Client::connect().await?;
            Self::attach_discord(
                &mut fresh,
                None,
                session.working_dir.as_deref(),
                &self.channel_id,
            )
            .await?;
            return Self::run_discord_turn(&mut fresh, text).await;
        }
        match Self::run_discord_turn(&mut client, text).await {
            Ok(answer) => Ok(answer),
            Err(e) if target.is_some() && session_busy_error(&e.to_string()) => {
                // The stored health session may still be finishing the turn that
                // a landing or the previous message started. Wait for it instead
                // of creating a new session: continuity is the whole point of a
                // channel-bound session. Matches the Telegram recovery path.
                let mut attempt: u32 = 0;
                while let Some(delay) = busy_retry_delay(attempt) {
                    tokio::time::sleep(delay).await;
                    attempt += 1;
                    logging::info(&format!(
                        "discord_session: stored session still busy, retry {attempt}"
                    ));
                    let mut retry_client = crate::server::Client::connect().await?;
                    if Self::attach_discord(
                        &mut retry_client,
                        target.clone(),
                        session.working_dir.as_deref(),
                        &self.channel_id,
                    )
                    .await
                    .is_err()
                    {
                        break;
                    }
                    match Self::run_discord_turn(&mut retry_client, text).await {
                        Ok(answer) => return Ok(answer),
                        Err(retry_error)
                            if session_busy_error(&retry_error.to_string()) =>
                        {
                            continue;
                        }
                        Err(retry_error) => return Err(retry_error),
                    }
                }
                logging::warn(
                    "discord_session: stored session stayed busy, retrying in a fresh session",
                );
                clear_discord_session(&self.channel_id);
                let mut fresh = crate::server::Client::connect().await?;
                Self::attach_discord(
                    &mut fresh,
                    None,
                    session.working_dir.as_deref(),
                    &self.channel_id,
                )
                .await?;
                Self::run_discord_turn(&mut fresh, text).await
            }
            Err(e) => Err(e),
        }
    }

    async fn run_discord_turn(
        client: &mut crate::server::Client,
        text: &str,
    ) -> anyhow::Result<String> {
        TelegramChannel::run_turn(client, text, None, None).await
    }

    async fn attach_discord(
        client: &mut crate::server::Client,
        target: Option<String>,
        working_dir: Option<&str>,
        channel_id: &str,
    ) -> anyhow::Result<()> {
        use crate::protocol::ServerEvent;
        client
            .subscribe_with_info(working_dir.map(str::to_string), None, target, false, false)
            .await?;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                anyhow::bail!("server did not assign a session within 30s");
            }
            match tokio::time::timeout(remaining, client.read_event()).await {
                Ok(Ok(ServerEvent::SessionId { session_id })) => {
                    store_discord_session(channel_id, &session_id);
                    logging::info(&format!(
                        "discord_session: attached to session {} working_dir={}",
                        session_id,
                        working_dir.unwrap_or("server-default")
                    ));
                    return Ok(());
                }
                Ok(Ok(ServerEvent::Error { message, .. })) => anyhow::bail!(message),
                Ok(Ok(_)) => continue,
                Ok(Err(e)) => anyhow::bail!(e),
                Err(_) => anyhow::bail!("server did not assign a session within 30s"),
            }
        }
    }
}

fn discord_typing_url(channel_id: &str) -> String {
    format!("https://discord.com/api/v10/channels/{channel_id}/typing")
}

fn is_discord_retry_command(text: &str) -> bool {
    let lower = text.to_lowercase();
    matches!(lower.as_str(), "retry" | "повтори" | "повторить")
}

fn discord_progress_checkpoint_text() -> &'static str {
    "⏳ Ещё работаю над ответом... без деталей промежуточных шагов."
}

fn discord_retry_empty_text() -> &'static str {
    "🔁 Нет предыдущего запроса в этом канале, чтобы повторить."
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct DiscordMessage {
    pub id: String,
    pub content: String,
    pub author: DiscordAuthor,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct DiscordAuthor {
    pub id: String,
    pub bot: Option<bool>,
}

#[async_trait]
impl MessageChannel for DiscordChannel {
    fn name(&self) -> &str {
        &self.name
    }

    fn is_send_enabled(&self) -> bool {
        // A session-bound channel is a two-way chat, not an ambient notification
        // sink. It may still send its own replies through `send()` directly.
        self.session.is_none()
    }

    fn is_reply_enabled(&self) -> bool {
        self.reply_enabled
    }

    async fn send(&self, text: &str) -> anyhow::Result<()> {
        let url = format!(
            "https://discord.com/api/v10/channels/{}/messages",
            self.channel_id
        );
        let resp = self
            .client
            .post(&url)
            .header("Authorization", format!("Bot {}", self.token))
            .json(&serde_json::json!({ "content": text }))
            .send()
            .await?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            anyhow::bail!("Discord API error ({}): {}", status, body);
        }

        logging::info("Discord notification sent");
        Ok(())
    }

    async fn reply_loop(&self, runner: AmbientRunnerHandle) {
        let mut last_seen_id: Option<String> = None;
        let mut last_prompt: Option<String> = None;

        // Get the latest message ID on startup so we don't replay old messages
        match self.poll_messages(None).await {
            Ok(msgs) => {
                if let Some(latest) = msgs.first() {
                    last_seen_id = Some(latest.id.clone());
                }
            }
            Err(e) => {
                logging::error(&format!("Discord initial poll error: {}", e));
            }
        }

        loop {
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;

            match self.poll_messages(last_seen_id.as_deref()).await {
                Ok(msgs) => {
                    // Discord returns newest first, reverse for chronological order
                    let mut msgs = msgs;
                    msgs.reverse();

                    for msg in msgs {
                        last_seen_id = Some(msg.id.clone());

                        // Skip messages from bots (including ourselves).
                        // A bot token cannot post as a human user, so a
                        // self-authored [JCode ...] probe is the only safe
                        // end-to-end verification available for an unattended
                        // session channel. Accept it explicitly; never treat
                        // other bot messages as directives.
                        let self_probe = msg.author.bot.unwrap_or(false)
                            && self.bot_user_id.as_deref()
                                == Some(msg.author.id.as_str())
                            && msg.content.trim_start().starts_with("[JCode ");
                        if msg.author.bot.unwrap_or(false) && !self_probe {
                            continue;
                        }

                        // If we know our bot user ID, also skip our own messages
                        if let Some(ref bot_id) = self.bot_user_id
                            && msg.author.id == *bot_id
                            && !self_probe
                        {
                            continue;
                        }

                        let trimmed = msg.content.trim();
                        if trimmed.is_empty() {
                            continue;
                        }

                        last_prompt = Some(trimmed.to_string());
                        let mut prompt = trimmed.to_string();
                        if self.session.is_some() && is_discord_retry_command(trimmed) {
                            match last_prompt.as_deref() {
                                Some(previous) if previous != trimmed => {
                                    prompt = previous.to_string();
                                    logging::info("discord_session: retrying previous prompt");
                                }
                                _ => {
                                    let _ = self.send(discord_retry_empty_text()).await;
                                    continue;
                                }
                            }
                        }

                        if let Some(req_id) = crate::notifications::extract_permission_id(&prompt) {
                            let (approved, message) =
                                crate::notifications::parse_permission_reply(&prompt);
                            if let Err(e) = crate::safety::record_permission_via_file(
                                &req_id,
                                approved,
                                "discord_reply",
                                message,
                            ) {
                                logging::error(&format!(
                                    "Failed to record permission from Discord for {}: {}",
                                    req_id, e
                                ));
                            } else {
                                logging::info(&format!(
                                    "Permission {} via Discord: {}",
                                    if approved { "approved" } else { "denied" },
                                    req_id
                                ));
                                let _ = self
                                    .send(&format!(
                                        "✅ Permission {} for `{}`",
                                        if approved { "approved" } else { "denied" },
                                        req_id
                                    ))
                                    .await;
                            }
                        } else if self.session.is_some() {
                            // Native Discord typing indicator: refreshes every 8s
                            // because the API expires it after 10s. No thinking
                            // dump: the final answer is the only new message.
                            let typing = self.clone_for_typing();
                            let progress = self.clone_for_typing();
                            let typing_task = tokio::spawn(async move {
                                let started = tokio::time::Instant::now();
                                let mut checkpoint_sent = false;
                                loop {
                                    if let Err(e) = typing.trigger_typing().await {
                                        logging::debug(&format!(
                                            "Discord typing indicator skipped: {e}"
                                        ));
                                        break;
                                    }
                                    if !checkpoint_sent
                                        && started.elapsed() >= std::time::Duration::from_secs(60)
                                    {
                                        let _ = progress.send(discord_progress_checkpoint_text()).await;
                                        checkpoint_sent = true;
                                    }
                                    tokio::time::sleep(std::time::Duration::from_secs(8)).await;
                                }
                            });
                            match self.deliver_to_discord_session(&prompt).await {
                                Ok(answer) => {
                                    typing_task.abort();
                                    let _ = self.send(&answer).await;
                                }
                                Err(e) => {
                                    typing_task.abort();
                                    logging::error(&format!(
                                        "discord_session delivery failed: {}",
                                        e
                                    ));
                                    let _ = self
                                        .send(&format!(
                                            "⚠️ Could not reach the bound session: {}",
                                            e
                                        ))
                                        .await;
                                }
                            }
                        } else {
                            let injected = runner.inject_message(&prompt, "discord").await;
                            logging::info(&format!(
                                "discord reply injected into session injected={}",
                                injected
                            ));
                            let ack = if injected {
                                format!("💬 Message sent to active session: *{}*", prompt)
                            } else {
                                format!("📋 Message queued, waking agent: *{}*", prompt)
                            };
                            let _ = self.send(&ack).await;
                        }
                    }
                }
                Err(e) => {
                    logging::error(&format!("Discord poll error: {}", e));
                    tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Jade cloud relay channel
// ---------------------------------------------------------------------------

/// Remote control via the Jade cloud relay (an append-only per-session event
/// log in AWS). Unlike the WebSocket gateway, nothing listens on this machine:
/// the laptop only makes outbound long-poll requests, so there is no inbound
/// port to attack. A cloud client posts `prompt` events; this channel injects
/// them into the live session and posts the agent's reply back as a `response`
/// event for the cloud client to read.
pub struct JadeRelayChannel {
    /// API base URL, normalized to end with a single '/'.
    api_base: String,
    token: String,
    token_id: Option<String>,
    user_id: String,
    session_id: String,
    reply_enabled: bool,
    client: reqwest::Client,
}

impl JadeRelayChannel {
    pub fn new(
        api_base: String,
        token: String,
        token_id: Option<String>,
        user_id: String,
        session_id: String,
        reply_enabled: bool,
    ) -> Self {
        let api_base = if api_base.ends_with('/') {
            api_base
        } else {
            format!("{}/", api_base)
        };
        Self {
            api_base,
            token,
            token_id,
            user_id,
            session_id,
            reply_enabled,
            client: crate::provider::shared_http_client(),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.api_base, path.trim_start_matches('/'))
    }

    fn auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let mut req = req.header("Authorization", format!("Bearer {}", self.token));
        if let Some(id) = &self.token_id {
            req = req.header("x-jade-token-id", id);
        }
        req
    }

    /// Register/heartbeat this device so the cloud can show it as online.
    async fn heartbeat(&self, device_id: &str) {
        let body = serde_json::json!({
            "user_id": self.user_id,
            "device_id": device_id,
            "label": device_id,
            "platform": std::env::consts::OS,
        });
        let req = self.auth(self.client.post(self.url("v1/devices")).json(&body));
        if let Err(e) = req.send().await {
            logging::debug(&format!("jade relay heartbeat failed: {}", e));
        }
    }

    /// Long-poll for new prompt events after `after`. Returns (events, next_after).
    /// `wait` is the server-side long-poll window in seconds (capped at 25 by the relay).
    async fn poll_prompts(&self, after: i64, wait: u32) -> anyhow::Result<(Vec<RelayEvent>, i64)> {
        let session = urlencoding_encode(&self.session_id);
        let url = self.url(&format!(
            "v1/sessions/{}/events?user_id={}&after={}&types=prompt&wait={}",
            session,
            urlencoding_encode(&self.user_id),
            after,
            wait
        ));
        let resp = self.auth(self.client.get(&url)).send().await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            anyhow::bail!("jade relay poll error ({}): {}", status, body);
        }
        let parsed: RelayEventsResponse = resp.json().await?;
        Ok((parsed.events, parsed.next_after))
    }

    /// Post a response event back to the relay for the cloud client to read.
    async fn post_response(&self, text: &str, request_seq: i64) -> anyhow::Result<()> {
        let session = urlencoding_encode(&self.session_id);
        let body = serde_json::json!({
            "user_id": self.user_id,
            "type": "response",
            "text": text,
            "request_seq": request_seq,
            "origin": "jcode",
        });
        let resp = self
            .auth(
                self.client
                    .post(self.url(&format!("v1/sessions/{}/events", session)))
                    .json(&body),
            )
            .send()
            .await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let detail = resp.text().await.unwrap_or_default();
            anyhow::bail!("jade relay post error ({}): {}", status, detail);
        }
        Ok(())
    }
}

#[derive(Debug, serde::Deserialize)]
struct RelayEventsResponse {
    #[serde(default)]
    events: Vec<RelayEvent>,
    #[serde(default)]
    next_after: i64,
}

#[derive(Debug, serde::Deserialize)]
struct RelayEvent {
    #[serde(default)]
    seq: i64,
    #[serde(default)]
    text: Option<String>,
}

/// Minimal percent-encoding for path/query segments (alnum and -_.~ pass through).
fn urlencoding_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

#[async_trait]
impl MessageChannel for JadeRelayChannel {
    fn name(&self) -> &str {
        "jade_relay"
    }

    fn is_send_enabled(&self) -> bool {
        true
    }

    fn is_reply_enabled(&self) -> bool {
        // Inbound Jade relay prompts are delivered by server::jade_relay so they
        // work even when ambient mode is disabled and target the configured live
        // Jcode session directly. Keep this channel for outbound notifications
        // only; otherwise ambient mode would start a second poller.
        let _configured_for_server_listener = self.reply_enabled;
        false
    }

    async fn send(&self, text: &str) -> anyhow::Result<()> {
        // Cloud notifications (e.g. ambient cycle summaries) are posted as a
        // response event with request_seq=0 (not tied to a specific prompt).
        self.post_response(text, 0).await
    }

    async fn reply_loop(&self, runner: AmbientRunnerHandle) {
        let host = jcode_env::var("HOSTNAME")
            .or_else(|_| jcode_env::var("COMPUTERNAME"))
            .unwrap_or_else(|_| "laptop".to_string());
        let device_id = format!("jcode-{}", host);
        logging::info(&format!(
            "jade relay reply loop started channel={}/{}",
            self.user_id, self.session_id
        ));
        // Start after the latest existing prompt so we don't replay history.
        let mut after: i64 = match self.poll_prompts(0, 0).await {
            Ok((_, next)) => next,
            Err(e) => {
                logging::error(&format!("jade relay init poll failed: {}", e));
                0
            }
        };
        let mut last_heartbeat = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(60))
            .unwrap_or_else(std::time::Instant::now);

        loop {
            if last_heartbeat.elapsed() >= std::time::Duration::from_secs(30) {
                self.heartbeat(&device_id).await;
                last_heartbeat = std::time::Instant::now();
            }
            match self.poll_prompts(after, 20).await {
                Ok((events, next_after)) => {
                    after = next_after;
                    for ev in events {
                        let text = ev.text.unwrap_or_default();
                        let trimmed = text.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        if let Some(req_id) = crate::notifications::extract_permission_id(trimmed) {
                            let (approved, message) =
                                crate::notifications::parse_permission_reply(trimmed);
                            if let Err(e) = crate::safety::record_permission_via_file(
                                &req_id,
                                approved,
                                "jade_relay",
                                message,
                            ) {
                                logging::error(&format!(
                                    "Failed to record permission from jade relay for {}: {}",
                                    req_id, e
                                ));
                            } else {
                                let _ = self
                                    .post_response(
                                        &format!(
                                            "Permission {} for {}",
                                            if approved { "approved" } else { "denied" },
                                            req_id
                                        ),
                                        ev.seq,
                                    )
                                    .await;
                            }
                            continue;
                        }
                        let injected = runner.inject_message(trimmed, "jade_relay").await;
                        logging::info(&format!(
                            "jade relay prompt injected seq={} injected={}",
                            ev.seq, injected
                        ));
                        let ack = if injected {
                            "Message delivered to active session."
                        } else {
                            "Message queued; waking agent."
                        };
                        if let Err(e) = self.post_response(ack, ev.seq).await {
                            logging::error(&format!("jade relay ack post failed: {}", e));
                        }
                    }
                }
                Err(e) => {
                    logging::error(&format!("jade relay poll error: {}", e));
                    tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                }
            }
        }
    }
}

// reference: Telegram Bot API, https://core.telegram.org/bots/api (getUpdates offset/limit
// semantics, MessageEntity type "bot_command", setMyCommands), read 2026-12-02. Command
// detection here is a prefix match on the known set, not entity parsing: getUpdates long
// polling is already the path this loop uses, and an entity offset adds nothing for a bot
// whose only chat is the owner's own.

/// Text the bot answers by itself instead of forwarding it to the agent.
const TELEGRAM_HELP: &str = "\
jcode on this machine.

Send any text to talk to the agent.
/status - ambient loop, queue and session counts
/queue - scheduled items
/cwd - where the chat session runs; `/cwd <path>` moves it and starts a new session there
/new - forget this chat's session; the next message starts a fresh one
/sessions - recent sessions on this machine, newest first
/use <n|name> - bind this chat to one of them
/verbose 0|1|2 - how much to show while a turn runs (0 quiet, 1 tail, 2 long tail)
/stop - interrupt the turn this chat is running
/last - full text of the last ambient report
/help - this message

Answer a permission request with `allow <id>` or `deny <id>`.";

/// What the chat is told when the answer itself could not be sent.
///
/// Best effort by design: the same transport or API fault that rejected the answer
/// can reject this line too, and the log line is the durable record either way.
fn telegram_answer_send_failure_notice(chars: usize, reason: &str) -> String {
    format!("⚠️ Ответ не отправлен ({chars} символов).\n\n{reason}")
}

/// The command word of a message: lower-cased `/word`, with a group's `/word@bot`
/// suffix removed. `None` when the message does not start with a command.
///
/// reference: https://core.telegram.org/bots/features#commands (fetched 2026-12-03):
/// a command is `/keyword` of Latin letters, digits and underscores; its group form
/// carries the bot name, as in the deep-link example `/start@your_bot`.
fn telegram_command_word(text: &str) -> Option<String> {
    let word = text.split_whitespace().next()?.to_ascii_lowercase();
    if !word.starts_with('/') {
        return None;
    }
    Some(word.split('@').next().unwrap_or_default().to_string())
}

/// Text for a `/word` that no handler knows.
fn telegram_unknown_command_text(word: &str) -> String {
    format!(
        "Не знаю команду {word}.\n\n\
         /status /queue /cwd /new /sessions /use /verbose /stop /last /help\n\
         Если это был текст для агента, пришли его без \"/\" в начале."
    )
}

/// `/stop` in the forms a phone keyboard produces.
///
/// In a group a client rewrites the command as `/stop@bot_name`, so a literal
/// comparison would ignore the one place where stopping matters most.
fn is_stop_command(text: &str) -> bool {
    let word = text
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    word == "/stop" || word.starts_with("/stop@")
}

/// How long to wait before retrying a busy stored session, or `None` when the retry
/// budget is spent.
///
/// Bounded on purpose: a genuinely long turn must not hold the chat forever, and the
/// fallback (a fresh session plus the switch notice) at least answers.
fn busy_retry_delay(attempt: u32) -> Option<std::time::Duration> {
    const RETRIES: u32 = 6;
    const WAIT: std::time::Duration = std::time::Duration::from_secs(5);
    (attempt < RETRIES).then_some(WAIT)
}

/// The server refuses a second concurrent turn in one session with exactly this
/// text, measured 2026-12-02 by the live delivery check after a landing
/// interrupted the stored session's turn.
fn session_busy_error(message: &str) -> bool {
    message
        .to_ascii_lowercase()
        .contains("already processing a message")
}

/// A message from another chat is dropped on purpose, but a silent drop is
/// invisible: a message that "never arrived" then leaves no trace in the log.
fn telegram_foreign_sender_warning(chat_id: &str, expected: &str) -> String {
    format!(
        "telegram: ignored a message from chat {chat_id}; this channel is bound to chat {expected}"
    )
}

/// Warn once per foreign sender, capped, so a stranger cannot flood the log.
fn warn_once_for_foreign_sender(chat_id: &str, expected: &str) {
    const MAX_TRACKED: usize = 8;
    let should_warn = match FOREIGN_SENDERS_WARNED.lock() {
        Ok(mut guard) => {
            let seen = guard.get_or_insert_with(std::collections::HashSet::new);
            seen.len() < MAX_TRACKED && seen.insert(chat_id.to_string())
        }
        // A poisoned lock must not silence the warning.
        Err(_) => true,
    };
    if should_warn {
        logging::warn(&telegram_foreign_sender_warning(chat_id, expected));
    }
}

static FOREIGN_SENDERS_WARNED: std::sync::Mutex<Option<std::collections::HashSet<String>>> =
    std::sync::Mutex::new(None);

/// True once this process has warned about a competing poller, so a conflict
/// storm does not turn into a warning storm.
static DUPLICATE_POLLER_WARNED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Telegram answers every competing long-poller with this text. The cause is a
/// second process on the same bot, not a transient network failure.
fn duplicate_poller_error(message: &str) -> bool {
    message.contains("Conflict") && message.contains("getUpdates")
}

/// True when the poll request never reached Telegram, so a retry on a fresh
/// connection can still complete the same long poll. A Telegram API rejection
/// (`Telegram getUpdates error: ...`) is an answer from the server, not a
/// transport fault.
fn transport_fault(message: &str) -> bool {
    if message.contains("getUpdates error") {
        return false;
    }
    let message = message.to_ascii_lowercase();
    [
        "error sending request",
        "connection closed",
        "connection reset",
        "tcp connect error",
        "dns error",
        "timed out",
    ]
    .iter()
    .any(|needle| message.contains(needle))
}

/// `/queue`: the scheduled items, capped so the message stays readable on a phone.
fn telegram_queue_text(queue_json: &str) -> String {
    let items: Vec<serde_json::Value> = match serde_json::from_str(queue_json) {
        Ok(items) => items,
        Err(_) => return "queue unavailable".to_string(),
    };
    if items.is_empty() {
        return "queue is empty".to_string();
    }

    let total = items.len();
    let mut text = String::from("queued:\n");
    for item in items.iter().take(10) {
        let due = item
            .get("scheduled_for")
            .and_then(|v| v.as_str())
            .unwrap_or("-");
        let task = item
            .get("task_description")
            .and_then(|v| v.as_str())
            .or_else(|| item.get("context").and_then(|v| v.as_str()))
            .unwrap_or("(no description)");
        let short: String = task.chars().take(80).collect();
        let overdue = item
            .get("overdue")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        text.push_str(&format!(
            "• {}{} {}\n",
            if overdue { "! " } else { "" },
            due,
            short
        ));
    }
    if total > 10 {
        text.push_str(&format!("and {} more", total - 10));
    }
    text
}

/// One screen of runtime state, not raw JSON: a phone chat is not a debug socket.
fn telegram_status_text(
    status_json: &str,
    chat_session: Option<&str>,
    chat_dir: Option<&str>,
) -> String {
    let value: serde_json::Value = match serde_json::from_str(status_json) {
        Ok(value) => value,
        Err(_) => return "status unavailable".to_string(),
    };
    let status = value
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");
    let loop_running = value
        .get("loop_running")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let count = |key: &str| value.get(key).and_then(|v| v.as_u64()).unwrap_or(0);

    let overdue = count("overdue_queue_count");
    let mut text = format!(
        "jcode: {status} · ambient {}\nqueue {}{} · sessions {}",
        if loop_running { "running" } else { "stopped" },
        count("queue_count"),
        if overdue > 0 {
            format!(" ({overdue} overdue)")
        } else {
            String::new()
        },
        count("active_user_sessions")
    );
    if let Some(preview) = value.get("next_queue_preview").and_then(|v| v.as_str()) {
        let due = value
            .get("next_queue_due")
            .and_then(|v| v.as_str())
            .unwrap_or("-");
        text.push_str(&format!("\nnext: {} at {}", preview, due));
    }
    // The chat is its own session now, not the ambient loop, so a status reply
    // has to say which session it continues and where that session runs.
    text.push_str(&format!(
        "\nchat: {} in {}",
        chat_session.unwrap_or("a new session per message"),
        chat_dir.unwrap_or("the server directory")
    ));
    // Which build is actually serving the chat: after a landing this is the one
    // question a phone user cannot answer any other way.
    text.push_str(&format!("\nbuild: {}", jcode_build_meta::version()));
    text
}

fn binding_channel_id(binding: &str) -> Option<String> {
    let id = binding
        .split_once(':')
        .map(|(id, _)| id)
        .unwrap_or(binding)
        .trim();
    (!id.is_empty()).then(|| id.to_string())
}

fn binding_working_dir(binding: &str) -> Option<String> {
    binding
        .split_once(':')
        .map(|(_, dir)| dir.trim())
        .filter(|dir| !dir.is_empty())
        .map(str::to_string)
}

fn discord_session_path(channel_id: &str) -> Option<std::path::PathBuf> {
    crate::storage::jcode_dir()
        .ok()
        .map(|dir| dir.join("discord").join(format!("session-{}", channel_id)))
}

fn load_discord_session(channel_id: &str) -> Option<String> {
    let path = discord_session_path(channel_id)?;
    std::fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|id| !id.is_empty())
}

fn store_discord_session(channel_id: &str, session_id: &str) {
    let Some(path) = discord_session_path(channel_id) else {
        return;
    };
    if let Some(parent) = path.parent()
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        logging::warn(&format!(
            "discord_session: cannot create {}: {}",
            parent.display(),
            e
        ));
        return;
    }
    if let Err(e) = std::fs::write(&path, session_id) {
        logging::warn(&format!("discord_session: cannot store session id: {}", e));
    }
}

fn clear_discord_session(channel_id: &str) {
    let Some(path) = discord_session_path(channel_id) else {
        return;
    };
    match std::fs::remove_file(&path) {
        Ok(()) => logging::info("discord_session: cleared stored session id"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => logging::warn(&format!(
            "discord_session: cannot clear {}: {}",
            path.display(),
            e
        )),
    }
}

/// Where the telegram surface remembers which session the chat continues.
fn telegram_session_path() -> Option<std::path::PathBuf> {
    crate::storage::jcode_dir()
        .ok()
        .map(|dir| dir.join("telegram").join("session"))
}

fn load_telegram_session() -> Option<String> {
    let path = telegram_session_path()?;
    std::fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|id| !id.is_empty())
}

fn store_telegram_session(session_id: &str) {
    let Some(path) = telegram_session_path() else {
        return;
    };
    if let Some(parent) = path.parent()
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        logging::warn(&format!(
            "telegram: cannot create {}: {}",
            parent.display(),
            e
        ));
        return;
    }
    if let Err(e) = std::fs::write(&path, session_id) {
        logging::warn(&format!("telegram: cannot store session id: {}", e));
    }
}

/// Forget the stored session so the next message starts a fresh conversation.
///
/// Used when a stored id can no longer be attached to (the session file was
/// deleted or collected) so the chat recovers instead of failing forever.
fn clear_telegram_session() {
    let Some(path) = telegram_session_path() else {
        return;
    };
    match std::fs::remove_file(&path) {
        Ok(()) => logging::info("telegram: cleared stored session id"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => logging::warn(&format!("telegram: cannot clear {}: {}", path.display(), e)),
    }
}

fn telegram_last_report_text() -> String {
    match crate::notifications::last_report_text() {
        Some(text) => clip_last_report_for_chat(&text),
        None => "No stored report yet: one arrives after the next ambient cycle.".to_string(),
    }
}

/// How much of the stored report `/last` puts into the chat.
///
/// `crate::telegram::MAX_MESSAGE_CHARS` is 4096 and anything longer is split into
/// several messages: MEASURED 2026-12-03, the stored report was 103 035
/// characters, so an unpinned `/last` would arrive as ~25 bubbles, which is the
/// very dump this surface exists to avoid. `/last` is an explicit request, so it
/// answers with the head and names the file for the rest.
const LAST_REPORT_CHAT_CHARS: usize = 3500;

fn clip_last_report_for_chat(text: &str) -> String {
    let total = text.chars().count();
    if total <= LAST_REPORT_CHAT_CHARS {
        return text.to_string();
    }
    let head: String = text.chars().take(LAST_REPORT_CHAT_CHARS).collect();
    format!(
        "{head}\n\n…обрезано: {total} символов всего, полный текст в ~/.jcode/telegram/last-report.md"
    )
}

/// Last `limit` characters of a growing answer, so the live view follows the
/// text instead of freezing on its first line.
fn clip_tail(text: &str, limit: usize) -> String {
    let count = text.chars().count();
    if count <= limit {
        return text.to_string();
    }
    let tail: String = text.chars().skip(count - limit).collect();
    format!("…{tail}")
}

/// Detail level of the live progress message, mirroring the reference bot's
/// `/verbose 0|1|2` (claude-code-telegram README, fetched 2026-12-02).
fn telegram_verbose_path() -> Option<std::path::PathBuf> {
    crate::storage::jcode_dir()
        .ok()
        .map(|dir| dir.join("telegram").join("verbose"))
}

fn telegram_verbose_level() -> u8 {
    telegram_verbose_path()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| text.trim().parse::<u8>().ok())
        .map(|level| level.min(2))
        .unwrap_or(1)
}

fn store_telegram_verbose(level: u8) {
    let Some(path) = telegram_verbose_path() else {
        return;
    };
    if let Some(parent) = path.parent()
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        logging::warn(&format!(
            "telegram: cannot create {}: {}",
            parent.display(),
            e
        ));
        return;
    }
    if let Err(e) = std::fs::write(&path, level.to_string()) {
        logging::warn(&format!("telegram: cannot store verbose level: {}", e));
    }
}

fn clamp_verbose(level: u8) -> u8 {
    level.min(2)
}

/// `/verbose` shows the level, `/verbose 0|1|2` sets it.
fn telegram_verbose_command(text: &str) -> String {
    let current = telegram_verbose_level();
    let Some(arg) = text.split_whitespace().nth(1) else {
        return format!(
            "verbose {current}\n0 - только «печатает», без промежуточного сообщения\n1 - хвост ответа в одном редактируемом сообщении\n2 - длинный хвост (1800 символов)\n/verbose 0|1|2 меняет уровень"
        );
    };
    let Ok(level) = arg.parse::<u8>() else {
        return format!("verbose: нужен 0, 1 или 2 (сейчас {current})");
    };
    let level = clamp_verbose(level);
    store_telegram_verbose(level);
    logging::info(&format!("telegram: verbose level set to {level}"));
    match level {
        0 => "verbose 0: только «печатает», ответ придёт целиком".to_string(),
        1 => "verbose 1: хвост ответа в одном сообщении, правится на ходу".to_string(),
        _ => "verbose 2: длинный хвост (1800 символов) в одном сообщении".to_string(),
    }
}

/// One row of `/sessions`: what a phone needs to recognise a session.
struct SessionRow {
    id: String,
    name: String,
    dir: String,
    status: String,
    age_mins: i64,
}

fn session_label(row: &SessionRow) -> String {
    if row.name.is_empty() {
        row.id.clone()
    } else {
        row.name.clone()
    }
}

/// `/sessions` reply: newest first, the bound one marked.
fn format_session_list(rows: &[SessionRow], current: Option<&str>) -> String {
    if rows.is_empty() {
        return "No sessions on this machine yet.".to_string();
    }
    let mut text = String::from("Sessions (newest first):\n");
    for (index, row) in rows.iter().enumerate() {
        let mark = if Some(row.id.as_str()) == current {
            " ←"
        } else {
            ""
        };
        text.push_str(&format!(
            "{}. {} · {} · {} · {}m{mark}\n",
            index + 1,
            session_label(row),
            row.dir.rsplit(['\\', '/']).next().unwrap_or(&row.dir),
            if row.status.is_empty() {
                "-"
            } else {
                &row.status
            },
            row.age_mins
        ));
    }
    text.push_str("\n/use <number or name> binds this chat to a session");
    text
}

/// `/use <number>`, a session name, or an id prefix.
fn resolve_session_arg<'a>(arg: &str, rows: &'a [SessionRow]) -> Option<&'a SessionRow> {
    if let Ok(index) = arg.parse::<usize>()
        && let Some(row) = index.checked_sub(1).and_then(|zero| rows.get(zero))
    {
        return Some(row);
    }
    rows.iter()
        .find(|row| row.id == arg)
        .or_else(|| rows.iter().find(|row| row.name == arg))
        .or_else(|| {
            rows.iter()
                .find(|row| row.id.starts_with(arg) || row.name.starts_with(arg))
        })
        // A phone user types a fragment, not a full id: `mouse` has to find
        // `session_mouse_1`. Newest wins because the list is already ordered.
        .or_else(|| {
            rows.iter()
                .find(|row| row.id.contains(arg) || row.name.contains(arg))
        })
}

/// Recently active sessions, newest first. Files are sorted by mtime BEFORE any
/// JSON parse, so a profile with hundreds of session files stays cheap.
fn recent_sessions(limit: usize) -> Vec<SessionRow> {
    let Ok(dir) = crate::storage::jcode_dir() else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(dir.join("sessions")) else {
        return Vec::new();
    };
    let mut files: Vec<(std::time::SystemTime, std::path::PathBuf)> = entries
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.path().extension().and_then(|ext| ext.to_str()) == Some("json"))
        .filter_map(|entry| {
            let modified = entry.metadata().and_then(|meta| meta.modified()).ok()?;
            Some((modified, entry.path()))
        })
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0));
    files.truncate(limit);

    let now = std::time::SystemTime::now();
    files
        .iter()
        .filter_map(|(modified, path)| {
            let text = std::fs::read_to_string(path).ok()?;
            let value: serde_json::Value = serde_json::from_str(&text).ok()?;
            Some(SessionRow {
                id: value.get("id").and_then(|v| v.as_str())?.to_string(),
                name: value
                    .get("short_name")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                dir: value
                    .get("working_dir")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                status: value
                    .get("status")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                age_mins: now
                    .duration_since(*modified)
                    .ok()
                    .map(|age| age.as_secs() as i64 / 60)
                    .unwrap_or(0),
            })
        })
        .collect()
}

/// `/sessions`: what exists, newest first, bound one marked.
fn telegram_sessions_reply() -> String {
    let rows = recent_sessions(10);
    let current = load_telegram_session();
    format_session_list(&rows, current.as_deref())
}

/// `/use <number or name>`: bind this chat to an existing session.
fn telegram_use_reply(text: &str) -> String {
    let rows = recent_sessions(10);
    let current = load_telegram_session();
    let Some(arg) = text.split_whitespace().nth(1) else {
        return format_session_list(&rows, current.as_deref());
    };
    let Some(row) = resolve_session_arg(arg, &rows) else {
        return format!(
            "Nothing matches {}\n\n{}",
            arg,
            format_session_list(&rows, current.as_deref())
        );
    };
    store_telegram_session(&row.id);
    format!(
        "Bound to {} ({})\nin {}\nthe next message continues that session",
        session_label(row),
        row.id,
        if row.dir.is_empty() {
            "its stored directory"
        } else {
            &row.dir
        }
    )
}

/// Where the telegram chat session runs: the stored `/cwd` value wins, then the
/// one-shot `JCODE_TELEGRAM_WORKING_DIR` override. Without either the server
/// picks its own directory, which is the user profile on this host.
fn telegram_working_dir() -> Option<String> {
    load_telegram_working_dir().or_else(|| std::env::var("JCODE_TELEGRAM_WORKING_DIR").ok())
}

fn telegram_working_dir_path() -> Option<std::path::PathBuf> {
    crate::storage::jcode_dir()
        .ok()
        .map(|dir| dir.join("telegram").join("working_dir"))
}

fn load_telegram_working_dir() -> Option<String> {
    let path = telegram_working_dir_path()?;
    std::fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|dir| !dir.is_empty())
}

fn store_telegram_working_dir(dir: &str) {
    let Some(path) = telegram_working_dir_path() else {
        return;
    };
    if let Some(parent) = path.parent()
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        logging::warn(&format!(
            "telegram: cannot create {}: {}",
            parent.display(),
            e
        ));
        return;
    }
    if let Err(e) = std::fs::write(&path, dir) {
        logging::warn(&format!("telegram: cannot store working dir: {}", e));
    }
}

/// Turn what a phone typed into the absolute directory the session will run in.
///
/// MEASURED against the code 2026-12-03: `/cwd proj` stored the string `proj`, and
/// `attach()` sends that value to the server as `working_dir`, where it is resolved
/// against the SERVER's working directory — not the one the phone meant. A leading
/// `~` was not expanded at all and answered `no such directory: ~/.jcode`. Absolute,
/// expanded input is the only thing the chat can rely on.
///
/// `std::fs::canonicalize` is deliberately not used: on Windows it returns the
/// verbatim `\\?\C:\...` form, which is unreadable in a reply and surprising as a
/// stored value.
///
/// reference: std::path::Path docs, https://doc.rust-lang.org/std/path/struct.Path.html
/// (read 2026-12-03): `is_absolute` is true only for a prefix AND a root on Windows,
/// and `join` adjoins a relative path to the current directory.
fn normalize_dir_arg(raw: &str) -> String {
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .ok();
    let cwd = std::env::current_dir().ok();
    normalize_dir_arg_with(raw, home.as_deref(), cwd.as_deref())
}

fn normalize_dir_arg_with(raw: &str, home: Option<&str>, cwd: Option<&std::path::Path>) -> String {
    let trimmed = raw.trim().trim_matches('"').trim();
    let expanded = match (trimmed, home) {
        ("~", Some(home)) => home.to_string(),
        (rest, Some(home)) if rest.starts_with("~/") || rest.starts_with("~\\") => {
            // Joining instead of concatenating keeps the platform separator: a plain
            // `format!` produced `C:\Users\WorkShop1/proj` with a forward slash and
            // the test caught it.
            std::path::Path::new(home)
                .join(&rest[2..])
                .to_string_lossy()
                .into_owned()
        }
        (rest, _) => rest.to_string(),
    };
    let path = std::path::Path::new(&expanded);
    if path.is_absolute() {
        return expanded;
    }
    match cwd {
        Some(dir) => dir.join(path).to_string_lossy().into_owned(),
        None => expanded,
    }
}

/// Reply text for `/cwd` plus, when a valid path was given, the value to store.
/// Pure so the three outcomes can be tested without touching the filesystem.
fn telegram_cwd_reply(
    arg: Option<&str>,
    current: Option<&str>,
    is_dir: &dyn Fn(&str) -> bool,
) -> (String, Option<String>) {
    match arg {
        None => (
            format!(
                "session directory: {}",
                current.unwrap_or("the server working directory")
            ),
            None,
        ),
        Some(path) if is_dir(path) => (
            format!("session directory set to {path}"),
            Some(path.to_string()),
        ),
        Some(path) => (format!("no such directory: {path}"), None),
    }
}

/// `/new`: drop the stored session so the next message starts a fresh one in
/// the current directory. The reply says where that session will run, because
/// "new session" alone does not tell a phone user which project it means.
fn telegram_new_session_reply(had_session: bool, dir: Option<&str>) -> String {
    let dir = dir.unwrap_or("the server directory");
    format!(
        "{}\nnext message starts a new session in {dir}",
        if had_session {
            "session forgotten"
        } else {
            "no stored session to forget"
        }
    )
}

fn telegram_new_session_command() -> String {
    let had_session = load_telegram_session().is_some();
    if had_session {
        clear_telegram_session();
    }
    telegram_new_session_reply(had_session, telegram_working_dir().as_deref())
}

/// A stored session keeps the directory it was created with, so moving the
/// chat to another directory cannot move that session: it is dropped and the
/// next message starts a new one where asked.
fn cwd_moved_reply(reply: &str, had_session: bool) -> String {
    if had_session {
        format!("{reply}\nnext message starts a new session there")
    } else {
        reply.to_string()
    }
}

/// `/cwd` and `/cwd <path>`: where the chat session runs, so a chat can be
/// pointed at one project before work is sent into it.
fn telegram_cwd_command(text: &str) -> String {
    let rest = text
        .split_whitespace()
        .skip(1)
        .collect::<Vec<_>>()
        .join(" ");
    let rest = rest.trim().trim_matches('"').trim();
    let arg = if rest.is_empty() {
        None
    } else {
        Some(normalize_dir_arg(rest))
    };
    let current = telegram_working_dir();
    let (reply, persist) = telegram_cwd_reply(arg.as_deref(), current.as_deref(), &|candidate| {
        std::path::Path::new(candidate).is_dir()
    });
    if let Some(dir) = persist {
        let had_session = load_telegram_session().is_some();
        store_telegram_working_dir(&dir);
        if had_session {
            clear_telegram_session();
            return cwd_moved_reply(&reply, true);
        }
    }
    reply
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answer_send_failure_is_told_to_the_chat_not_only_logged() {
        // Silence in the chat was the owner's "сделал или нет" question (2026-12-03).
        let notice = telegram_answer_send_failure_notice(
            3406,
            "Telegram API error (400 Bad Request): message is too long",
        );
        assert!(notice.contains("3406"), "{notice}");
        assert!(notice.contains("400"), "{notice}");
    }

    #[test]
    fn command_word_strips_the_group_bot_suffix_and_ignores_plain_text() {
        // reference: https://core.telegram.org/bots/features#commands (fetched 2026-12-03)
        // - in a group the keyword arrives as `/word@bot_name`.
        assert_eq!(
            telegram_command_word("/status@jcode_bot").as_deref(),
            Some("/status")
        );
        assert_eq!(telegram_command_word("  /USE  2 ").as_deref(), Some("/use"));
        assert_eq!(telegram_command_word("status"), None);
        assert_eq!(telegram_command_word(""), None);
    }

    #[test]
    fn unknown_command_is_answered_instead_of_reaching_the_agent() {
        // A typo in a command name used to be delivered to the session as a prompt, so
        // the owner got an answer about something he never asked (2026-12-03).
        assert_eq!(
            telegram_command_word("/sesions").as_deref(),
            Some("/sesions")
        );
        let text = telegram_unknown_command_text("/sesions");
        assert!(text.contains("/sesions"), "{text}");
        assert!(text.contains("/sessions"), "{text}");
        assert!(text.contains("/help"), "{text}");
    }

    #[test]
    fn verbose_levels_cap_at_two_so_the_ui_never_gets_a_level_it_cannot_render() {
        assert_eq!(clamp_verbose(0), 0);
        assert_eq!(clamp_verbose(1), 1);
        assert_eq!(clamp_verbose(2), 2);
        assert_eq!(clamp_verbose(9), 2);
    }

    #[test]
    fn clip_tail_keeps_the_end_of_a_growing_answer() {
        assert_eq!(clip_tail("short", 10), "short");
        assert_eq!(clip_tail("abcdef", 3), "…def");
        // Cyrillic is two bytes per char: the tail must count chars, not bytes.
        assert_eq!(clip_tail("приветмир", 4), "…тмир");
    }

    #[test]
    fn session_list_marks_the_bound_session_and_resolves_by_index_and_name() {
        let rows = vec![
            SessionRow {
                id: "session_panda".to_string(),
                name: "panda".to_string(),
                dir: "C:\\proj\\jcode".to_string(),
                status: "idle".to_string(),
                age_mins: 3,
            },
            SessionRow {
                id: "session_mouse_1".to_string(),
                name: String::new(),
                dir: "C:\\Users\\WorkShop1".to_string(),
                status: String::new(),
                age_mins: 42,
            },
        ];
        let text = format_session_list(&rows, Some("session_mouse_1"));
        assert!(text.contains("1. panda · jcode · idle · 3m\n"), "{text}");
        assert!(
            text.contains("2. session_mouse_1 · WorkShop1 · - · 42m ←"),
            "{text}"
        );
        assert!(text.contains("/use"));
        assert_eq!(resolve_session_arg("1", &rows).unwrap().id, "session_panda");
        assert_eq!(
            resolve_session_arg("panda", &rows).unwrap().id,
            "session_panda"
        );
        assert_eq!(
            resolve_session_arg("mouse", &rows).unwrap().id,
            "session_mouse_1"
        );
        assert!(resolve_session_arg("9", &rows).is_none());
        assert!(format_session_list(&[], None).contains("No sessions"));
    }

    #[test]
    fn test_discord_multi_channel_registry_wiring() {
        let mut cfg = SafetyConfig {
            discord_enabled: true,
            discord_bot_token: Some("bot-token".to_string()),
            discord_channel_id: Some("111".to_string()),
            ..SafetyConfig::default()
        };
        let reg = ChannelRegistry::from_config(&cfg);
        let names = reg.channel_names();
        assert_eq!(names.iter().filter(|n| **n == "discord").count(), 1);
        assert_eq!(names.iter().filter(|n| n.starts_with("discord_session:")).count(), 0);
        assert!(reg.send_enabled().iter().any(|c| c.name() == "discord"));
        assert!(reg.channel_names().contains(&"discord".to_string()));

        cfg.discord_session_channels = vec![
            "222".to_string(),
            "333:/tmp/health".to_string(),
        ];
        let reg = ChannelRegistry::from_config(&cfg);
        let names = reg.channel_names();
        assert_eq!(names.iter().filter(|n| **n == "discord").count(), 1);
        assert_eq!(names.iter().filter(|n| n.starts_with("discord_session:")).count(), 2);
        assert!(names.contains(&"discord_session:222".to_string()));
        assert!(names.contains(&"discord_session:333".to_string()));
        // Ambient fan-out must never reach a session-bound channel, otherwise
        // health conversations would receive unrelated system notifications.
        assert!(reg.send_enabled().iter().all(|c| c.name() == "discord"));
        assert!(reg.find_by_name("discord_session:333").is_some());

        // The notification tool's real fan-out path uses `send_enabled()`.
        // It must never contain a session-bound channel: that is the channel
        // a user's health conversation lives in.
        let fan_out_channels = reg.send_enabled();
        let fan_out: Vec<&str> = fan_out_channels
            .iter()
            .map(|c| c.name())
            .collect();
        assert!(!fan_out.iter().any(|n| n.starts_with("discord_session:")));
        // Both channels are two-way: ambient replies via the runner, each
        // session channel via its own stored session.
        let reply_count = reg
            .channels
            .iter()
            .filter(|c| c.is_reply_enabled())
            .count();
        assert_eq!(reply_count, 2); // telegram disabled; 2 session channels only
    }

    #[test]
    fn test_real_user_config_isolates_ambient_from_health_session() {
        let path = std::path::Path::new(&std::env::var("USERPROFILE").unwrap_or_default())
            .join(".jcode/config.toml");
        let text = std::fs::read_to_string(&path).expect("real user config readable");
        let cfg: crate::config::Config = toml::from_str(&text).expect("real user config parses");
        let reg = ChannelRegistry::from_config(&cfg.safety);
        let names = reg.channel_names();
        assert_eq!(names.iter().filter(|n| **n == "discord").count(), 1);
        assert_eq!(
            names
                .iter()
                .filter(|n| n.as_str() == "discord_session:1483511824724000839")
                .count(),
            1
        );
        assert_eq!(
            cfg.safety.discord_channel_id.as_deref(),
            Some("1578000116277837896")
        );
        assert!(cfg
            .safety
            .discord_session_channels
            .iter()
            .any(|b| b.starts_with("1483511824724000839:")));
        // Notification fan-out must not carry the health channel.
        assert!(reg
            .send_enabled()
            .iter()
            .all(|c| c.name() != "discord_session:1483511824724000839"));
    }

    #[test]
    fn test_discord_channel_id_overlap_skips_duplicate_ambient_reply_loop() {
        let cfg = SafetyConfig {
            discord_enabled: true,
            discord_bot_token: Some("bot-token".to_string()),
            discord_channel_id: Some("111".to_string()),
            discord_session_channels: vec!["111:/tmp/health".to_string()],
            ..SafetyConfig::default()
        };
        let reg = ChannelRegistry::from_config(&cfg);
        let names = reg.channel_names();
        assert_eq!(names.iter().filter(|n| **n == "discord").count(), 0);
        assert_eq!(
            names
                .iter()
                .filter(|n| n.starts_with("discord_session:"))
                .count(),
            1
        );
        assert!(names.contains(&"discord_session:111".to_string()));
    }

    #[test]
    fn test_discord_message_parse() {
        let json = r#"{
            "id": "123456",
            "content": "hello agent",
            "author": {"id": "789", "bot": false}
        }"#;
        let msg: DiscordMessage = serde_json::from_str(json).unwrap();
        assert_eq!(msg.id, "123456");
        assert_eq!(msg.content, "hello agent");
        assert!(!msg.author.bot.unwrap());
    }

    #[test]
    fn test_discord_bot_message_parse() {
        let json = r#"{
            "id": "999",
            "content": "bot response",
            "author": {"id": "111", "bot": true}
        }"#;
        let msg: DiscordMessage = serde_json::from_str(json).unwrap();
        assert!(msg.author.bot.unwrap());
    }

    #[test]
    fn test_relay_events_parse() {
        let json = r#"{
            "events": [
                {"seq": 5, "type": "prompt", "text": "run the tests"},
                {"seq": 6, "type": "prompt", "text": "now lint"}
            ],
            "next_after": 6
        }"#;
        let parsed: RelayEventsResponse = serde_json::from_str(json).unwrap();
        assert_eq!(parsed.events.len(), 2);
        assert_eq!(parsed.events[0].seq, 5);
        assert_eq!(parsed.events[0].text.as_deref(), Some("run the tests"));
        assert_eq!(parsed.next_after, 6);
    }

    #[test]
    fn test_relay_events_empty() {
        let json = r#"{"events": [], "next_after": 0}"#;
        let parsed: RelayEventsResponse = serde_json::from_str(json).unwrap();
        assert!(parsed.events.is_empty());
        assert_eq!(parsed.next_after, 0);
    }

    #[test]
    fn test_relay_url_encoding() {
        assert_eq!(urlencoding_encode("sess-relay-test"), "sess-relay-test");
        assert_eq!(urlencoding_encode("a/b c"), "a%2Fb%20c");
        assert_eq!(urlencoding_encode("user.name~1_2"), "user.name~1_2");
    }

    #[test]
    fn test_relay_url_join() {
        let ch = JadeRelayChannel::new(
            "https://example.com/api".to_string(),
            "tok".to_string(),
            Some("jeremy".to_string()),
            "jeremy".to_string(),
            "sess-1".to_string(),
            true,
        );
        assert_eq!(ch.url("v1/devices"), "https://example.com/api/v1/devices");
        assert_eq!(ch.url("/v1/devices"), "https://example.com/api/v1/devices");
    }

    #[test]
    fn test_relay_registry_wiring() {
        // Disabled: not registered.
        let cfg = SafetyConfig::default();
        let reg = ChannelRegistry::from_config(&cfg);
        assert!(!reg.channel_names().iter().any(|n| n == "jade_relay"));

        // Enabled but incomplete: skipped with a warning.
        let mut cfg = SafetyConfig {
            jade_relay_enabled: true,
            ..SafetyConfig::default()
        };
        let reg = ChannelRegistry::from_config(&cfg);
        assert!(!reg.channel_names().iter().any(|n| n == "jade_relay"));

        // Enabled and complete: registered.
        cfg.jade_relay_api_base = Some("https://example.com/".to_string());
        cfg.jade_relay_token = Some("tok".to_string());
        cfg.jade_relay_session_id = Some("sess-1".to_string());
        let reg = ChannelRegistry::from_config(&cfg);
        assert!(reg.channel_names().iter().any(|n| n == "jade_relay"));
    }

    /// Telegram registration has no test of its own before this one; the channel
    /// was verified only by hand on a live host (chat 110866594). The registry
    /// needs BOTH a token and a chat_id, so the incomplete cases are the ones
    /// worth pinning: a token without a chat_id must not register a channel that
    /// could never receive anything.
    #[test]
    fn test_telegram_registry_wiring() {
        // Disabled: not registered.
        let cfg = SafetyConfig::default();
        let reg = ChannelRegistry::from_config(&cfg);
        assert!(!reg.channel_names().iter().any(|n| n == "telegram"));

        // Enabled but empty: skipped.
        let mut cfg = SafetyConfig {
            telegram_enabled: true,
            ..SafetyConfig::default()
        };
        let reg = ChannelRegistry::from_config(&cfg);
        assert!(!reg.channel_names().iter().any(|n| n == "telegram"));

        // Token without chat_id: still skipped, the pair is required.
        cfg.telegram_bot_token = Some("123:abc".to_string());
        let reg = ChannelRegistry::from_config(&cfg);
        assert!(!reg.channel_names().iter().any(|n| n == "telegram"));

        // Complete pair: registered, and the send path is offered even when
        // replies are disabled (notification-only setup).
        cfg.telegram_chat_id = Some("110866594".to_string());
        cfg.telegram_reply_enabled = false;
        let reg = ChannelRegistry::from_config(&cfg);
        assert!(reg.channel_names().iter().any(|n| n == "telegram"));
        assert!(reg.send_enabled().iter().any(|c| c.name() == "telegram"));
    }

    /// `/stop` must be recognized in every form a phone client produces, and
    /// nothing else may stop a running turn.
    #[test]
    fn stop_command_is_recognized_with_and_without_a_bot_suffix() {
        for text in ["/stop", "  /STOP ", "/stop@jcode_bot", "/stop extra words"] {
            assert!(is_stop_command(text.trim()), "{text:?} must stop a turn");
        }
        for text in ["stop", "/stops", "/status", "/use 2", "останови"] {
            assert!(!is_stop_command(text), "{text:?} must not stop a turn");
        }
    }

    /// `/last` must answer in ONE chat message. The stored report on this host was
    /// 103 035 characters (measured 2026-12-03), and `send_message` splits anything
    /// over 4096 into extra messages, so an uncapped `/last` would arrive as ~25
    /// bubbles — the dump this surface exists to avoid.
    #[test]
    fn last_report_request_answers_one_message_and_names_the_file() {
        let short = "# Summary\n\nall done";
        assert_eq!(clip_last_report_for_chat(short), short);

        let long = "я".repeat(10_000);
        let out = clip_last_report_for_chat(&long);
        assert!(
            out.chars().count() <= LAST_REPORT_CHAT_CHARS + 120,
            "one message worth of report, got {} chars",
            out.chars().count()
        );
        assert!(
            out.starts_with("яяя"),
            "the head is what a reader wants first"
        );
        assert!(out.contains("10000 символов всего"), "{out}");
        assert!(out.contains("last-report.md"), "{out}");
    }

    /// MEASURED 2026-12-02: before this, `/status` was forwarded to the agent as a
    /// prompt and the bot answered "message sent", so a command looked handled and
    /// was not. These cases pin what the bot answers itself.
    #[test]
    fn test_telegram_command_texts() {
        let status = r#"{"status":"idle","loop_running":true,"queue_count":2,
            "overdue_queue_count":1,"active_user_sessions":3,
            "next_queue_preview":"nightly audit","next_queue_due":"2026-12-03T01:00:00Z"}"#;

        assert!(TELEGRAM_HELP.contains("Send any text to talk to the agent"));
        assert!(TELEGRAM_HELP.contains("/status"));
        assert!(TELEGRAM_HELP.contains("/queue"));
        assert!(TELEGRAM_HELP.contains("/cwd"));
        assert!(TELEGRAM_HELP.contains("/new"));
        assert!(TELEGRAM_HELP.contains("/stop"));

        let status_reply = telegram_status_text(status, None, None);
        assert!(status_reply.contains("jcode: idle"), "{status_reply}");
        assert!(
            status_reply.contains("queue 2 (1 overdue)"),
            "{status_reply}"
        );
        assert!(status_reply.contains("sessions 3"), "{status_reply}");
        assert!(status_reply.contains("nightly audit"), "{status_reply}");
        assert!(
            status_reply.contains("chat: a new session per message in the server directory"),
            "{status_reply}"
        );
        assert!(status_reply.contains("\nbuild: "), "{status_reply}");

        let chat_status =
            telegram_status_text(status, Some("session_otter_1_abc"), Some("C:\\proj"));
        assert!(
            chat_status.contains("chat: session_otter_1_abc in C:\\proj"),
            "{chat_status}"
        );

        // Malformed state JSON must not panic.
        assert_eq!(
            telegram_status_text("not json", None, None),
            "status unavailable"
        );
        assert_eq!(telegram_queue_text("not json"), "queue unavailable");
        assert_eq!(telegram_queue_text("[]"), "queue is empty");

        let queue = r#"[
            {"scheduled_for":"2026-12-03T01:00:00Z","task_description":"nightly audit","overdue":true},
            {"scheduled_for":"2026-12-03T02:00:00Z","task_description":null,"context":"fallback text"}
        ]"#;
        let queue_reply = telegram_queue_text(queue);
        assert!(queue_reply.contains("nightly audit"), "{queue_reply}");
        assert!(
            queue_reply.contains("! 2026-12-03T01:00:00Z"),
            "{queue_reply}"
        );
        assert!(queue_reply.contains("fallback text"), "{queue_reply}");
    }

    #[test]
    fn busy_session_retry_is_bounded_then_falls_back() {
        // Waiting keeps the conversation; the budget keeps a long turn from holding
        // the chat forever (2026-12-03).
        assert_eq!(busy_retry_delay(0), Some(std::time::Duration::from_secs(5)));
        assert_eq!(busy_retry_delay(5), Some(std::time::Duration::from_secs(5)));
        assert_eq!(busy_retry_delay(6), None);
        assert_eq!(busy_retry_delay(99), None);
    }

    #[test]
    fn session_busy_error_matches_only_the_server_refusal() {
        assert!(session_busy_error("Already processing a message"));
        assert!(session_busy_error("error: already processing a message"));
        assert!(!session_busy_error("target session not found: session_x"));
        assert!(!session_busy_error("connection reset by peer"));
        assert!(!session_busy_error(""));
    }

    #[test]
    fn new_session_reply_states_the_directory() {
        assert_eq!(
            telegram_new_session_reply(true, Some("C:\\proj")),
            "session forgotten\nnext message starts a new session in C:\\proj"
        );
        assert_eq!(
            telegram_new_session_reply(false, None),
            "no stored session to forget\nnext message starts a new session in the server directory"
        );
    }

    #[test]
    fn foreign_sender_warning_names_both_chats() {
        let text = telegram_foreign_sender_warning("999", "110866594");
        assert!(text.contains("chat 999"), "{text}");
        assert!(text.contains("bound to chat 110866594"), "{text}");
        assert!(text.starts_with("telegram: ignored"), "{text}");
    }

    #[test]
    fn cwd_argument_is_expanded_and_made_absolute() {
        // A relative path used to be stored verbatim and resolved by the SERVER, and
        // `~` was not expanded at all (measured against the code 2026-12-03).
        let cwd = std::path::Path::new("C:\\Users\\WorkShop1");
        assert_eq!(
            normalize_dir_arg_with("proj", Some("C:\\Users\\WorkShop1"), Some(cwd)),
            "C:\\Users\\WorkShop1\\proj"
        );
        assert_eq!(
            normalize_dir_arg_with("~/proj", Some("C:\\Users\\WorkShop1"), Some(cwd)),
            "C:\\Users\\WorkShop1\\proj"
        );
        assert_eq!(
            normalize_dir_arg_with("~", Some("C:\\Users\\WorkShop1"), Some(cwd)),
            "C:\\Users\\WorkShop1"
        );
        // An already absolute path is left exactly as typed, so the reply quotes it
        // back the way the owner wrote it.
        assert_eq!(
            normalize_dir_arg_with("D:\\Data", Some("C:\\Users\\WorkShop1"), Some(cwd)),
            "D:\\Data"
        );
        // Quotes and padding from a phone keyboard are not part of the path.
        assert_eq!(
            normalize_dir_arg_with("  \"D:\\Data\"  ", None, Some(cwd)),
            "D:\\Data"
        );
    }

    #[test]
    fn cwd_replies_cover_show_set_and_missing() {
        let always = |_: &str| true;
        let never = |_: &str| false;
        assert_eq!(
            telegram_cwd_reply(None, Some("C:\\proj"), &always),
            ("session directory: C:\\proj".to_string(), None)
        );
        assert_eq!(
            telegram_cwd_reply(None, None, &always),
            (
                "session directory: the server working directory".to_string(),
                None
            )
        );
        assert_eq!(
            telegram_cwd_reply(Some("C:\\proj"), None, &always),
            (
                "session directory set to C:\\proj".to_string(),
                Some("C:\\proj".to_string())
            )
        );
        assert_eq!(
            telegram_cwd_reply(Some("C:\\nope"), None, &never),
            ("no such directory: C:\\nope".to_string(), None)
        );
        // A moved directory drops the old session, so the reply has to say that
        // the next message starts a new one.
        assert_eq!(
            cwd_moved_reply("session directory set to C:\\proj", false),
            "session directory set to C:\\proj"
        );
        assert_eq!(
            cwd_moved_reply("session directory set to C:\\proj", true),
            "session directory set to C:\\proj\nnext message starts a new session there"
        );
    }

    #[test]
    fn duplicate_poller_error_names_only_the_conflict_case() {
        // Measured on this host 2026-12-02: Telegram answers a second
        // long-poller with exactly this text.
        assert!(duplicate_poller_error(
            "Telegram getUpdates error: Conflict: terminated by other getUpdates request; \
             make sure that only one bot instance is running"
        ));
        assert!(!duplicate_poller_error(
            "Telegram getUpdates error: timed out"
        ));
        assert!(!duplicate_poller_error("Conflict"));
    }

    #[test]
    fn transport_fault_matches_the_measured_poll_errors_only() {
        // MEASURED 2026-12-02: this exact text was logged 36 times in one day
        // and the next poll always succeeded.
        assert!(transport_fault(
            "error sending request for url (https://api.telegram.org/bot.../getUpdates)"
        ));
        assert!(transport_fault(
            "connection closed before message completed"
        ));
        assert!(!transport_fault(
            "Telegram getUpdates error: Conflict: terminated by other getUpdates request"
        ));
        assert!(!transport_fault("Telegram getUpdates error: timed out"));
    }

    /// The owner requires the telegram surface and ambient to stay independent
    /// (archived goal `telegram-surface-cleanup`). MEASURED 2026-12-02: the reply
    /// path called `runner.inject_message(..)`, which pushed the text into the
    /// ambient cycle, so this pins that the coupling does not come back.
    #[test]
    fn test_telegram_reply_path_is_not_wired_into_ambient() {
        // The needles are assembled at runtime so this test's own text cannot
        // match them, and comment lines are skipped because they document the
        // removed coupling on purpose.
        let inject_needle = concat!(".inject_", "message(");
        let telegram_needle = format!("\"{}\"", "telegram");
        let offenders: Vec<&str> = include_str!("channel.rs")
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .filter(|line| line.contains(inject_needle) && line.contains(&telegram_needle))
            .collect();
        assert!(
            offenders.is_empty(),
            "telegram must deliver to a session, never into the ambient runner: {offenders:?}"
        );
    }

    /// Live check of the decoupled delivery path against the daemon that is
    /// running right now: it proves the reply comes from a SESSION and not from
    /// the ambient cycle. Ignored by default because it needs a live server and
    /// spends one real model turn:
    ///   cargo test -p jcode-app-core --lib -- --ignored --nocapture telegram_delivery_live
    #[tokio::test]
    #[ignore = "requires a live jcode server"]
    async fn test_telegram_delivery_live() {
        let channel = TelegramChannel::new(String::new(), String::new(), false);
        let answer = channel
            .deliver_to_session("Reply with the single word: pong", None, None)
            .await
            .expect("session delivery");
        assert!(!answer.trim().is_empty(), "session answered nothing");
        assert!(
            tokio::fs::try_exists(&telegram_session_path().expect("session path"))
                .await
                .unwrap_or(false),
            "the telegram session id must be stored for continuity"
        );
        println!("live answer: {answer}");
    }

    #[test]
    fn test_discord_retry_command_and_progress_text() {
        assert!(is_discord_retry_command("retry"));
        assert!(is_discord_retry_command("Повтори"));
        assert!(!is_discord_retry_command("retry please"));
        assert!(discord_progress_checkpoint_text().contains('⏳'));
        assert!(discord_retry_empty_text().contains('🔁'));
    }

    #[test]
    fn test_discord_typing_url_uses_official_endpoint() {
        assert_eq!(
            discord_typing_url("1483511824724000839"),
            "https://discord.com/api/v10/channels/1483511824724000839/typing"
        );
    }

    /// Live check of the session-bound Discord delivery path against the daemon
    /// that is running right now: it proves the reply comes from a dedicated
    /// session and that its id is stored for continuity. Ignored by default
    /// because it needs a live server and spends one real model turn:
    ///   cargo test -p jcode-app-core --lib -- --ignored --nocapture discord_session_delivery_live
    #[tokio::test]
    #[ignore = "requires a live jcode server"]
    async fn test_discord_session_delivery_live() {
        const CHANNEL_ID: &str = "1483511824724000839";
        let channel = DiscordChannel::new(
            String::new(),
            CHANNEL_ID.to_string(),
            true,
            None,
            Some(DiscordSessionConfig {
                working_dir: Some(r"C:\Users\WorkShop1".to_string()),
            }),
        );
        let answer = channel
            .deliver_to_discord_session("Reply with the single word: pong")
            .await
            .expect("session delivery");
        assert!(!answer.trim().is_empty(), "session answered nothing");
        assert!(
            tokio::fs::try_exists(&discord_session_path(CHANNEL_ID).expect("session path"))
                .await
                .unwrap_or(false),
            "the discord session id must be stored for continuity"
        );
        println!("live answer: {answer}");
    }

    /// Live end-to-end test against the real Jade relay. Ignored by default;
    /// run with the relay env vars set:
    ///   JADE_RELAY_API_BASE, JADE_RELAY_TOKEN, JADE_RELAY_TOKEN_ID,
    ///   JADE_RELAY_USER_ID, JADE_RELAY_SESSION_ID
    ///   cargo test -p jcode-app-core relay_live -- --ignored --nocapture
    #[tokio::test]
    #[ignore = "requires live Jade relay credentials"]
    async fn test_relay_live_roundtrip() {
        let api_base = match jcode_env::var("JADE_RELAY_API_BASE") {
            Ok(v) => v,
            Err(_) => {
                eprintln!("skipping: JADE_RELAY_API_BASE not set");
                return;
            }
        };
        let token = jcode_env::var("JADE_RELAY_TOKEN").expect("JADE_RELAY_TOKEN");
        let token_id = jcode_env::var("JADE_RELAY_TOKEN_ID").ok();
        let user_id = jcode_env::var("JADE_RELAY_USER_ID").unwrap_or_else(|_| "jeremy".to_string());
        let session_id = jcode_env::var("JADE_RELAY_SESSION_ID")
            .unwrap_or_else(|_| format!("rust-live-{}", chrono::Utc::now().timestamp()));

        let ch = JadeRelayChannel::new(
            api_base,
            token,
            token_id.clone(),
            user_id.clone(),
            session_id.clone(),
            true,
        );

        // 1) heartbeat (device register)
        ch.heartbeat("jcode-test-device").await;

        // 2) baseline cursor: no prompts yet
        let (events, after) = ch.poll_prompts(0, 0).await.expect("baseline poll");
        eprintln!("baseline: {} events, next_after={}", events.len(), after);

        // 3) simulate a cloud client posting a prompt by POSTing a prompt event
        let prompt_text = format!(
            "hello from rust live test {}",
            chrono::Utc::now().timestamp()
        );
        let prompt_body = serde_json::json!({
            "user_id": user_id,
            "type": "prompt",
            "text": prompt_text,
            "origin": "rust-test-client",
        });
        let resp = ch
            .auth(
                ch.client
                    .post(ch.url(&format!(
                        "v1/sessions/{}/events",
                        urlencoding_encode(&session_id)
                    )))
                    .json(&prompt_body),
            )
            .send()
            .await
            .expect("post prompt");
        assert!(
            resp.status().is_success(),
            "post prompt status {}",
            resp.status()
        );

        // 4) the channel polls and sees the prompt
        let (events, after2) = ch.poll_prompts(after, 5).await.expect("poll after prompt");
        assert!(!events.is_empty(), "expected at least one prompt event");
        let prompt_ev = events
            .iter()
            .find(|e| e.text.as_deref() == Some(prompt_text.as_str()))
            .expect("our prompt event present");
        eprintln!("received prompt seq={} after2={}", prompt_ev.seq, after2);

        // 5) the channel posts a response tied to that prompt's seq
        let reply = format!("rust live reply to seq {}", prompt_ev.seq);
        ch.post_response(&reply, prompt_ev.seq)
            .await
            .expect("post response");

        // 6) verify the response is visible (poll all event types via raw GET)
        let verify_url = ch.url(&format!(
            "v1/sessions/{}/events?user_id={}&after=0&types=response&wait=5",
            urlencoding_encode(&session_id),
            urlencoding_encode(&user_id)
        ));
        let verify: RelayEventsResponse = ch
            .auth(ch.client.get(&verify_url))
            .send()
            .await
            .expect("verify get")
            .json()
            .await
            .expect("verify json");
        assert!(
            verify
                .events
                .iter()
                .any(|e| e.text.as_deref() == Some(reply.as_str())),
            "response event should be readable back from the relay"
        );
        eprintln!("LIVE ROUNDTRIP OK: prompt -> poll -> response verified");
    }

    /// Live proof of the busy-session recovery: one session is given a slow
    /// turn, then a delivery is attempted against that same stored session.
    /// Ignored by default because it needs a live server and spends two real
    /// model turns:
    ///   cargo test -p jcode-app-core --lib -- --ignored --nocapture busy_recovery_live
    #[tokio::test]
    #[ignore = "requires a live jcode server"]
    async fn test_telegram_busy_recovery_live() {
        let channel = TelegramChannel::new(String::new(), String::new(), false);
        clear_telegram_session();

        let mut busy = crate::server::Client::connect()
            .await
            .expect("connect to the live server");
        TelegramChannel::attach(&mut busy, None)
            .await
            .expect("attach a session to occupy");
        let busy_session = load_telegram_session().expect("the occupied session is stored");
        busy.send_message(
            "Run this shell command: Start-Sleep -Seconds 90 . Then reply slow-done.",
        )
        .await
        .expect("start the slow turn");

        // Let the server actually start the turn before competing with it.
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;

        let answer = channel
            .deliver_to_session("Reply with the single word: pong", None, None)
            .await
            .expect("delivery must recover from a busy stored session");
        assert!(
            answer.to_lowercase().contains("pong"),
            "delivery answered something else: {answer}"
        );
        let after = load_telegram_session().expect("the new session is stored");
        assert_ne!(
            after, busy_session,
            "recovery must move the chat to a fresh session"
        );
        println!("BUSY RECOVERY OK: {busy_session} -> {after}, answer={answer}");
    }
}
