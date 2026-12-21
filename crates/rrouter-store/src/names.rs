pub const MAX_CANONICAL_NAME: usize = 200;

pub fn canonical_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut pending_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_whitespace() || matches!(ch, '_' | '\u{3000}') {
            pending_dash = true;
            continue;
        }
        if ch == '/' {
            pending_dash = true;
            continue;
        }
        let keep = ch.is_alphanumeric() || matches!(ch, '.' | ':' | '-');
        if !keep {
            pending_dash = true;
            continue;
        }
        if ch == '-' {
            pending_dash = true;
            continue;
        }
        if pending_dash && !out.is_empty() && !out.ends_with('-') && !out.ends_with('/') {
            out.push('-');
        }
        pending_dash = false;
        for lower in ch.to_lowercase() {
            out.push(lower);
        }
    }
    while out.len() > MAX_CANONICAL_NAME {
        out.pop();
    }
    out.trim_matches(['-', '/', '.']).to_string()
}

pub fn canonical_ref(raw: &str) -> String {
    let mut parts: Vec<String> = raw
        .split('/')
        .map(canonical_name)
        .filter(|part| !part.is_empty())
        .collect();
    let mut joined = parts.join("/");
    while joined.len() > MAX_CANONICAL_NAME {
        joined = match parts.last_mut() {
            Some(last) if last.len() > 1 => {
                last.pop();
                parts.join("/")
            }
            _ => {
                parts.pop();
                parts.join("/")
            }
        };
    }
    joined
}

pub fn same_ref(left: &str, right: &str) -> bool {
    canonical_ref(left) == canonical_ref(right)
}

pub(crate) fn folded_model(raw: Option<&str>) -> Option<String> {
    raw.map(|name| {
        name.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    })
    .filter(|name| !name.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lower_cases_and_collapses_separators() {
        assert_eq!(canonical_name("  Main Group  "), "main-group");
        assert_eq!(canonical_name("main___group"), "main-group");
        assert_eq!(canonical_name("main - - group"), "main-group");
        assert_eq!(canonical_name("--main--"), "main");
    }

    #[test]
    fn keeps_version_and_colon_but_drops_path_hostile_characters() {
        assert_eq!(
            canonical_name("DeepSeek-V4.1-Flash-1017"),
            "deepseek-v4.1-flash-1017"
        );
        assert_eq!(canonical_name("combo:Main"), "combo:main");
        assert_eq!(canonical_name("a?b#c%d"), "a-b-c-d");
        assert_eq!(canonical_name("a/b"), "a-b");
    }

    #[test]
    fn slash_survives_only_between_real_parts() {
        assert_eq!(
            canonical_ref("Main / OAI // DeepSeek-V4.1"),
            "main/oai/deepseek-v4.1"
        );
        assert_eq!(canonical_ref("main/"), "main");
        assert_eq!(canonical_ref("/main"), "main");
        assert_eq!(canonical_ref("main//x/"), "main/x");
        assert_eq!(canonical_ref("  "), "");
    }

    #[test]
    fn mixed_case_rows_match_their_canonical_ref() {
        assert!(same_ref("My Combo", "my-combo"));
        assert!(same_ref("combo:My Combo", "combo:my-combo"));
        assert!(!same_ref("my-combo", "my-combo-2"));
    }

    #[test]
    fn caps_the_length_on_a_segment_boundary() {
        let long = "x".repeat(MAX_CANONICAL_NAME + 50);
        assert_eq!(canonical_ref(&long).len(), MAX_CANONICAL_NAME);
        let deep = format!("{}/{}", "a".repeat(150), "b".repeat(150));
        let capped = canonical_ref(&deep);
        assert!(capped.len() <= MAX_CANONICAL_NAME);
        assert!(capped.starts_with('a') && !capped.ends_with('/'));
    }
}
