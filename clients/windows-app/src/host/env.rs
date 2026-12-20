//! The brain's environment (F03, Mac `BrainLaunch.childEnvironment`): the
//! app's own environment without inherited model keys, plus only the keys
//! saved in the vault, their names (never values) so the brain can say where
//! a key came from, the exit-with-app switch and the owner token.

use freefall_client_core::owner::TOKEN_ENV;

/// Set to the comma-separated names of the keys the app gave the brain.
pub const APP_KEYS_ENV: &str = "FREEFALL_APP_KEYS";
/// The brain exits when its stdin closes (the app quit or crashed).
pub const EXIT_WITH_APP_ENV: &str = "FREEFALL_EXIT_WITH_APP";

/// An inherited variable that may hold a model key: any `*_API_KEY`, in any
/// case (Windows names are case-insensitive).
pub fn is_inherited_key(name: &str) -> bool {
    name.to_ascii_uppercase().ends_with("_API_KEY")
}

/// A test or development switch the brain's one-shot commands honour:
/// `FREEFALL_UPDATE_*` (`FREEFALL_UPDATE_TEST_FEED` and `_KEYS` point the
/// updater at a local feed signed by any key) and `FREEFALL_FAKE_*` (the
/// fake model's scripts), in any case. A release build (`dev` false) never
/// passes them on from its own environment; a debug build keeps them for
/// local end-to-end runs.
pub fn is_test_override(name: &str, dev: bool) -> bool {
    let n = name.to_ascii_uppercase();
    !dev && (n.starts_with("FREEFALL_UPDATE_") || n.starts_with("FREEFALL_FAKE_"))
}

/// Whether this build keeps test overrides ([`is_test_override`]).
pub const DEV_BUILD: bool = cfg!(debug_assertions);

/// What a brain command (`update`, `notes`, `speech-model`) must not
/// inherit: model keys, and test overrides in a release build.
pub fn is_withheld(name: &str, dev: bool) -> bool {
    is_inherited_key(name) || is_test_override(name, dev)
}

/// The brain's whole environment: `inherited` without model keys, an owner
/// token from elsewhere or our own switches, then `keys` (empty values
/// skipped), their names, the exit-with-app switch, unbuffered output and
/// `token`. Later entries win; names compare case-insensitively.
pub fn child_env(
    inherited: impl Iterator<Item = (String, String)>,
    keys: &[(String, String)],
    token: &str,
) -> Vec<(String, String)> {
    let ours = [TOKEN_ENV, APP_KEYS_ENV, EXIT_WITH_APP_ENV, "PYTHONUNBUFFERED"];
    let mut env: Vec<(String, String)> = inherited
        .filter(|(k, _)| !is_inherited_key(k))
        .filter(|(k, _)| !ours.iter().any(|o| k.eq_ignore_ascii_case(o)))
        .collect();
    let mut given: Vec<&(String, String)> = keys.iter().filter(|(k, v)| !k.is_empty() && !v.is_empty()).collect();
    given.sort_by(|a, b| a.0.cmp(&b.0));
    given.dedup_by(|a, b| a.0.eq_ignore_ascii_case(&b.0));
    for (k, v) in &given {
        env.retain(|(o, _)| !o.eq_ignore_ascii_case(k));
        env.push((k.clone(), v.clone()));
    }
    let names: Vec<&str> = given.iter().map(|(k, _)| k.as_str()).collect();
    env.push((APP_KEYS_ENV.into(), names.join(",")));
    env.push((EXIT_WITH_APP_ENV.into(), "1".into()));
    env.push(("PYTHONUNBUFFERED".into(), "1".into()));
    env.push((TOKEN_ENV.into(), token.into()));
    env
}

