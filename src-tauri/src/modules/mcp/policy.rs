//! Whether a client may call a tool, decided the same way every time and in a
//! fixed order, so the reason an agent is told is the first thing in the way.
//! Pure: callers gather the inputs (settings, the client, the user's disabled
//! modules, the lock state), which keeps every rule unit-testable.

use super::clients::Client;
use super::registry::{Tier, Tool};
use super::settings::{LockMode, McpSettings};

#[derive(Debug, Clone, Copy, Default)]
pub struct LockState {
    /// The lock screen is up (no unlocked profile).
    pub locked: bool,
    /// DevsPro has been unlocked at some point since it started.
    pub unlocked_since_start: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    Allow,
    /// Allowed once the user approves this call.
    NeedsApproval,
    Deny(String),
}

/// Modules the user switched off, from the frontend's `disabled_modules`
/// setting (a JSON array of module ids).
pub fn parse_disabled_modules(raw: Option<&str>) -> Vec<String> {
    raw.and_then(|r| serde_json::from_str(r).ok()).unwrap_or_default()
}

/// Whether `tools/list` should show this tool to this client: the checks
/// that don't change from one call to the next.
pub fn visible(settings: &McpSettings, client: &Client, tool: &Tool, disabled_modules: &[String]) -> bool {
    scope_denial(settings, client, tool, disabled_modules).is_none()
}

/// Whether the user lets this client near a module at all (active, in its
/// scope, not switched off), whatever the tier. Prompts and resources, which
/// belong to modules rather than single tools, are listed by this.
pub fn module_visible(client: &Client, module: &str, disabled_modules: &[String]) -> bool {
    client.active() && client.allows_module(module) && !disabled_modules.iter().any(|m| m == module)
}

/// Everything `tools/list`, `prompts/list` and `resources/templates/list`
/// need to know about one client, gathered once per request.
#[derive(Debug, Clone)]
pub struct Scope {
    pub settings: McpSettings,
    pub client: Client,
    pub disabled_modules: Vec<String>,
}

impl Scope {
    pub fn tool_visible(&self, tool: &Tool) -> bool {
        visible(&self.settings, &self.client, tool, &self.disabled_modules)
    }

    pub fn module_visible(&self, module: &str) -> bool {
        module_visible(&self.client, module, &self.disabled_modules)
    }
}

fn scope_denial(settings: &McpSettings, client: &Client, tool: &Tool, disabled_modules: &[String]) -> Option<String> {
    if !client.active() {
        return Some("this agent's access to DevsPro was revoked".to_string());
    }
    if !client.allows_module(tool.module) {
        return Some(format!(
            "this agent isn't allowed to use DevsPro's {} module; the user can change that in DevsPro → MCP Server",
            tool.module
        ));
    }
    if disabled_modules.iter().any(|m| m == tool.module) {
        return Some(format!("the {} module is switched off in DevsPro's settings", tool.module));
    }
    if !client.allows_tier(tool.tier) {
        return Some(format!(
            "this agent isn't allowed {} tools; the user can change that in DevsPro → MCP Server",
            tier_label(tool.tier)
        ));
    }
    if tool.tier == Tier::Secret && !settings.allow_secrets {
        return Some("tools that return passwords are turned off in DevsPro → MCP Server".to_string());
    }
    None
}

pub fn decide(
    settings: &McpSettings,
    client: &Client,
    tool: &Tool,
    disabled_modules: &[String],
    lock: LockState,
) -> Decision {
    if let Some(reason) = scope_denial(settings, client, tool, disabled_modules) {
        return Decision::Deny(reason);
    }
    if lock.locked {
        let allowed = match settings.lock_mode {
            LockMode::Always => true,
            LockMode::AfterFirstUnlock => lock.unlocked_since_start,
            LockMode::Never => false,
        };
        if !allowed {
            return Decision::Deny("DevsPro is locked; ask the user to unlock it".to_string());
        }
    }
    if tool.tier.needs_approval() {
        Decision::NeedsApproval
    } else {
        Decision::Allow
    }
}

