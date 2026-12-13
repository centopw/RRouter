use std::collections::HashMap;

use rrouter_core::Dialect;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub provider: String,
    pub model: String,
    pub connection: Uuid,
    pub priority: i32,
    pub dialect: Dialect,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub model: String,
    pub candidates: Vec<Candidate>,
    pub stream: bool,
    pub route: Vec<RouteStep>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteStep {
    Combo {
        name: String,
        strategy: &'static str,
        models: Vec<String>,
    },
    Alias {
        name: String,
        target: String,
    },
    Fallback {
        from: String,
        to: String,
        reason: &'static str,
    },
    FreePool {
        reference: String,
        models: Vec<String>,
    },
}

impl RouteStep {
    pub fn summary(&self) -> String {
        match self {
            Self::Combo {
                name,
                strategy,
                models,
            } => format!("combo {name} ({strategy}): {}", models.join(", ")),
            Self::Alias { name, target } => format!("alias {name} -> {target}"),
            Self::Fallback { from, to, reason } => {
                format!("fallback {from} -> {to} ({reason})")
            }
            Self::FreePool { reference, models } => {
                format!("free pool {reference}: {}", models.join(", "))
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CapacityHint {
    pub used_percent: f64,
    pub resets_at: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CapacityHints {
    by_connection: HashMap<Uuid, CapacityHint>,
}

impl CapacityHints {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, connection: Uuid, hint: CapacityHint) {
        self.by_connection.insert(connection, hint);
    }

    pub fn get(&self, connection: Uuid) -> Option<&CapacityHint> {
        self.by_connection.get(&connection)
    }

    pub fn used_percent(&self, connection: Uuid) -> Option<f64> {
        self.get(connection).map(|hint| hint.used_percent)
    }

    pub fn iter(&self) -> impl Iterator<Item = (Uuid, &CapacityHint)> {
        self.by_connection
            .iter()
            .map(|(connection, hint)| (*connection, hint))
    }

    pub fn is_empty(&self) -> bool {
        self.by_connection.is_empty()
    }

    pub fn len(&self) -> usize {
        self.by_connection.len()
    }
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        self.candidates.is_empty()
    }

    pub fn len(&self) -> usize {
        self.candidates.len()
    }
}