/// The key values in `env` worth hiding from logs (the vault's keys and
/// the token): long enough not to blank ordinary words.
pub fn secrets_of(keys: &[(String, String)], token: &str) -> Vec<String> {
    keys.iter()
        .map(|(_, v)| v.clone())
        .chain(std::iter::once(token.to_string()))
        .filter(|v| v.len() >= 8)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get<'a>(env: &'a [(String, String)], k: &str) -> Option<&'a str> {
        env.iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(k))
            .map(|(_, v)| v.as_str())
    }

    #[test]
    fn inherited_keys_are_stripped_and_only_vault_keys_added() {
        let inherited = [
            ("PATH", "C:\\Windows"),
            ("OPENAI_API_KEY", "sk-from-shell"),
            ("anthropic_api_key", "lower"),
            ("GEMINI_API_KEY", "g"),
            ("FREEFALL_OWNER_TOKEN", "someone-elses"),
            ("FREEFALL_APP_KEYS", "X"),
            ("APIKEY_NOTE", "kept"),
        ]
        .map(|(k, v)| (k.to_string(), v.to_string()));
        let keys = vec![
            ("OPENAI_API_KEY".to_string(), "sk-vault-123456".to_string()),
            ("DEEPSEEK_API_KEY".to_string(), String::new()),
            ("ANTHROPIC_API_KEY".to_string(), "ant-vault-123456".to_string()),
        ];
        let env = child_env(inherited.into_iter(), &keys, "tok");
        assert_eq!(get(&env, "PATH"), Some("C:\\Windows"));
        assert_eq!(get(&env, "APIKEY_NOTE"), Some("kept"));
        assert_eq!(get(&env, "OPENAI_API_KEY"), Some("sk-vault-123456"));
        assert_eq!(get(&env, "ANTHROPIC_API_KEY"), Some("ant-vault-123456"));
        assert_eq!(
            get(&env, "GEMINI_API_KEY"),
            None,
            "an inherited key never reaches the brain"
        );
        assert_eq!(get(&env, "DEEPSEEK_API_KEY"), None, "empty values are not keys");
        assert_eq!(get(&env, APP_KEYS_ENV), Some("ANTHROPIC_API_KEY,OPENAI_API_KEY"));
        assert_eq!(get(&env, EXIT_WITH_APP_ENV), Some("1"));
        assert_eq!(get(&env, TOKEN_ENV), Some("tok"));
        for name in ["OPENAI_API_KEY", TOKEN_ENV, APP_KEYS_ENV] {
            assert_eq!(
                env.iter().filter(|(k, _)| k.eq_ignore_ascii_case(name)).count(),
                1,
                "{name}"
            );
        }
        assert!(
            !env.iter()
                .any(|(_, v)| v == "sk-from-shell" || v == "lower" || v == "someone-elses")
        );
    }

    #[test]
    fn release_builds_withhold_test_overrides() {
        for name in [
            "FREEFALL_UPDATE_TEST_FEED",
            "FREEFALL_UPDATE_TEST_KEYS",
            "freefall_update_test_feed",
            "FREEFALL_UPDATE_PROFILE",
            "FREEFALL_FAKE_SCRIPT_FILE",
            "Freefall_Fake_Answers",
        ] {
            assert!(is_test_override(name, false), "{name}");
            assert!(is_withheld(name, false), "{name}");
            assert!(!is_test_override(name, true), "a dev build keeps {name}");
        }
        for name in ["FREEFALL_PROFILE", "FREEFALL_DATA_DIR", "PATH", "FREEFALL_UPDATES"] {
            assert!(!is_withheld(name, false), "{name}");
        }
        assert!(is_withheld("OPENAI_API_KEY", true), "keys are withheld in every build");
    }

    #[test]
    fn secrets_skip_short_values() {
        let keys = vec![
            ("A".to_string(), "short".to_string()),
            ("B".to_string(), "longer-key".to_string()),
        ];
        assert_eq!(
            secrets_of(&keys, "0123456789abcdef"),
            ["longer-key", "0123456789abcdef"]
        );
        assert!(is_inherited_key("x_api_key") && !is_inherited_key("API_KEY_X"));
    }
}
