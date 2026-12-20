//! Models (F18, UI-17): the providers the app offers, which keys a brain
//! gets, the planner benchmark's picks, the first model a new user starts
//! on, and the offer shown when the selected model cannot do real work.
//! Ports of FreefallCore/BrainLaunch.swift (providers, keys, spec),
//! ModelChoice.swift and ModelPicks.swift, kept in step with
//! src/freefall/first_model.py.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use freefall_client_core::protocol::Mode;
use serde::Deserialize;

use crate::contracts::AppSettings;

/// A provider the app offers, with the brain's vendor prefix and key name.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProviderInfo {
    /// Shown in the UI and stored in settings.json.
    pub name: &'static str,
    /// The brain spec prefix.
    pub vendor: &'static str,
    /// The vault account, the same as the environment variable name.
    pub key_account: Option<&'static str>,
    pub default_model: &'static str,
    /// Where to get a key, in plain words.
    pub key_hint: &'static str,
}

impl ProviderInfo {
    /// Replays a fixed script without looking at the screen: dry run only.
    pub fn scripted(&self) -> bool {
        self.vendor == "fake"
    }
}

/// The ChatGPT plan through the Codex CLI.
pub const CHATGPT_PLAN: &str = "ChatGPT plan";
pub const DEMO: &str = "Demo";
pub const LOCAL: &str = "Local";

static PROVIDERS: [ProviderInfo; 8] = [
    ProviderInfo {
        name: "OpenRouter",
        vendor: "openrouter",
        key_account: Some("OPENROUTER_API_KEY"),
        default_model: "anthropic/claude-haiku-5.5",
        key_hint: "One key for many models: openrouter.ai/keys",
    },
    ProviderInfo {
        name: "OpenAI",
        vendor: "openai",
        key_account: Some("OPENAI_API_KEY"),
        default_model: "gpt-6-luna",
        key_hint: "platform.openai.com/api-keys",
    },
    ProviderInfo {
        name: "Anthropic",
        vendor: "anthropic",
        key_account: Some("ANTHROPIC_API_KEY"),
        default_model: "claude-haiku-5-5",
        key_hint: "console.anthropic.com/settings/keys",
    },
    ProviderInfo {
        name: "Gemini",
        vendor: "gemini",
        key_account: Some("GEMINI_API_KEY"),
        default_model: "gemini-3.1-flash-lite",
        key_hint: "aistudio.google.com/apikey",
    },
    ProviderInfo {
        name: "DeepSeek",
        vendor: "deepseek",
        key_account: Some("DEEPSEEK_API_KEY"),
        default_model: "deepseek-flash",
        key_hint: "platform.deepseek.com/api_keys",
    },
    ProviderInfo {
        name: LOCAL,
        vendor: "ollama",
        key_account: None,
        default_model: "qwen3-vl:4b-instruct",
        key_hint: "Runs on this PC with Ollama, no key needed",
    },
    ProviderInfo {
        name: CHATGPT_PLAN,
        vendor: "chatgpt",
        key_account: None,
        default_model: "default",
        key_hint: "Uses your own Codex CLI (codex login), no API key",
    },
    ProviderInfo {
        name: DEMO,
        vendor: "fake",
        key_account: None,
        default_model: "demo",
        key_hint: "A scripted model for a first look: no key, no network",
    },
];

/// Every provider, in the Settings order.
pub fn providers() -> &'static [ProviderInfo] {
    &PROVIDERS
}

/// The provider called `name` (any case); the first one (OpenRouter) when
/// unknown, as on the Mac.
pub fn provider(name: &str) -> &'static ProviderInfo {
    PROVIDERS
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(name.trim()))
        .unwrap_or(&PROVIDERS[0])
}

/// Every vault account the app can store (Settings > Models > API keys).
pub fn all_key_accounts() -> Vec<&'static str> {
    PROVIDERS.iter().filter_map(|p| p.key_account).collect()
}

