//! The recipient-wide reservation survives a restart and a handoff from stw-wake.
use crate::watch::statedir;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Default, Serialize, Deserialize, Clone)]
pub(super) struct State {
    covered: BTreeSet<String>,
    calls: Vec<f64>,
    #[serde(default)]
    second: BTreeMap<String, f64>,
    #[serde(default)]
    second_stores: BTreeMap<String, BTreeSet<String>>,
}

pub(super) struct Batch {
    pub first: Vec<String>,
    pub again: Vec<String>,
    pub action: &'static str,
}

impl State {
    pub fn load(dir: &Path) -> Result<Self, String> {
        let bytes = match std::fs::read(dir.join("state.json")) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(_) => return Err("cannot read wake state".into()),
        };
        let state: Self = serde_json::from_slice(&bytes).map_err(|_| "invalid wake state")?;
        if state
            .calls
            .iter()
            .chain(state.second.values())
            .any(|t| !(0.0..1e12).contains(t))
            || state.second.keys().any(|id| !state.covered.contains(id))
            || state.second_stores.values().any(BTreeSet::is_empty)
        {
            return Err("invalid wake reservation".into());
        }
        Ok(state)
    }

    pub fn save(&self, dir: &Path) -> Result<(), String> {
        let bytes = serde_json::to_vec(self).map_err(|_| "cannot encode wake state")?;
        statedir::write_atomic(dir, "state.json", &bytes).map_err(|e| e.to_string())
    }

    pub fn plan(&mut self, found: &BTreeMap<String, i64>, now: f64, policy: &super::Args) -> Batch {
        self.calls.retain(|t| now - *t < 3600.);
        let pending: Vec<_> = found
            .keys()
            .filter(|id| !self.covered.contains(*id))
            .cloned()
            .collect();
        let ready = pending
            .iter()
            .any(|id| now - found[id] as f64 >= policy.minutes * 60.);
        let again: Vec<_> = self
            .second
            .iter()
            .filter(|(id, t)| found.contains_key(*id) && now - **t >= policy.again_minutes * 60.)
            .map(|(id, _)| id.clone())
            .collect();
        let action = if !ready && again.is_empty() {
            if pending.is_empty() {
                "idle"
            } else {
                "waiting"
            }
        } else if self.calls.len() >= policy.max_per_hour {
            "capped"
        } else {
            "planned"
        };
        Batch {
            first: if ready { pending } else { Vec::new() },
            again,
            action,
        }
    }

    /// Prune only stores that were read completely; unselected stores keep their retries.
    pub fn reconcile(
        &mut self,
        stores: &BTreeMap<String, BTreeSet<String>>,
        scanned: &BTreeSet<String>,
    ) -> (bool, bool) {
        let before = (self.second.clone(), self.second_stores.clone());
        for (id, owners) in &mut self.second_stores {
            owners.retain(|store| {
                !scanned.contains(store) || stores.get(id).is_some_and(|s| s.contains(store))
            });
            if let Some(seen) = stores.get(id) {
                owners.extend(seen.iter().cloned());
            }
        }
        self.second.retain(|id, _| {
            self.second_stores
                .get(id)
                .is_none_or(|owners| !owners.is_empty())
        });
        self.second_stores
            .retain(|id, _| self.second.contains_key(id));
        // Legacy reservations have no store information until they are seen again.
        for id in self.second.keys() {
            if let Some(owners) = stores.get(id) {
                self.second_stores
                    .entry(id.clone())
                    .or_default()
                    .extend(owners.iter().cloned());
            }
        }
        let pruned = before.0 != self.second;
        (
            before != (self.second.clone(), self.second_stores.clone()),
            pruned,
        )
    }

    pub fn reserve(
        &mut self,
        batch: &Batch,
        stores: &BTreeMap<String, BTreeSet<String>>,
        now: f64,
    ) {
        for id in &batch.again {
            self.second.remove(id);
            self.second_stores.remove(id);
        }
        for id in &batch.first {
            self.covered.insert(id.clone());
            self.second.insert(id.clone(), now);
            if let Some(owners) = stores.get(id) {
                self.second_stores.insert(id.clone(), owners.clone());
            }
        }
        self.calls.push(now);
    }

    /// Roll back coverage only. Failed starts also consume the hourly allowance.
    pub fn failed(mut self, dir: &Path, now: f64) -> Result<(), String> {
        self.calls.push(now);
        self.save(dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wake_rejects_empty_store_ownership() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("state.json"),
            br#"{"covered":["id"],"calls":[],"second":{"id":1},"second_stores":{"id":[]}}"#,
        )
        .unwrap();
        assert!(State::load(dir.path()).is_err());
    }
}
