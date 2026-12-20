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