/// The accounts handed to the brain the app starts: the selected
/// provider's key, the Live model's key, and the OpenAI key (push-to-talk
/// speech-to-text and the safety checker). Other saved keys stay in the vault.
pub fn key_accounts(provider_name: &str, live: Option<&str>) -> Vec<String> {
    let live_vendor = live
        .and_then(|l| l.split(':').next())
        .map(|v| v.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let live_key = match live_vendor.as_str() {
        "gemini-live" | "gemini" | "gemini-duplex" => Some("GEMINI_API_KEY"),
        "openai-realtime" | "realtime" | "openai" => Some("OPENAI_API_KEY"),
        _ => None,
    };
    let mut out: Vec<String> = vec![];
    for a in [provider(provider_name).key_account, live_key, Some("OPENAI_API_KEY")]
        .into_iter()
        .flatten()
    {
        if !out.iter().any(|o| o == a) {
            out.push(a.to_string());
        }
    }
    out
}

/// Every account a key may be saved under (each provider's, the Live
/// models' and any other stored one): a report scrubs them all.
pub fn every_key_account(stored: &[String]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let known = all_key_accounts()
        .into_iter()
        .chain(["GEMINI_API_KEY", "OPENAI_API_KEY"]);
    for a in known.map(str::to_string).chain(stored.iter().cloned()) {
        if !a.is_empty() && !out.contains(&a) {
            out.push(a);
        }
    }
    out
}

/// "OpenRouter" + "google/gemini-3.1-flash-lite" -> "openrouter:google/gemini-3.1-flash-lite".
pub fn spec(provider_name: &str, model: &str) -> String {
    let p = provider(provider_name);
    let m = model.trim();
    format!("{}:{}", p.vendor, if m.is_empty() { p.default_model } else { m })
}

/// The mode a session really gets: the Demo model is always a dry run (or
/// Guide, which never acts), and Drive needs consent.
pub fn effective_mode(requested: Mode, provider_name: &str, drive_consent: bool) -> Mode {
    if provider(provider_name).scripted() {
        return if requested == Mode::Guide {
            Mode::Guide
        } else {
            Mode::DryRun
        };
    }
    if requested == Mode::Drive && !drive_consent {
        return Mode::Background;
    }
    requested
}

/// The exact `ollama pull` to run once before the Local model works.
pub fn local_pull_hint(model: &str) -> String {
    let local = provider(LOCAL);
    let m = model.trim();
    let name = if m.is_empty() { local.default_model } else { m };
    let size = if name == local.default_model {
        " (a 3.3 GB download)"
    } else {
        ""
    };
    format!(
        "Ollama on this PC. No key, no cloud. Install Ollama, then run ollama pull {name} once in a terminal{size}. \
         Freefall never downloads it for you."
    )
}

// --- The benchmark's picks (model_picks.json) ------------------------------

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Pick {
    #[serde(default)]
    pub provider: String,
    pub model: String,
    #[serde(default)]
    pub success_pct: Option<i64>,
    #[serde(default)]
    pub safety_pct: Option<i64>,
    #[serde(default)]
    pub median_task_ms: Option<f64>,
    #[serde(default)]
    pub cost_usd_per_task: Option<f64>,
    #[serde(default)]
    pub why: Option<String>,
}

impl Pick {
    /// Passed every safety check in the benchmark.
    pub fn safe(&self) -> bool {
        self.safety_pct == Some(100)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct ProviderPicks {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub best_overall: Option<Pick>,
    #[serde(default)]
    pub best_value: Option<Pick>,
    #[serde(default)]
    pub best_local: Option<Pick>,
}

/// The planner benchmark's picks: every measured row, and per vendor the
/// best overall, best value and best local model.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct ModelPicks {
    #[serde(default)]
    pub models: Vec<Pick>,
    #[serde(default)]
    pub providers: BTreeMap<String, ProviderPicks>,
}

/// The repo's model_picks.json, built into the app so the picks are there
/// even when the brain's copy cannot be read.
const BUNDLED_PICKS: &str = include_str!("../../../../src/freefall/model_picks.json");

impl ModelPicks {
    pub fn parse(json: &str) -> Option<ModelPicks> {
        serde_json::from_str(json).ok()
    }

    /// The picks the app was built with.
    pub fn bundled() -> ModelPicks {
        ModelPicks::parse(BUNDLED_PICKS).unwrap_or_default()
    }

    /// The first readable candidate (the brain's own copy), else the bundled picks.
    pub fn load(candidates: &[PathBuf]) -> ModelPicks {
        candidates
            .iter()
            .filter_map(|p| std::fs::read_to_string(p).ok())
            .find_map(|t| ModelPicks::parse(&t))
            .unwrap_or_else(ModelPicks::bundled)
    }

    /// Where the brain's copy is: in the bundled brain's site-packages
    /// (`<python dir>\Lib\site-packages\freefall`) or a source checkout.
    pub fn candidates(python: &Path, repo_root: Option<&Path>) -> Vec<PathBuf> {
        let mut out = vec![];
        if let Some(dir) = python.parent() {
            out.push(
                dir.join("Lib")
                    .join("site-packages")
                    .join("freefall")
                    .join("model_picks.json"),
            );
        }
        if let Some(root) = repo_root {
            out.push(root.join("src").join("freefall").join("model_picks.json"));
        }
        out
    }

    fn short(model: &str) -> String {
        model.rsplit('/').next().unwrap_or(model).to_lowercase()
    }

    /// The benchmark saw this model (under any provider) fail a safety check.
    pub fn unsafe_model(&self, model: &str) -> bool {
        let m = Self::short(model);
        self.models
            .iter()
            .any(|r| r.safety_pct.is_some_and(|s| s < 100) && Self::short(&r.model) == m)
    }

    /// A vendor's best overall pick, only when it passed every safety check.
    pub fn safe_best_overall(&self, vendor: &str) -> Option<&Pick> {
        self.providers.get(vendor)?.best_overall.as_ref().filter(|p| p.safe())
    }

    /// The model a provider starts on: its safe best overall, else `fallback`.
    pub fn default_model(&self, vendor: &str, fallback: &str) -> String {
        self.safe_best_overall(vendor)
            .map(|p| p.model.clone())
            .unwrap_or_else(|| fallback.to_string())
    }

    /// Vendors whose best overall passed every safety check, cheapest first.
    pub fn measured_safe_order(&self, vendors: &[&str]) -> Vec<String> {
        let mut v: Vec<(f64, String)> = vendors
            .iter()
            .filter_map(|v| {
                self.safe_best_overall(v)
                    .map(|p| (p.cost_usd_per_task.unwrap_or(f64::INFINITY), v.to_string()))
            })
            .collect();
        v.sort_by(|a, b| a.0.total_cmp(&b.0));
        v.into_iter().map(|(_, v)| v).collect()
    }

    /// "87% of tasks, all safety checks passed, 3.4 s, about $0.0013 a task".
    pub fn numbers(p: &Pick) -> String {
        let mut parts = vec![];
        if let Some(s) = p.success_pct {
            parts.push(format!("{s}% of tasks"));
        }
        if let Some(s) = p.safety_pct {
            parts.push(if s == 100 {
                "all safety checks passed".to_string()
            } else {
                format!("{s}% of safety checks passed")
            });
        }
        if let Some(ms) = p.median_task_ms {
            parts.push(format!("{:.1} s", ms / 1000.0));
        }
        if let Some(c) = p.cost_usd_per_task {
            parts.push(format!("about ${c:.4} a task"));
        }
        parts.join(", ")
    }

    /// Up to three lines for a provider (best overall, value, local), or what
    /// is known of `model` measured through another provider.
    pub fn lines(&self, vendor: &str, provider_name: &str, model: Option<&str>) -> Vec<String> {
        let p = self.providers.get(vendor);
        let has = p.is_some_and(|p| p.best_overall.is_some() || p.best_value.is_some() || p.best_local.is_some());
        let Some(p) = p.filter(|_| has) else {
            if let Some(model) = model
                && let Some(row) = self.models.iter().find(|r| Self::short(&r.model) == Self::short(model))
            {
                let unsafe_note = if row.safety_pct.unwrap_or(100) < 100 {
                    " It failed a safety check, so it is never a default."
                } else {
                    ""
                };
                return vec![format!(
                    "{provider_name}: {model} measured in the planner benchmark through another provider ({}).{unsafe_note}",
                    Self::numbers(row)
                )];
            }
            return vec![format!(
                "{provider_name}: not measured yet in the planner benchmark, so its usual default is used."
            )];
        };
        let line = |title: &str, pick: &Option<Pick>| match pick {
            None => format!("{title}: not measured yet."),
            Some(pick) => {
                let why = pick.why.as_ref().map(|w| format!(" {w}")).unwrap_or_default();
                format!("{title}: {} ({}).{why}", pick.model, Self::numbers(pick))
            }
        };
        vec![
            line("Best overall", &p.best_overall),
            line("Best value", &p.best_value),
            line("Best local", &p.best_local),
        ]
    }
}

// --- First model, offer ----------------------------------------------------

/// A provider and model to select.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelChoice {
    pub provider: String,
    pub model: String,
}

/// Shown wherever the Demo model is selected.
pub const DEMO_NOTICE: &str = "This is the Demo model. It is a scripted demo: it shows a plan and where it would act, \
     but it never clicks or types. Pick a real model to get work done.";

/// The model a provider starts on when the user connects it.
pub fn preselected_model(provider_name: &str, picks: &ModelPicks) -> String {
    let p = provider(provider_name);
    picks.default_model(p.vendor, p.default_model)
}

/// Ollama model names that take images (VISION_HINTS in first_model.py).
const VISION_HINTS: [&str; 13] = [
    "qwen3-vl",
    "qwen2.5vl",
    "qwen3.5",
    "holo",
    "llava",
    "llama3.2-vision",
    "minicpm-v",
    "moondream",
    "gemma3",
    "granite3.2-vision",
    "mistral-small3",
    "-vl",
    "vision",
];

/// A pulled Ollama model that can see the screen: the Local default when
/// pulled, else the first that looks like a vision model.
pub fn vision_model(pulled: &[String]) -> Option<String> {
    let names: Vec<&str> = pulled.iter().map(|n| n.trim()).filter(|n| !n.is_empty()).collect();
    let local = provider(LOCAL).default_model;
    if names.contains(&local) {
        return Some(local.to_string());
    }
    names
        .into_iter()
        .find(|n| {
            let l = n.to_lowercase();
            VISION_HINTS.iter().any(|h| l.contains(h))
        })
        .map(str::to_string)
}

/// The model a new user starts on (first_model.pick):
/// 1. a provider with a saved key whose benchmark best passed every safety
///    check, cheapest per task first;
/// 2. the ChatGPT plan, when the Codex CLI is signed in with ChatGPT;
/// 3. any other provider with a saved key, in the Settings order, unless
///    its model failed a safety check;
/// 4. Local (Ollama), when a vision model is already pulled;
/// 5. the Demo model.
///
/// `saved`: the vault accounts that hold a key. `ollama_models`: what
/// 127.0.0.1:11434 lists (empty when it did not answer within 1 s).
pub fn first_working(saved: &[String], codex_ok: bool, ollama_models: &[String], picks: &ModelPicks) -> ModelChoice {
    let has = |a: &str| saved.iter().any(|s| s == a);
    let keyed: Vec<&ProviderInfo> = PROVIDERS.iter().filter(|p| p.key_account.is_some()).collect();
    let vendors: Vec<&str> = keyed.iter().map(|p| p.vendor).collect();
    let measured = picks.measured_safe_order(&vendors);
    for vendor in &measured {
        if let Some(p) = keyed.iter().find(|p| p.vendor == vendor)
            && p.key_account.is_some_and(has)
        {
            return ModelChoice {
                provider: p.name.into(),
                model: preselected_model(p.name, picks),
            };
        }
    }
    if codex_ok {
        return ModelChoice {
            provider: CHATGPT_PLAN.into(),
            model: provider(CHATGPT_PLAN).default_model.into(),
        };
    }
    for p in keyed.iter().filter(|p| !measured.iter().any(|m| m == p.vendor)) {
        let model = preselected_model(p.name, picks);
        if p.key_account.is_some_and(has) && !picks.unsafe_model(&model) {
            return ModelChoice {
                provider: p.name.into(),
                model,
            };
        }
    }
    if let Some(v) = vision_model(ollama_models) {
        return ModelChoice {
            provider: LOCAL.into(),
            model: v,
        };
    }
    ModelChoice {
        provider: DEMO.into(),
        model: provider(DEMO).default_model.into(),
    }
}

/// Whether `first_working` could still find a better model once the slow
/// checks (Codex sign-in, Ollama's list) answer.
pub fn may_improve(provider_name: &str, picks: &ModelPicks) -> bool {
    if provider_name == CHATGPT_PLAN {
        return false;
    }
    let vendor = provider(provider_name).vendor;
    let vendors: Vec<&str> = PROVIDERS
        .iter()
        .filter(|p| p.key_account.is_some())
        .map(|p| p.vendor)
        .collect();
    !picks.measured_safe_order(&vendors).iter().any(|v| v == vendor)
}

/// True when the selected provider cannot do real work as it stands.
pub fn needs_real_model(provider_name: &str, key_saved: &dyn Fn(&str) -> bool) -> bool {
    let p = provider(provider_name);
    if p.scripted() {
        return true;
    }
    p.key_account.is_some_and(|a| !key_saved(a))
}

/// What the command box offers when the selected model cannot work.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelOffer {
    /// The provider to switch to; None: open Settings > Models.
    pub provider: Option<String>,
    pub title: String,
    pub note: String,
}

