//! User rules only narrow permissions. They never execute project-supplied code.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Deny,
    Confirm,
    Notify,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    Before,
    After,
    Error,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub enabled: bool,
    pub event: Event,
    pub action: Action,
    pub tool: String,
    pub message: String,
    #[serde(default = "default_timeout")]
    pub timeout_seconds: u64,
}
fn default_timeout() -> u64 {
    60
}

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Rules(pub Vec<Rule>);

impl Rules {
    pub fn validate(&self) -> Result<(), String> {
        if self.0.len() > 64 {
            return Err("最多配置 64 条工具规则".into());
        }
        for r in &self.0 {
            if r.tool.is_empty()
                || r.tool.len() > 128
                || (r.tool != "*"
                    && !r
                        .tool
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"_-.".contains(&c)))
                || r.message.trim().is_empty()
                || r.message.len() > 1024
                || !(1..=300).contains(&r.timeout_seconds)
                || (r.event != Event::Before && r.action != Action::Notify)
            {
                return Err("请检查工具名、消息和超时。仅执行前可拒绝或请求确认".into());
            }
        }
        Ok(())
    }
    pub fn matching<'a>(&'a self, tool: &'a str, event: Event) -> impl Iterator<Item = &'a Rule> {
        self.0
            .iter()
            .filter(move |r| r.enabled && r.event == event && (r.tool == "*" || r.tool == tool))
    }
    pub fn decision<'a>(&'a self, tool: &'a str) -> Option<&'a Rule> {
        self.matching(tool, Event::Before)
            .filter(|r| r.action != Action::Notify)
            .min_by_key(|r| (r.action != Action::Deny, r.timeout_seconds))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn denial_wins_and_invalid_rules_are_rejected() {
        let mut rules: Rules = serde_json::from_str(
            r#"[
            {"enabled":true,"event":"before","action":"confirm","tool":"edit","message":"review"},
            {"enabled":true,"event":"before","action":"deny","tool":"*","message":"locked"}
        ]"#,
        )
        .unwrap();
        rules.validate().unwrap();
        assert_eq!(rules.decision("edit").unwrap().action, Action::Deny);
        rules.0[1].enabled = false;
        assert!(rules.decision("read_file").is_none());
        rules.0[0].event = Event::After;
        assert!(rules.validate().is_err());
    }
}
