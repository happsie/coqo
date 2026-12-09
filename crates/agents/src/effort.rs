// SPDX-License-Identifier: Apache-2.0

//! The effort a new chat starts at (#1147): `agents.<id>.effort`.
//!
//! Effort is the agent's, not Coqo's: an ACP session config option of
//! category `thought_level` whose entries the agent and its model decide
//! (Claude's adapter offers `default`, meaning nothing pinned, then the
//! model's levels; Codex reports its own). The setting is free text, so no
//! agent's level names are built in. Empty, or `default`, leaves the
//! session as the agent started it.
//!
//! The session manager applies it once, right after a new session's agent
//! reports its options, through the same `set_config_option` path the
//! chat's menu uses. Never on resume (the session keeps the effort it had),
//! and a level the option doesn't offer is skipped.

use std::sync::Arc;

use coqo_protocol::methods::agents::{
    ConfigOptionKind, ConfigValue, SessionConfigOption, config_category,
};

/// The settings key of `provider`'s default effort: `agents.<provider>.effort`.
pub fn effort_setting(provider: &str) -> String {
    format!("agents.{provider}.effort")
}

/// The `agents.<provider>.effort` setting in effect for a provider and a
/// workspace (`None`: the user's). `None` or empty: leave it to the agent.
pub type EffortDefault = Arc<dyn Fn(&str, Option<&str>) -> Option<String> + Send + Sync>;

/// The change that puts a session's effort option at `level`: the option's
/// id and the entry's value. `None` when `level` is empty or `default`,
/// when the session has no `thought_level` select, when no entry is
/// `level` (its value, else its value or name in any case), or when it is
/// there already.
pub fn effort_change(
    options: &[SessionConfigOption],
    level: &str,
) -> Option<(String, ConfigValue)> {
    let level = level.trim();
    if level.is_empty() || level.eq_ignore_ascii_case("default") {
        return None;
    }
    let option = options
        .iter()
        .find(|o| o.is(config_category::THOUGHT_LEVEL))?;
    let ConfigOptionKind::Select {
        current_value,
        options: entries,
    } = &option.kind
    else {
        return None;
    };
    let entry = entries.iter().find(|e| e.value == level).or_else(|| {
        entries
            .iter()
            .find(|e| e.value.eq_ignore_ascii_case(level) || e.name.eq_ignore_ascii_case(level))
    });
    let Some(entry) = entry else {
        tracing::trace!(option = %option.id, level, "the effort setting is not one the agent offers");
        return None;
    };
    (entry.value != *current_value)
        .then(|| (option.id.clone(), ConfigValue::Value(entry.value.clone())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::test_config_options;

    fn at(level: &str) -> Option<(String, ConfigValue)> {
        effort_change(&test_config_options(), level)
    }

    #[test]
    fn the_setting_names_a_level_the_effort_option_offers() {
        let high = Some(("effort".into(), ConfigValue::Value("high".into())));
        assert_eq!(at("high"), high);
        assert_eq!(at(" High "), high, "by name, in any case");
        // Already there, left to the agent, or not offered: nothing.
        assert_eq!(at("medium"), None);
        for level in ["", "  ", "default", "Default", "max"] {
            assert_eq!(at(level), None, "{level:?}");
        }
        // Only a `thought_level` option: `sonnet` is a model.
        assert_eq!(at("sonnet"), None);
        assert_eq!(effort_change(&[], "high"), None);
    }

    #[test]
    fn the_key_is_per_agent() {
        assert_eq!(effort_setting("claude-acp"), "agents.claude-acp.effort");
    }
}
