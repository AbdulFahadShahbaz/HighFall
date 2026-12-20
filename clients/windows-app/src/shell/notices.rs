//! What the app says when something goes wrong or changes (F23): a short
//! line for the overlay label, toast title or tray balloon, and the full text
//! for the command box's answer card. A port of
//! `app/Sources/FreefallCore/CompanionNotice.swift`, plus the Windows error
//! codes that open the model offer card. Pure.

/// The overlay label's limit, in characters.
pub const LIMIT: usize = 40;

/// One notice in two sizes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    /// At most [`LIMIT`] characters, plain words, never cut mid-word.
    pub short: String,
    /// Everything we know, for the answer card.
    pub full: String,
}

impl Notice {
    pub fn new(short: &str, full: &str) -> Self {
        Notice {
            short: fit(short, LIMIT),
            full: full.to_string(),
        }
    }

    /// Whether the card has more to say than the label.
    pub fn has_more(&self) -> bool {
        self.full != self.short
    }
}

/// `text` on one line within `limit` characters: whole words, then "…".
pub fn fit(text: &str, limit: usize) -> String {
    let one = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= limit {
        return one;
    }
    let mut out = String::new();
    for word in one.split(' ') {
        let next = if out.is_empty() {
            word.to_string()
        } else {
            format!("{out} {word}")
        };
        if next.chars().count() > limit.saturating_sub(1) {
            break;
        }
        out = next;
    }
    if out.is_empty() {
        out = one.chars().take(limit.saturating_sub(1)).collect();
    }
    while out.ends_with([',', ';', ':', '-']) {
        out.pop();
    }
    out.push('…');
    out
}

const KEY_STEP: &str = "Re-enter the key in Settings > Models.";
const QUOTA_STEP: &str = "Wait a minute or pick another model.";
const SLOW_STEP: &str = "Try again, or pick a faster model.";
const NETWORK_STEP: &str = "Check your connection or proxy, then try again.";

/// Codes with their own plain summary (CompanionNotice.error).
const NAMED: &[(&str, &str)] = &[
    ("timeout", "Took too long, so I stopped"),
    ("stuck", "Stuck on the same step, so I stopped"),
    ("max_turns", "Ran out of steps before finishing"),
    ("unverified", "Done, but I could not confirm it"),
    ("instant", "That command did not run"),
    ("insert", "Insert did not run"),
    ("agent_acting", "Another agent is acting"),
    ("acting_lock", "Cannot create the acting lock"),
    ("audio", "I could not hear that"),
    ("audio_busy", "I could not hear that"),
    ("audio_empty", "I could not hear that"),
    ("capture_start", "Screen capture stopped"),
    // Windows additions (F23): the model offer card opens for these two.
    ("missing_key", "The model needs a key"),
    ("dry_run_only", "This model only plans (dry run)"),
    ("bad_event", "Insert did not run"),
    // The brain's planner cannot start (the ChatGPT plan not signed in, no
    // Codex CLI): the card and the box keep the brain's own words.
    ("provider", "The model is not ready"),
];

fn model_problem(lower: &str) -> Option<(&'static str, &'static str)> {
    if lower.contains("401") || lower.contains("403") || lower.contains("api key") || lower.contains("unauthorized") {
        Some(("The model refused the key", KEY_STEP))
    } else if lower.contains("429") || lower.contains("quota") || lower.contains("rate limit") {
        Some(("The model is busy or out of quota", QUOTA_STEP))
    } else if lower.contains("timed out") || lower.contains("took longer") || lower.contains("timeout") {
        Some(("The model took too long", SLOW_STEP))
    } else if lower.contains("connect") || lower.contains("network") || lower.contains("offline") {
        Some(("Could not reach the model", NETWORK_STEP))
    } else {
        None
    }
}

