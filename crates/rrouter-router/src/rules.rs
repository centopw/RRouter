use serde::Deserialize;
use uuid::Uuid;

pub const RULES_VERSION: u32 = 1;

const MAX_RULES: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RuleSet {
    pub version: u32,
    pub rules: Vec<Rule>,
}

impl RuleSet {
    pub fn empty() -> Self {
        Self {
            version: RULES_VERSION,
            rules: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    pub fn header_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .rules
            .iter()
            .filter_map(|rule| rule.match_.header.as_ref())
            .map(|header| header.name.clone())
            .collect();
        names.sort();
        names.dedup();
        names
    }

    pub fn evaluate(&self, ctx: &RuleContext<'_>) -> Option<(&Rule, Decision)> {
        self.rules
            .iter()
            .find(|rule| rule.matches(ctx))
            .map(|rule| (rule, rule.action.decision()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub id: String,
    pub match_: RuleMatch,
    pub action: RuleAction,
}

impl Rule {
    fn matches(&self, ctx: &RuleContext<'_>) -> bool {
        let m = &self.match_;
        if let Some(pattern) = m.model.as_deref() {
            if !glob_matches(pattern, ctx.model) {
                return false;
            }
        }
        if let Some(key) = m.key.as_deref() {
            if !ctx.key_id.is_some_and(|id| uuid_eq(key, id)) {
                return false;
            }
        }
        if let Some(team) = m.team.as_deref() {
            if !ctx.team_id.is_some_and(|id| uuid_eq(team, id)) {
                return false;
            }
        }
        if let Some(header) = m.header.as_ref() {
            let found = ctx
                .headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(&header.name))
                .map(|(_, value)| *value);
            let Some(value) = found else {
                return false;
            };
            if let Some(wanted) = header.value.as_deref() {
                if value != wanted {
                    return false;
                }
            }
        }
        if let Some(min) = m.min_prompt_tokens {
            if ctx.prompt_tokens < min {
                return false;
            }
        }
        if let Some(max) = m.max_prompt_tokens {
            if ctx.prompt_tokens > max {
                return false;
            }
        }
        true
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RuleMatch {
    pub model: Option<String>,
    pub key: Option<String>,
    pub team: Option<String>,
    pub header: Option<HeaderMatch>,
    pub min_prompt_tokens: Option<u64>,
    pub max_prompt_tokens: Option<u64>,
}

impl RuleMatch {
    pub fn is_empty(&self) -> bool {
        self.model.is_none()
            && self.key.is_none()
            && self.team.is_none()
            && self.header.is_none()
            && self.min_prompt_tokens.is_none()
            && self.max_prompt_tokens.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeaderMatch {
    pub name: String,
    pub value: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleAction {
    Route(String),
    Providers(Vec<String>),
    Reject(String),
}

impl RuleAction {
    fn decision(&self) -> Decision {
        match self {
            Self::Route(model) => Decision::Route(model.clone()),
            Self::Providers(order) => Decision::Providers(order.clone()),
            Self::Reject(message) => Decision::Reject(message.clone()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Route(String),
    Providers(Vec<String>),
    Reject(String),
}

pub struct RuleContext<'a> {
    pub model: &'a str,
    pub key_id: Option<Uuid>,
    pub team_id: Option<Uuid>,
    pub headers: &'a [(&'a str, &'a str)],
    pub prompt_tokens: u64,
}

pub fn glob_matches(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let (mut p, mut t) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut resume = 0usize;
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some(p);
            p += 1;
            resume = t;
        } else if let Some(at) = star {
            p = at + 1;
            resume += 1;
            t = resume;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == '*' {
        p += 1;
    }
    p == pattern.len()
}

fn uuid_eq(raw: &str, id: Uuid) -> bool {
    Uuid::parse_str(raw.trim()).is_ok_and(|parsed| parsed == id)
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleFile {
    pub version: Option<u32>,
    #[serde(default)]
    pub rules: Vec<RuleEntry>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleEntry {
    pub id: String,
    #[serde(rename = "match")]
    pub match_: MatchFile,
    pub action: ActionFile,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MatchFile {
    pub model: Option<String>,
    pub key: Option<String>,
    pub team: Option<String>,
    pub header: Option<HeaderFile>,
    pub min_prompt_tokens: Option<u64>,
    pub max_prompt_tokens: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeaderFile {
    pub name: String,
    pub value: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionFile {
    pub route: Option<String>,
    pub providers: Option<Vec<String>>,
    pub reject: Option<String>,
}

impl RuleFile {
    pub fn into_set(self) -> Result<RuleSet, String> {
        let version = self.version.unwrap_or(RULES_VERSION);
        if version != RULES_VERSION {
            return Err(format!(
                "rules.version {version} is not supported; supported versions: {RULES_VERSION}"
            ));
        }
        if self.rules.len() > MAX_RULES {
            return Err(format!(
                "rules has {} entries; the limit is {MAX_RULES}",
                self.rules.len()
            ));
        }
        let mut seen: Vec<String> = Vec::with_capacity(self.rules.len());
        let mut rules = Vec::with_capacity(self.rules.len());
        for (index, entry) in self.rules.into_iter().enumerate() {
            let id = entry.id.trim().to_string();
            if id.is_empty() {
                return Err(format!("rules[{index}].id is empty"));
            }
            if seen.contains(&id) {
                return Err(format!("rules[{index}].id {id:?} is a duplicate"));
            }
            seen.push(id.clone());
            let match_ = validate_match(index, entry.match_)?;
            let action = validate_action(index, entry.action)?;
            rules.push(Rule { id, match_, action });
        }
        Ok(RuleSet { version, rules })
    }
}

fn validate_match(index: usize, m: MatchFile) -> Result<RuleMatch, String> {
    let header = m
        .header
        .map(|header| {
            let name = header.name.trim().to_ascii_lowercase();
            if name.is_empty()
                || !name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            {
                return Err(format!(
                    "rules[{index}].match.header.name {:?} is not an HTTP header name",
                    header.name
                ));
            }
            Ok(HeaderMatch {
                name,
                value: header.value,
            })
        })
        .transpose()?;
    let match_ = RuleMatch {
        model: m
            .model
            .map(|model| model.trim().to_string())
            .filter(|model| !model.is_empty()),
        key: m.key.map(|key| key.trim().to_string()),
        team: m.team.map(|team| team.trim().to_string()),
        header,
        min_prompt_tokens: m.min_prompt_tokens,
        max_prompt_tokens: m.max_prompt_tokens,
    };
    if let Some(key) = match_.key.as_deref() {
        if Uuid::parse_str(key).is_err() {
            return Err(format!("rules[{index}].match.key {key:?} is not a uuid"));
        }
    }
    if let Some(team) = match_.team.as_deref() {
        if Uuid::parse_str(team).is_err() {
            return Err(format!("rules[{index}].match.team {team:?} is not a uuid"));
        }
    }
    if let (Some(min), Some(max)) = (match_.min_prompt_tokens, match_.max_prompt_tokens) {
        if min > max {
            return Err(format!(
                "rules[{index}].match.min_prompt_tokens {min} exceeds max_prompt_tokens {max}"
            ));
        }
    }
    if match_.is_empty() {
        return Err(format!(
            "rules[{index}] matches nothing; set at least one of model, key, team, header, \
             min_prompt_tokens, max_prompt_tokens"
        ));
    }
    Ok(match_)
}

fn validate_action(index: usize, action: ActionFile) -> Result<RuleAction, String> {
    let set = [
        action.route.is_some(),
        action.providers.is_some(),
        action.reject.is_some(),
    ]
    .iter()
    .filter(|present| **present)
    .count();
    if set != 1 {
        return Err(format!(
            "rules[{index}].action must set exactly one of route, providers, reject"
        ));
    }
    if let Some(route) = action.route {
        let route = route.trim().to_string();
        if route.is_empty() {
            return Err(format!("rules[{index}].action.route is empty"));
        }
        return Ok(RuleAction::Route(route));
    }
    if let Some(order) = action.providers {
        if order.is_empty() {
            return Err(format!("rules[{index}].action.providers is empty"));
        }
        let mut order: Vec<String> = order
            .into_iter()
            .map(|provider| provider.trim().to_string())
            .collect();
        if order.iter().any(String::is_empty) {
            return Err(format!(
                "rules[{index}].action.providers contains an empty provider"
            ));
        }
        let mut seen: Vec<&String> = Vec::with_capacity(order.len());
        for provider in &order {
            if seen.contains(&provider) {
                return Err(format!(
                    "rules[{index}].action.providers repeats {provider:?}"
                ));
            }
            seen.push(provider);
        }
        order.shrink_to_fit();
        return Ok(RuleAction::Providers(order));
    }
    let message = action.reject.unwrap_or_default().trim().to_string();
    if message.is_empty() {
        return Err(format!("rules[{index}].action.reject is empty"));
    }
    Ok(RuleAction::Reject(message))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(json: &str) -> std::result::Result<RuleSet, String> {
        serde_json::from_str::<RuleFile>(json)
            .map_err(|e| e.to_string())?
            .into_set()
    }

    fn ctx<'a>(model: &'a str, headers: &'a [(&'a str, &'a str)]) -> RuleContext<'a> {
        RuleContext {
            model,
            key_id: None,
            team_id: None,
            headers,
            prompt_tokens: 0,
        }
    }

    #[test]
    fn glob_matches_literals_and_wildcards() {
        assert!(glob_matches("gpt-4*", "gpt-4o"));
        assert!(!glob_matches("gpt-4*", "claude-4"));
        assert!(glob_matches("*", "anything"));
        assert!(glob_matches("a?c", "abc"));
        assert!(glob_matches("openai/gpt-*", "openai/gpt-4o"));
    }

    #[test]
    fn the_first_matching_rule_wins() {
        let set = set(r#"{"version":1,"rules":[
                {"id":"long","match":{"min_prompt_tokens":100},"action":{"route":"cheap"}},
                {"id":"any","match":{"model":"*"},"action":{"route":"other"}}
            ]}"#)
        .expect("rules");
        let mut c = ctx("gpt-4o", &[]);
        c.prompt_tokens = 200;
        let (rule, decision) = set.evaluate(&c).expect("match");
        assert_eq!(rule.id, "long");
        assert_eq!(decision, Decision::Route("cheap".into()));
        c.prompt_tokens = 1;
        assert_eq!(set.evaluate(&c).expect("match").0.id, "any");
    }

    #[test]
    fn header_rules_need_a_matching_value() {
        let set = set(
            r#"{"rules":[{"id":"tier","match":{"header":{"name":"X-Tier","value":"cheap"}},"action":{"reject":"no"}}]}"#,
        )
        .expect("rules");
        assert!(set.evaluate(&ctx("m", &[("x-tier", "cheap")])).is_some());
        assert!(set.evaluate(&ctx("m", &[("x-tier", "premium")])).is_none());
        assert!(set.evaluate(&ctx("m", &[])).is_none());
    }

    #[test]
    fn invalid_sets_are_refused_with_the_rule_index() {
        let cases = [
            r#"{"rules":[{"id":"a","match":{},"action":{"route":"x"}}]}"#,
            r#"{"rules":[{"id":"a","match":{"model":"*"},"action":{}}]}"#,
            r#"{"rules":[{"id":"a","match":{"model":"*"},"action":{"route":"x","reject":"y"}}]}"#,
            r#"{"rules":[{"id":"a","match":{"model":"*"},"action":{"route":"x"}},{"id":"a","match":{"model":"*"},"action":{"route":"y"}}]}"#,
            r#"{"rules":[{"id":"a","match":{"min_prompt_tokens":5,"max_prompt_tokens":1},"action":{"route":"x"}}]}"#,
            r#"{"rules":[{"id":"a","match":{"key":"nope"},"action":{"route":"x"}}]}"#,
            r#"{"version":2,"rules":[]}"#,
        ];
        for case in cases {
            assert!(set(case).is_err(), "{case} must be refused");
        }
    }
}