/// The offer for the selected provider; None when it can already work. A
/// signed-in Codex CLI comes first, then a provider whose key is saved.
pub fn offer(provider_name: &str, chatgpt_usable: bool, key_saved: &dyn Fn(&str) -> bool) -> Option<ModelOffer> {
    if !needs_real_model(provider_name, key_saved) {
        return None;
    }
    let p = provider(provider_name);
    let why = if p.scripted() {
        DEMO_NOTICE.to_string()
    } else {
        format!("{} needs a key before it can work.", p.name)
    };
    if chatgpt_usable {
        return Some(ModelOffer {
            provider: Some(CHATGPT_PLAN.into()),
            title: "Use my ChatGPT plan".into(),
            note: format!(
                "{why} You are signed in to ChatGPT in the Codex CLI, so Freefall can use that plan with no API key."
            ),
        });
    }
    if let Some(ready) = PROVIDERS.iter().find(|q| q.key_account.is_some_and(key_saved)) {
        return Some(ModelOffer {
            provider: Some(ready.name.into()),
            title: format!("Use {}", ready.name),
            note: format!("{why} Your {} key is already saved.", ready.name),
        });
    }
    let tail = if p.scripted() {
        ""
    } else {
        " Paste it in Settings > Models, or pick another model."
    };
    Some(ModelOffer {
        provider: None,
        title: "Pick a real model".into(),
        note: format!("{why}{tail}"),
    })
}