fn with_next_step(full: &str, code: &str) -> String {
    if NAMED.iter().any(|(c, _)| *c == code) {
        return full.to_string();
    }
    let Some((_, step)) = model_problem(&full.to_lowercase()) else {
        return full.to_string();
    };
    let known = [
        KEY_STEP,
        QUOTA_STEP,
        SLOW_STEP,
        NETWORK_STEP,
        "Re-enter the key",
        "Wait a minute",
        "Try again in a minute",
        "Check your connection",
    ];
    if known.iter().any(|k| full.contains(k)) {
        return full.to_string();
    }
    format!("{full}{}{step}", if full.ends_with('.') { " " } else { ". " })
}

/// A plain notice for a brain `error` event. Short messages pass as they
/// are; long ones get a summary by code, and the card keeps the message.
pub fn error(code: &str, message: &str) -> Notice {
    let msg = message.trim();
    if !msg.is_empty() && msg.chars().count() <= LIMIT {
        return Notice::new(msg, &with_next_step(msg, code));
    }
    let short = NAMED
        .iter()
        .find(|(c, _)| *c == code)
        .map(|(_, s)| *s)
        .or_else(|| model_problem(&msg.to_lowercase()).map(|(s, _)| s))
        .unwrap_or("That did not work");
    Notice::new(short, &with_next_step(if msg.is_empty() { short } else { msg }, code))
}

/// The short line for an error code, or None for codes the app shows
/// elsewhere (the speech fallback is handled by voice, silently).
pub fn notice_for_error(code: &str, message: &str) -> Option<String> {
    if code == "speech_fallback" {
        return None;
    }
    Some(error(code, message).short)
}

/// Error codes that open the model offer card (F23).
pub fn opens_offer(code: &str) -> bool {
    matches!(code, "missing_key" | "dry_run_only")
}

/// Error codes after which the mode may be why nothing happened (a
/// refusal or a task that could not get there): in Background the card
/// offers Drive (the Start menu, Windows keys and other apps need it).
pub fn mode_may_be_why(code: &str) -> bool {
    matches!(
        code,
        "no_target_app" | "off_target_app" | "background_focus" | "bad_command" | "instant" | "stuck" | "max_turns"
    )
}

/// Error codes that end an Insert (the answer card says it did not run).
pub fn ends_insert(code: &str) -> bool {
    matches!(code, "insert" | "bad_event")
}

/// Lost the connection; the host is trying again by itself.
pub fn reconnecting(reason: &str, attempt: u32) -> Notice {
    let why = reason.trim();
    let why = if why.is_empty() {
        String::new()
    } else {
        format!(" ({why})")
    };
    Notice::new(
        "Lost the brain. Reconnecting",
        &format!(
            "Freefall lost its connection to the brain{why}. It is reconnecting by itself (try {attempt}). Nothing runs until it is back."
        ),
    )
}

/// Back after a lost connection.
pub fn reconnected() -> Notice {
    Notice::new(
        "Back online",
        "Freefall is connected to the brain again. A task that was running when the connection dropped was stopped; ask again to run it.",
    )
}

/// The user took over in the middle of a step.
pub fn took_over() -> Notice {
    Notice::new(
        "Paused, you took over",
        "Paused, you took over. Freefall stopped acting when you used the mouse or keyboard; ask again to go on.",
    )
}

/// The user stopped the task (Stop, Esc twice or the shortcut).
pub fn stopped() -> Notice {
    Notice::new("Stopped", "Stopped. Nothing else runs until you ask again.")
}