fn tier_label(tier: Tier) -> &'static str {
    match tier {
        Tier::Read => "read-only",
        Tier::Write => "write",
        Tier::Destructive => "destructive",
        Tier::Exec => "command-running",
        Tier::Elevated => "administrator",
        Tier::Secret => "password-revealing",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn tool(module: &'static str, tier: Tier) -> Tool {
        Tool {
            name: "t",
            title: "T",
            description: "a test tool",
            module,
            tier,
            input_schema: || json!({"type": "object"}),
            handler: |_, _| Ok(Value::Null),
        }
    }

    fn client() -> Client {
        Client {
            id: "c".into(),
            name: "C".into(),
            modules: None,
            tiers: Tier::DEFAULT_GRANT.to_vec(),
            always_allow: Vec::new(),
            tool_mode: Default::default(),
            enforce: false,
            agent: None,
            created_at: String::new(),
            last_used_at: None,
            revoked_at: None,
        }
    }

    fn on() -> McpSettings {
        McpSettings { enabled: true, ..Default::default() }
    }

    const UNLOCKED: LockState = LockState { locked: false, unlocked_since_start: true };

    #[test]
    fn reads_are_allowed_and_destructive_needs_approval() {
        assert_eq!(decide(&on(), &client(), &tool("docker", Tier::Read), &[], UNLOCKED), Decision::Allow);
        assert_eq!(decide(&on(), &client(), &tool("docker", Tier::Destructive), &[], UNLOCKED), Decision::NeedsApproval);
        assert_eq!(decide(&on(), &client(), &tool("docker", Tier::Exec), &[], UNLOCKED), Decision::NeedsApproval);
    }

    #[test]
    fn revoked_scope_and_disabled_modules_deny() {
        let mut revoked = client();
        revoked.revoked_at = Some("now".into());
        assert!(matches!(decide(&on(), &revoked, &tool("docker", Tier::Read), &[], UNLOCKED), Decision::Deny(_)));

        let mut scoped = client();
        scoped.modules = Some(vec!["workers".into()]);
        assert!(matches!(decide(&on(), &scoped, &tool("docker", Tier::Read), &[], UNLOCKED), Decision::Deny(_)));

        let disabled = vec!["docker".to_string()];
        match decide(&on(), &client(), &tool("docker", Tier::Read), &disabled, UNLOCKED) {
            Decision::Deny(reason) => assert!(reason.contains("switched off")),
            other => panic!("{other:?}"),
        }
        assert!(!visible(&on(), &client(), &tool("docker", Tier::Read), &disabled));
    }

    #[test]
    fn secrets_need_both_the_grant_and_the_global_switch() {
        let secret = tool("databases", Tier::Secret);
        assert!(matches!(decide(&on(), &client(), &secret, &[], UNLOCKED), Decision::Deny(_)));
        let mut granted = client();
        granted.tiers.push(Tier::Secret);
        assert!(matches!(decide(&on(), &granted, &secret, &[], UNLOCKED), Decision::Deny(_)));
        let allowing = McpSettings { allow_secrets: true, ..on() };
        assert_eq!(decide(&allowing, &granted, &secret, &[], UNLOCKED), Decision::Allow);
    }

    #[test]
    fn lock_modes() {
        let read = tool("docker", Tier::Read);
        let locked_fresh = LockState { locked: true, unlocked_since_start: false };
        let locked_later = LockState { locked: true, unlocked_since_start: true };
        let with = |mode| McpSettings { lock_mode: mode, ..on() };

        assert_eq!(decide(&with(LockMode::Always), &client(), &read, &[], locked_fresh), Decision::Allow);
        assert!(matches!(decide(&with(LockMode::AfterFirstUnlock), &client(), &read, &[], locked_fresh), Decision::Deny(_)));
        assert_eq!(decide(&with(LockMode::AfterFirstUnlock), &client(), &read, &[], locked_later), Decision::Allow);
        assert!(matches!(decide(&with(LockMode::Never), &client(), &read, &[], locked_later), Decision::Deny(_)));
        assert_eq!(decide(&with(LockMode::Never), &client(), &read, &[], UNLOCKED), Decision::Allow);
    }

    #[test]
    fn modules_are_visible_whatever_the_tier() {
        let mut read_only = client();
        read_only.tiers = vec![Tier::Read];
        read_only.modules = Some(vec!["workers".into()]);
        assert!(module_visible(&read_only, "workers", &[]));
        assert!(!module_visible(&read_only, "docker", &[]));
        assert!(!module_visible(&read_only, "workers", &["workers".to_string()]));
        read_only.revoked_at = Some("now".into());
        assert!(!module_visible(&read_only, "workers", &[]));
    }

    #[test]
    fn disabled_modules_setting_parses_leniently() {
        assert_eq!(parse_disabled_modules(Some(r#"["docker","redis"]"#)), vec!["docker", "redis"]);
        assert!(parse_disabled_modules(Some("nonsense")).is_empty());
        assert!(parse_disabled_modules(None).is_empty());
    }
}