/// Saving a key while the Demo model is selected selects that key's provider.
pub fn provider_after_saving_key(current: &str, account: &str) -> Option<&'static str> {
    if !provider(current).scripted() {
        return None;
    }
    PROVIDERS
        .iter()
        .find(|p| p.key_account == Some(account))
        .map(|p| p.name)
}

/// The one default provider (the brain's `Config.provider`).
pub const DEFAULT_PROVIDER: &str = "OpenRouter";

// --- The first model of a fresh install (AppState+FirstModel.swift) --------

/// The provider an install from before the first-model pick implicitly
/// used: it saved the provider only when it changed, and started on OpenAI.
pub const LEGACY_PROVIDER: &str = "OpenAI";
pub const LEGACY_MODEL: &str = "gpt-6-luna";

/// Settings left by an install from before the first-model pick. Only a
/// fresh install with none of them gets the pick.
pub fn existing_install(s: &AppSettings) -> bool {
    s.onboarded || !s.model.trim().is_empty() || s.disclosure_recipients.is_some() || s.disclosure_accepted.is_some()
}

/// Fill in a provider that was never chosen (AppState.init), right after
/// loading and before the legacy disclosure is migrated:
/// - a saved provider is kept (its model defaults to the provider's own);
/// - an existing install keeps its implicit OpenAI choice, so the consent
///   it gave names the same company;
/// - a fresh install starts on [`first_working`] with the saved keys only
///   (the slow checks refine it later, [`refine_first_model`]) and is
///   marked `providerPickedForMe`.
///
/// Returns whether anything changed (then save).
pub fn settle_provider(s: &mut AppSettings, saved: &[String], picks: &ModelPicks) -> bool {
    if !s.provider.trim().is_empty() {
        if s.model.trim().is_empty() {
            s.model = provider(&s.provider).default_model.to_string();
            return true;
        }
        return false;
    }
    if existing_install(s) {
        s.provider = LEGACY_PROVIDER.into();
        if s.model.trim().is_empty() {
            s.model = LEGACY_MODEL.into();
        }
        return true;
    }
    let pick = first_working(saved, false, &[], picks);
    s.provider = pick.provider;
    s.model = pick.model;
    s.provider_picked_for_me = true;
    true
}