/// Live refused because the voice stays on this PC.
pub fn live_refused(voice_local: bool) -> Notice {
    if voice_local {
        Notice::new(
            "Voice stays on this PC: Live is off",
            "To use Live, turn off Voice stays on this PC in Settings > Voice. Live streams your voice to its model.",
        )
    } else {
        Notice::new(
            "The brain keeps voice local: Live is off",
            "To use Live, start the brain with a cloud --stt, or set stt in ~/.config/freefall/config.toml. If you just changed Settings > Voice, try again in a moment.",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_keeps_whole_words_within_the_limit() {
        assert_eq!(fit("short  text\nhere", 40), "short text here");
        let long = "The model refused the key because it was not valid anymore today";
        let f = fit(long, 40);
        assert!(f.chars().count() <= 40, "{f}");
        assert!(f.ends_with('…'));
        assert_eq!(f, "The model refused the key because it…");
        let one = "a".repeat(60);
        assert_eq!(fit(&one, 10).chars().count(), 10);
        assert_eq!(
            fit("one, two, three, four, five, six, seven, eight", 20),
            "one, two, three…"
        );
    }

    #[test]
    fn short_messages_pass_and_long_ones_are_summarised_by_code() {
        let n = error("audio", "No speech heard");
        assert_eq!(n.short, "No speech heard");
        assert!(!n.has_more());
        let long = "The microphone returned no audio frames for this request, check the device";
        let n = error("audio_empty", long);
        assert_eq!(n.short, "I could not hear that");
        assert_eq!(n.full, long);
        let n = error(
            "other",
            "HTTP 401 Unauthorized: the provider refused the API key you saved earlier",
        );
        assert_eq!(n.short, "The model refused the key");
        assert!(n.full.ends_with(KEY_STEP), "{}", n.full);
        let n = error(
            "other",
            "something odd happened in a way that is long enough to summarise",
        );
        assert_eq!(n.short, "That did not work");
        let n = error("x", "");
        assert_eq!(n.short, "That did not work");
        assert_eq!(n.full, "That did not work");
    }

    #[test]
    fn the_next_step_is_not_repeated() {
        let msg = "Rate limit reached for the model. Wait a minute or pick another model.";
        assert_eq!(error("other", msg).full, msg);
    }

    #[test]
    fn the_error_table() {
        let table: &[(&str, &str, Option<&str>)] = &[
            (
                "missing_key",
                "No key saved for OpenAI. Add one in Settings > Models now.",
                Some("The model needs a key"),
            ),
            (
                "dry_run_only",
                "a scripted model plans in dry-run only, so nothing is clicked",
                Some("This model only plans (dry run)"),
            ),
            (
                "audio",
                "No key for OpenAI speech. See Settings.",
                Some("No key for OpenAI speech. See Settings."),
            ),
            (
                "audio_busy",
                "The microphone is already in use by another request right now",
                Some("I could not hear that"),
            ),
            (
                "insert",
                "There is no focused text field to type the answer into here",
                Some("Insert did not run"),
            ),
            (
                "bad_event",
                "answer.insert arrived without a session to type it into anywhere",
                Some("Insert did not run"),
            ),
            ("speech_fallback", "x", None),
        ];
        for (code, msg, want) in table {
            assert_eq!(notice_for_error(code, msg).as_deref(), *want, "{code}");
        }
        assert!(opens_offer("missing_key") && opens_offer("dry_run_only") && !opens_offer("audio"));
        assert!(mode_may_be_why("no_target_app") && mode_may_be_why("stuck") && !mode_may_be_why("audio"));
        let long = "The ChatGPT plan is not ready: the Codex CLI is not signed in. Run `codex login` in a terminal.";
        let n = error("provider", long);
        assert_eq!(n.short, "The model is not ready");
        assert_eq!(n.full, long, "the card keeps the brain's words");
        assert!(ends_insert("insert") && ends_insert("bad_event") && !ends_insert("audio"));
    }

    #[test]
    fn connection_notices() {
        let n = reconnecting("connection refused", 2);
        assert_eq!(n.short, "Lost the brain. Reconnecting");
        assert!(n.full.contains("(connection refused)") && n.full.contains("try 2"));
        assert!(!reconnecting(" ", 1).full.contains("()"));
        assert_eq!(reconnected().short, "Back online");
        assert_eq!(took_over().short, "Paused, you took over");
        assert!(live_refused(true).short.chars().count() <= LIMIT);
        assert!(live_refused(false).short.chars().count() <= LIMIT);
    }
}
