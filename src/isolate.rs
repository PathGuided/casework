// Group testing requires an OR of independent failures. A failing group is
// never itself evidence against a particular unit. Always test the singleton.
use crate::engine::{Failure, Input, Outcome, confirm, start_controlled};
use anyhow::{Result, ensure};
use serde_json::json;
use std::{collections::HashSet, time::Instant};

pub fn validate(units: &[String], probes: usize) -> Result<(), String> {
    if !(1..=128).contains(&units.len()) || !(1..=10_000).contains(&probes) {
        return Err("use 1–128 units and 1–10000 probes".into());
    }
    let mut seen = HashSet::new();
    for unit in units {
        if unit.is_empty()
            || unit.len() > 64
            || unit.trim() != unit
            || unit.contains(',')
            || unit.chars().any(char::is_control)
        {
            return Err("use unit names of 1–64 bytes without commas, control characters or surrounding spaces".into());
        }
        if !seen.insert(unit) {
            return Err(format!("duplicate unit {unit:?}, list each unit once"));
        }
    }
    Ok(())
}

pub struct Report {
    pub probes: usize,
    pub passing: Vec<Vec<String>>,
    pub unresolved: Vec<String>,
    pub failures: Vec<Failure>,
}

struct Search {
    probes: usize,
    passing: Vec<Vec<String>>,
    unresolved: Vec<String>,
    suspects: Vec<(String, String)>,
}

fn search(
    units: &[String],
    budget: usize,
    mut check: impl FnMut(&[String]) -> Result<Option<String>>,
) -> Result<Search> {
    let mut result = Search {
        probes: 0,
        passing: vec![],
        unresolved: units.to_vec(),
        suspects: vec![],
    };
    // A nonzero prefix is expected to contain a failure. Narrow it by
    // testing its left half, keeping untested siblings for later rounds.
    let mut failing_prefix = 0;
    while !result.unresolved.is_empty() && result.probes < budget {
        let size = match failing_prefix {
            0 => result.unresolved.len(),
            1 => 1, // Confirm even a singleton inferred by exclusion.
            n => n / 2,
        };
        result.probes += 1;
        match check(&result.unresolved[..size])? {
            Some(reason) if size == 1 => {
                result.suspects.push((result.unresolved.remove(0), reason));
                failing_prefix = 0;
            }
            Some(_) => failing_prefix = size,
            None => {
                ensure!(
                    failing_prefix != 1,
                    "a group failed but its parts passed, check for interacting units or unstable results"
                );
                result
                    .passing
                    .push(result.unresolved.drain(..size).collect());
                if failing_prefix > 0 {
                    failing_prefix -= size;
                }
            }
        }
    }
    Ok(result)
}

pub fn run(
    command: &[String],
    units: &[String],
    probes: usize,
    replay: Option<&Input>,
    end: Instant,
) -> Result<Outcome> {
    validate(units, probes).map_err(anyhow::Error::msg)?;
    let control = json!([]);
    if let Some(input) = replay {
        ensure!(
            matches!(input, Input::Units(names) if names.len() == 1 && units.contains(&names[0])),
            "invalid isolated unit"
        );
        let mut adapter = start_controlled(command, end, &control)?;
        let observed = adapter.check(json!(input))?;
        adapter.finish()?;
        let failure = observed
            .map(|reason| confirm(command, end, &control, input.clone(), reason))
            .transpose()?;
        return Ok(Outcome::Single {
            cases: 2,
            failure,
            digest: None,
        });
    }
    let mut adapter = start_controlled(command, end, &control)?;
    let found = search(units, probes, |pool| adapter.check(json!(pool)))?;
    adapter.finish()?;
    let mut failures = Vec::new();
    for (unit, reason) in found.suspects {
        failures.push(confirm(
            command,
            end,
            &control,
            Input::Units(vec![unit]),
            reason,
        )?);
    }
    Ok(Outcome::Pools(Report {
        probes: found.probes,
        passing: found.passing,
        unresolved: found.unresolved,
        failures,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    // cargo test --locked isolate
    #[test]
    fn isolate_all_pairs_of_sixteen_including_adjacent_failures() {
        let units: Vec<_> = (0..16).map(|i| format!("U_{i}")).collect();
        for a in 0..16 {
            for b in a + 1..16 {
                let bad = [&units[a], &units[b]];
                let found = search(&units, 13, |pool| {
                    Ok(bad
                        .iter()
                        .any(|id| pool.contains(id))
                        .then(|| pool.join(",")))
                })
                .unwrap();
                assert!(found.unresolved.is_empty());
                for (unit, reason) in &found.suspects {
                    assert_eq!(unit, reason, "use the individual witness");
                }
                assert_eq!(
                    found.suspects.iter().map(|(id, _)| id).collect::<Vec<_>>(),
                    bad
                );
                assert_eq!(
                    found.passing.iter().flatten().collect::<Vec<_>>(),
                    units
                        .iter()
                        .filter(|id| !bad.contains(id))
                        .collect::<Vec<_>>()
                );
            }
        }
    }
}