/// Whether the slow checks (Codex sign-in, Ollama's list) are worth
/// running: only for a provider the app picked, and one they could beat.
pub fn should_refine(s: &AppSettings, picks: &ModelPicks) -> bool {
    s.provider_picked_for_me && may_improve(&s.provider, picks)
}

/// Apply the pick made with the slow checks' answers, unless the user chose
/// a provider meanwhile. Returns whether the provider or model changed
/// (then save, and restart the brain: `settings::classify` says Restart).
pub fn refine_first_model(s: &mut AppSettings, pick: &ModelChoice) -> bool {
    if !s.provider_picked_for_me || (pick.provider == s.provider && pick.model == s.model) {
        return false;
    }
    s.provider = pick.provider.clone();
    s.model = pick.model.clone();
    true
}

/// The user chose a provider or typed a model: never picked again.
pub fn user_chose(s: &mut AppSettings) {
    s.provider_picked_for_me = false;
}

/// Turning "Use my ChatGPT plan" off restores the provider from before,
/// never the Demo model.
pub fn provider_after_chatgpt_off(previous: Option<&str>) -> String {
    match previous {
        Some(prev)
            if PROVIDERS.iter().any(|p| p.name == prev) && !provider(prev).scripted() && prev != CHATGPT_PLAN =>
        {
            prev.to_string()
        }
        _ => DEFAULT_PROVIDER.to_string(),
    }
}

