use super::settings::{Config, HaConfig, RoutingSettings};
use super::settings::{ReloadOutcome, ReloadPlan};
use std::sync::Arc;
use std::sync::RwLock;

#[derive(Debug)]
pub struct ConfigSnapshot {
    config: RwLock<Arc<Config>>,
    routing: RwLock<Arc<RoutingSettings>>,
    ha: RwLock<Arc<HaConfig>>,
    egress: crate::egress::EgressPool,
}

impl ConfigSnapshot {
    pub fn new(config: Config) -> Self {
        let egress = crate::egress::EgressPool::seeded(&config.data_dir);
        Self {
            config: RwLock::new(Arc::new(config)),
            routing: RwLock::new(Arc::new(RoutingSettings::default())),
            ha: RwLock::new(Arc::new(HaConfig::default())),
            egress,
        }
    }

    pub fn with_routing(mut self, routing: RoutingSettings) -> Self {
        self.routing = RwLock::new(Arc::new(routing));
        self
    }

    pub fn with_ha(mut self, ha: HaConfig) -> Self {
        self.ha = RwLock::new(Arc::new(ha));
        self
    }

    pub fn ha(&self) -> Arc<HaConfig> {
        let guard = self
            .ha
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Arc::clone(&guard)
    }

    pub fn egress(&self) -> &crate::egress::EgressPool {
        &self.egress
    }

    pub fn load(&self) -> Arc<Config> {
        let guard = self
            .config
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Arc::clone(&guard)
    }

    pub fn routing(&self) -> Arc<RoutingSettings> {
        let guard = self
            .routing
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Arc::clone(&guard)
    }

    pub fn store(&self, config: Arc<Config>) -> Arc<Config> {
        std::mem::replace(
            &mut *self
                .config
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
            config,
        )
    }

    pub fn apply(&self, candidate: &Config) -> ReloadOutcome {
        let current = self.load();
        let plan = ReloadPlan::between(&current, candidate);
        if plan.changed.is_empty() {
            return ReloadOutcome {
                plan,
                config: current,
                applied: false,
            };
        }
        let next = Arc::new(current.reloaded(candidate, &plan));
        let _previous = self.store(Arc::clone(&next));
        ReloadOutcome {
            plan,
            config: next,
            applied: true,
        }
    }

    pub fn apply_routing(&self, candidate: &Config, routing: &RoutingSettings) -> ReloadOutcome {
        let current = self.load();
        let mut plan = ReloadPlan::between(&current, candidate);
        let previous_routing = self.routing();
        let routing_plan = previous_routing.plan_against(routing);
        plan.changed.extend(routing_plan.changed);
        plan.restart_required.extend(routing_plan.restart_required);
        plan.rejected.extend(routing_plan.rejected);
        if plan.changed.is_empty() && plan.restart_required.is_empty() {
            return ReloadOutcome {
                plan,
                config: current,
                applied: false,
            };
        }
        let applied = !plan.changed.is_empty();
        let next = Arc::new(current.reloaded(candidate, &plan));
        let _previous = self.store(Arc::clone(&next));
        *self
            .routing
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Arc::new(routing.clone());
        ReloadOutcome {
            plan,
            config: next,
            applied,
        }
    }
}

impl From<Config> for ConfigSnapshot {
    fn from(config: Config) -> Self {
        Self::new(config)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::base;
    use super::ConfigSnapshot;
    use rrouter_router::Strategy;

    #[test]
    fn concurrent_readers_never_observe_a_mixed_snapshot() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let mut priority = base();
        priority.strategy = Strategy::Priority;
        priority.cache_ttl_secs = 10;
        let mut weighted = base();
        weighted.strategy = Strategy::Weighted;
        weighted.cache_ttl_secs = 20;

        let snapshot = std::sync::Arc::new(ConfigSnapshot::new(priority.clone()));
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let start = std::sync::Arc::new(std::sync::Barrier::new(5));
        let readers: Vec<_> = (0..4)
            .map(|_| {
                let snapshot = std::sync::Arc::clone(&snapshot);
                let stop = std::sync::Arc::clone(&stop);
                let start = std::sync::Arc::clone(&start);
                std::thread::spawn(move || {
                    start.wait();
                    let mut observed = 0u64;
                    while !stop.load(Ordering::Relaxed) {
                        let config = snapshot.load();
                        let pair = (config.strategy, config.cache_ttl_secs);
                        assert!(
                            pair == (Strategy::Priority, 10) || pair == (Strategy::Weighted, 20),
                            "a reader observed a mixed snapshot: {pair:?}"
                        );
                        observed += 1;
                    }
                    observed
                })
            })
            .collect();

        start.wait();
        for _ in 0..500 {
            snapshot.apply(&weighted);
            snapshot.apply(&priority);
        }
        stop.store(true, Ordering::Relaxed);
        let total: u64 = readers
            .into_iter()
            .map(|reader| reader.join().expect("reader"))
            .sum();
        assert!(total > 0, "readers must have observed a snapshot");
    }
}
