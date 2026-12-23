pub const SCHEMA_VERSION: i64 = 63;
pub const OLDEST_COMPATIBLE_SCHEMA: i64 = 63;

mod backfill;
pub(crate) mod postgres;
pub(crate) mod sqlite;
#[cfg(test)]
mod tests;

pub(crate) fn compatibility_record(stored: Option<i64>) -> i64 {
    stored.map_or(OLDEST_COMPATIBLE_SCHEMA, |value| {
        value.max(OLDEST_COMPATIBLE_SCHEMA)
    })
}

#[cfg(test)]
pub(crate) fn breaking_change(sql: &str) -> Option<String> {
    for statement in sql.split(';') {
        let text = normalized(statement);
        if text.is_empty() {
            continue;
        }
        if safe(&text) {
            continue;
        }
        let start: Vec<&str> = text.split_whitespace().take(6).collect();
        return Some(format!(
            "{} is not known to be safe for an older version",
            start.join(" ")
        ));
    }
    None
}

#[cfg(test)]
fn safe(text: &str) -> bool {
    if text.contains("/*") {
        return false;
    }
    let tokens: Vec<&str> = text.split_whitespace().collect();
    match tokens.first().copied() {
        Some("CREATE") => matches!(tokens.get(1), Some(&"TABLE") | Some(&"INDEX")),
        Some("INSERT") | Some("UPDATE") => true,
        Some("ALTER") if tokens.get(1) == Some(&"TABLE") => {
            actions(text).iter().all(|action| addition(action))
        }
        _ => false,
    }
}

#[cfg(test)]
fn addition(segment: &str) -> bool {
    let tokens: Vec<&str> = segment.split_whitespace().collect();
    let rest = match (tokens.first(), tokens.get(1)) {
        (Some(first), Some(second)) if *first == "ALTER" && *second == "TABLE" => {
            match action_start(&tokens) {
                Some(start) => tokens.get(start..).unwrap_or(&[]),
                None => return false,
            }
        }
        _ => &tokens[..],
    };
    if rest.first() != Some(&"ADD") {
        return false;
    }
    if matches!(
        rest.get(1).copied(),
        Some("CONSTRAINT" | "CHECK" | "UNIQUE" | "PRIMARY" | "FOREIGN" | "EXCLUDE" | "KEY")
    ) {
        return false;
    }
    let not_null = rest.windows(2).any(|w| w[0] == "NOT" && w[1] == "NULL");
    if !not_null {
        return true;
    }
    match rest
        .iter()
        .position(|token| *token == "DEFAULT")
        .and_then(|index| rest.get(index + 1))
    {
        Some(value) => *value != "NULL" && !value.starts_with("(NULL"),
        None => false,
    }
}

#[cfg(test)]
fn normalized(statement: &str) -> String {
    statement
        .lines()
        .map(|line| line.split("--").next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_uppercase()
}

#[cfg(test)]
fn action_start(tokens: &[&str]) -> Option<usize> {
    let mut index = 2;
    if tokens.get(index) == Some(&"IF") && tokens.get(index + 1) == Some(&"EXISTS") {
        index += 2;
    }
    if tokens.get(index) == Some(&"ONLY") {
        index += 1;
    }
    tokens.get(index).map(|_| index + 1)
}

#[cfg(test)]
fn actions(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    for ch in text.chars() {
        if let Some(open) = quote {
            if ch == open {
                quote = None;
            }
            current.push(ch);
            continue;
        }
        match ch {
            '\'' | '"' => {
                quote = Some(ch);
                current.push(ch);
            }
            '(' => {
                depth += 1;
                current.push(ch);
            }
            ')' => {
                depth = depth.saturating_sub(1);
                current.push(ch);
            }
            ',' if depth == 0 => out.push(std::mem::take(&mut current)),
            _ => current.push(ch),
        }
    }
    out.push(current);
    out
}