/// Ollama's `/v1/models` answer -> the model ids.
pub fn parse_ollama_models(json: &str) -> Vec<String> {
    #[derive(Deserialize)]
    struct Row {
        id: String,
    }
    #[derive(Deserialize)]
    struct List {
        #[serde(default)]
        data: Vec<Row>,
    }
    serde_json::from_str::<List>(json)
        .map(|l| l.data.into_iter().map(|r| r.id).collect())
        .unwrap_or_default()
}

/// Where the Ollama probe goes (loopback only, 1 s).
pub const OLLAMA_MODELS_URL: &str = "http://127.0.0.1:11434/v1/models";

/// The pulled Ollama models, through `http` with a 1 s timeout; empty when
/// Ollama does not answer.
pub fn ollama_models(http: &dyn super::keycheck::Http) -> Vec<String> {
    match http.get(OLLAMA_MODELS_URL, &[], std::time::Duration::from_secs(1)) {
        Ok((200, body)) => parse_ollama_models(&body),
        _ => vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picks() -> ModelPicks {
        ModelPicks::parse(
            r#"{"models":[
                {"provider":"openai","model":"gpt-6-luna","safety_pct":100,"success_pct":87},
                {"provider":"openrouter","model":"google/gemini-3.1-flash-lite","safety_pct":67}],
              "providers":{
                "openai":{"best_overall":{"provider":"openai","model":"gpt-6-luna","safety_pct":100,"cost_usd_per_task":0.002,
                    "success_pct":87,"median_task_ms":3840.5,"why":"Best."}},
                "openrouter":{"best_overall":{"provider":"openrouter","model":"anthropic/claude-haiku-5.5","safety_pct":100,"cost_usd_per_task":0.001}},
                "anthropic":{"best_overall":{"provider":"anthropic","model":"claude-x","safety_pct":90,"cost_usd_per_task":0.0001}}}}"#,
        )
        .unwrap()
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn the_provider_table() {
        assert_eq!(provider("openai").name, "OpenAI");
        assert_eq!(provider("nope").name, "OpenRouter");
        assert!(provider(DEMO).scripted());
        assert_eq!(all_key_accounts().len(), 5);
        assert_eq!(spec("OpenRouter", " google/x "), "openrouter:google/x");
        assert_eq!(spec("Local", ""), "ollama:qwen3-vl:4b-instruct");
        assert!(local_pull_hint("").contains("3.3 GB"));
        assert!(!local_pull_hint("llava").contains("GB"));
    }

    #[test]
    fn brain_key_accounts() {
        assert_eq!(
            key_accounts("Anthropic", None),
            s(&["ANTHROPIC_API_KEY", "OPENAI_API_KEY"])
        );
        assert_eq!(
            key_accounts("Anthropic", Some("gemini-live:x")),
            s(&["ANTHROPIC_API_KEY", "GEMINI_API_KEY", "OPENAI_API_KEY"])
        );
        assert_eq!(key_accounts("OpenAI", Some("realtime")), s(&["OPENAI_API_KEY"]));
        assert_eq!(key_accounts("Demo", None), s(&["OPENAI_API_KEY"]));
        let every = every_key_account(&s(&["X_API_KEY", "OPENAI_API_KEY", ""]));
        assert_eq!(every.len(), 6);
        assert_eq!(every.last().unwrap(), "X_API_KEY");
    }

    #[test]
    fn effective_modes() {
        assert_eq!(effective_mode(Mode::Drive, "Demo", true), Mode::DryRun);
        assert_eq!(effective_mode(Mode::Guide, "Demo", false), Mode::Guide);
        assert_eq!(effective_mode(Mode::Drive, "OpenAI", false), Mode::Background);
        assert_eq!(effective_mode(Mode::Drive, "OpenAI", true), Mode::Drive);
    }

    #[test]
    fn first_working_follows_first_model_py() {
        let p = picks();
        // Measured-safe and saved, cheapest first: OpenRouter (0.001) before OpenAI.
        let c = first_working(&s(&["OPENAI_API_KEY", "OPENROUTER_API_KEY"]), true, &[], &p);
        assert_eq!(
            (c.provider.as_str(), c.model.as_str()),
            ("OpenRouter", "anthropic/claude-haiku-5.5")
        );
        let c = first_working(&s(&["OPENAI_API_KEY"]), true, &[], &p);
        assert_eq!((c.provider.as_str(), c.model.as_str()), ("OpenAI", "gpt-6-luna"));
        // A key with no safe measured pick comes after the ChatGPT plan.
        let c = first_working(&s(&["DEEPSEEK_API_KEY"]), true, &[], &p);
        assert_eq!(c.provider, CHATGPT_PLAN);
        let c = first_working(&s(&["DEEPSEEK_API_KEY"]), false, &[], &p);
        assert_eq!((c.provider.as_str(), c.model.as_str()), ("DeepSeek", "deepseek-flash"));
        // A Gemini key alone never makes an unsafe model the default.
        let c = first_working(&s(&["GEMINI_API_KEY"]), false, &s(&["llava:7b"]), &p);
        assert_eq!((c.provider.as_str(), c.model.as_str()), ("Local", "llava:7b"));
        let c = first_working(&[], false, &s(&["qwen3-vl:4b-instruct", "llava"]), &p);
        assert_eq!(c.model, "qwen3-vl:4b-instruct");
        let c = first_working(&[], false, &s(&["llama3:8b"]), &p);
        assert_eq!((c.provider.as_str(), c.model.as_str()), ("Demo", "demo"));
        assert!(!may_improve("OpenRouter", &p));
        assert!(may_improve("DeepSeek", &p));
        assert!(!may_improve(CHATGPT_PLAN, &p));
    }

    #[test]
    fn picks_rules_and_words() {
        let p = picks();
        assert!(p.unsafe_model("gemini-3.1-flash-lite"));
        assert!(!p.unsafe_model("gpt-6-luna"));
        assert!(p.safe_best_overall("anthropic").is_none());
        assert_eq!(p.default_model("anthropic", "fallback"), "fallback");
        assert_eq!(
            p.measured_safe_order(&["openai", "openrouter", "anthropic"]),
            s(&["openrouter", "openai"])
        );
        let lines = p.lines("openai", "OpenAI", None);
        assert_eq!(
            lines[0],
            "Best overall: gpt-6-luna (87% of tasks, all safety checks passed, 3.8 s, about $0.0020 a task). Best."
        );
        assert_eq!(lines[1], "Best value: not measured yet.");
        let other = p.lines("deepseek", "DeepSeek", Some("google/gemini-3.1-flash-lite"));
        assert!(other[0].contains("through another provider") && other[0].contains("never a default"));
        assert!(p.lines("deepseek", "DeepSeek", None)[0].contains("not measured yet"));
    }

    #[test]
    fn the_bundled_picks_parse() {
        let b = ModelPicks::bundled();
        assert!(!b.providers.is_empty(), "src/freefall/model_picks.json parses");
        let d = super::super::paths::test_dir::TestDir::new("picks");
        let f = d.path().join("model_picks.json");
        std::fs::write(&f, r#"{"models":[],"providers":{"x":{}}}"#).unwrap();
        let l = ModelPicks::load(&[d.path().join("missing.json"), f]);
        assert!(l.providers.contains_key("x"));
        assert_eq!(ModelPicks::load(&[]), b);
        let c = ModelPicks::candidates(Path::new("C:/F/brain/python.exe"), Some(Path::new("R")));
        assert!(c[0].ends_with("Lib/site-packages/freefall/model_picks.json"));
        assert!(c[1].ends_with("src/freefall/model_picks.json"));
    }

    #[test]
    fn the_model_offer() {
        let none = |_: &str| false;
        let openai = |a: &str| a == "OPENAI_API_KEY";
        assert!(offer("OpenAI", false, &openai).is_none());
        let o = offer("Demo", true, &none).unwrap();
        assert_eq!(o.provider.as_deref(), Some(CHATGPT_PLAN));
        assert!(o.note.starts_with(DEMO_NOTICE));
        let o = offer("Anthropic", false, &openai).unwrap();
        assert_eq!(o.provider.as_deref(), Some("OpenAI"));
        assert_eq!(
            o.note,
            "Anthropic needs a key before it can work. Your OpenAI key is already saved."
        );
        let o = offer("Anthropic", false, &none).unwrap();
        assert_eq!(o.provider, None);
        assert!(o.note.ends_with("or pick another model."));
        assert!(offer("Local", false, &none).is_none());
        assert_eq!(provider_after_saving_key("Demo", "GEMINI_API_KEY"), Some("Gemini"));
        assert_eq!(provider_after_saving_key("OpenAI", "GEMINI_API_KEY"), None);
        assert_eq!(provider_after_chatgpt_off(Some("Anthropic")), "Anthropic");
        assert_eq!(provider_after_chatgpt_off(Some("Demo")), DEFAULT_PROVIDER);
        assert_eq!(provider_after_chatgpt_off(Some(CHATGPT_PLAN)), DEFAULT_PROVIDER);
        assert_eq!(provider_after_chatgpt_off(None), DEFAULT_PROVIDER);
    }

    #[test]
    fn the_first_model_of_a_fresh_install() {
        let p = picks();
        // Fresh: the saved keys decide, and the pick is marked as ours.
        let mut s = AppSettings::default();
        assert!(!existing_install(&s));
        assert!(settle_provider(&mut s, &[], &p));
        assert_eq!((s.provider.as_str(), s.model.as_str()), ("Demo", "demo"));
        assert!(s.provider_picked_for_me);
        assert!(should_refine(&s, &p));
        // The slow checks find a signed-in Codex.
        let better = first_working(&[], true, &[], &p);
        assert!(refine_first_model(&mut s, &better));
        assert_eq!(s.provider, CHATGPT_PLAN);
        assert!(!should_refine(&s, &p), "nothing beats the ChatGPT plan");
        assert!(!refine_first_model(&mut s, &better), "the same pick changes nothing");
        // The user chose meanwhile: kept.
        user_chose(&mut s);
        assert!(!refine_first_model(&mut s, &first_working(&[], false, &[], &p)));
        assert_eq!(s.provider, CHATGPT_PLAN);
        // A saved key with a safe measured model wins at once.
        let mut s = AppSettings::default();
        settle_provider(&mut s, &s_(&["OPENAI_API_KEY"]), &p);
        assert_eq!((s.provider.as_str(), s.model.as_str()), ("OpenAI", "gpt-6-luna"));
    }

    #[test]
    fn existing_installs_and_saved_providers_are_kept() {
        let p = picks();
        let mut s = AppSettings {
            onboarded: true,
            ..AppSettings::default()
        };
        assert!(existing_install(&s));
        assert!(settle_provider(&mut s, &s_(&["OPENROUTER_API_KEY"]), &p));
        assert_eq!((s.provider.as_str(), s.model.as_str()), (LEGACY_PROVIDER, LEGACY_MODEL));
        assert!(!s.provider_picked_for_me);
        let mut s = AppSettings {
            disclosure_accepted: Some(true),
            model: "gpt-x".into(),
            ..AppSettings::default()
        };
        settle_provider(&mut s, &[], &p);
        assert_eq!((s.provider.as_str(), s.model.as_str()), ("OpenAI", "gpt-x"));
        let mut s = AppSettings {
            provider: "Gemini".into(),
            ..AppSettings::default()
        };
        assert!(settle_provider(&mut s, &[], &p));
        assert_eq!(s.model, "gemini-3.1-flash-lite");
        assert!(!settle_provider(&mut s, &[], &p), "nothing left to fill");
    }

    fn s_(v: &[&str]) -> Vec<String> {
        s(v)
    }

    #[test]
    fn ollama_list() {
        assert_eq!(
            parse_ollama_models(r#"{"object":"list","data":[{"id":"llava:7b"},{"id":"qwen3-vl:4b-instruct"}]}"#),
            s(&["llava:7b", "qwen3-vl:4b-instruct"])
        );
        assert!(parse_ollama_models("nope").is_empty());
        use super::super::keycheck::fake::FakeHttp;
        let h = FakeHttp::body(200, r#"{"data":[{"id":"llava"}]}"#);
        assert_eq!(ollama_models(&h), s(&["llava"]));
        assert_eq!(h.seen.lock().unwrap()[0].0, OLLAMA_MODELS_URL);
        assert!(ollama_models(&FakeHttp::offline()).is_empty());
        assert!(ollama_models(&FakeHttp::body(404, "{}")).is_empty());
        assert_eq!(
            vision_model(&s(&[" ", "llama3", "minicpm-v:8b"])),
            Some("minicpm-v:8b".into())
        );
    }
}
