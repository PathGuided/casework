use crate::{
    cli::{Recipe, Vary, combinations},
    fixture::Fixture,
    process::{Adapter, execute},
};
use anyhow::{Context, Result, ensure};
use proptest::{
    strategy::{Strategy, ValueTree},
    test_runner::{Config, RngSeed, TestRunner},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{collections::HashSet, time::Instant};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Input {
    Empty,
    Absent,
    #[serde(untagged)]
    Number(i32),
    #[serde(untagged)]
    Values(Map<String, Value>),
    #[serde(untagged)]
    Units(Vec<String>),
}

#[derive(Serialize, Deserialize)]
pub struct Failure {
    pub input: Input,
    pub expected: Value,
    pub actual: Value,
    pub diagnostic: String,
}

pub enum Outcome {
    Single {
        cases: usize,
        failure: Option<Failure>,
        digest: Option<String>,
    },
    Pools(crate::isolate::Report),
}

fn exit_check(
    command: &[String],
    marker: &str,
    replacement: &str,
    input: &Input,
    expected: u8,
    end: Instant,
) -> Result<Option<Failure>> {
    ensure!(
        command[1..].iter().any(|arg| arg.contains(marker)),
        "place {marker} in an argument after the executable"
    );
    let mut argv = command.to_vec();
    for arg in &mut argv[1..] {
        *arg = arg.replace(marker, replacement);
    }
    let (actual, diagnostic) = execute(&argv, end)?;
    Ok((actual != expected).then(|| Failure {
        input: input.clone(),
        expected: json!(expected),
        actual: json!(actual),
        diagnostic,
    }))
}

fn control(result: Option<Failure>) -> Result<()> {
    if let Some(f) = result {
        anyhow::bail!(
            "control {:?} failed (expected {}, got {}). Check the fixture and command. {}",
            f.input,
            f.expected,
            f.actual,
            f.diagnostic.chars().take(300).collect::<String>()
        );
    }
    Ok(())
}

fn command_cases(
    control_input: &Input,
    inputs: &[Input],
    digest: Option<String>,
    replay: Option<&Input>,
    mut check: impl FnMut(&Input) -> Result<Option<Failure>>,
) -> Result<Outcome> {
    if let Some(case) = replay {
        ensure!(inputs.contains(case), "invalid replay input");
    }
    control(check(control_input)?)?;
    let mut cases = 1;
    for input in inputs {
        if replay.is_some_and(|v| v != input) {
            continue;
        }
        cases += 1;
        if let Some(failure) = check(input)? {
            for _ in 0..2 {
                control(check(control_input)?)?;
                let other = check(input)?.context("inconsistent failure, a fresh run passed")?;
                ensure!(
                    other.actual == failure.actual,
                    "inconsistent failure, exit codes differ"
                );
            }
            return Ok(Outcome::Single {
                cases,
                failure: Some(failure),
                digest,
            });
        }
    }
    Ok(Outcome::Single {
        cases,
        failure: None,
        digest,
    })
}

pub fn run(
    recipe: &Recipe,
    replay: Option<&Input>,
    expected_digest: Option<&str>,
    end: Instant,
) -> Result<Outcome> {
    let command = recipe.command();
    ensure!(
        command.first().is_some_and(|s| !s.is_empty()),
        "provide a command after --"
    );
    match recipe {
        Recipe::OptionalDir {
            fixture,
            path,
            expect_exit,
            ..
        } => {
            let original = Fixture::capture(fixture, path, end)?;
            if let Some(digest) = expected_digest {
                ensure!(
                    digest == original.digest,
                    "fixture changed since capture, run a fresh check"
                );
            }
            command_cases(
                &Input::Empty,
                &[Input::Absent],
                Some(original.digest.clone()),
                replay,
                |case| {
                    let (_dir, copy) = original.make(*case == Input::Empty, end)?;
                    exit_check(command, "{fixture}", &copy, case, *expect_exit, end)
                },
            )
        }
        Recipe::Boundary {
            limit,
            expect_exit,
            over_exit,
            ..
        } => {
            let before = limit
                .checked_sub(1)
                .context("limit must have an i32 predecessor")?;
            let after = limit
                .checked_add(1)
                .context("limit must have an i32 successor")?;
            command_cases(
                &Input::Number(before),
                &[Input::Number(*limit), Input::Number(after)],
                None,
                replay,
                |case| {
                    let Input::Number(n) = case else {
                        unreachable!()
                    };
                    let expected = if n > limit { *over_exit } else { *expect_exit };
                    exit_check(command, "{value}", &n.to_string(), case, expected, end)
                },
            )
        }
        Recipe::Isolate { units, probes, .. } => {
            crate::isolate::run(command, units, *probes, replay, end)
        }
        Recipe::Integers {
            min,
            max,
            cases,
            seed,
            ..
        } => {
            ensure!(min < max, "min must be less than max");
            check_count(*cases)?;
            let mut adapter = start_controlled(command, end, &json!(min))?;
            let mut runs = 1;
            let mut failing = None;
            if let Some(input) = replay {
                let Input::Number(n) = input else {
                    anyhow::bail!("invalid replay input")
                };
                ensure!(*n > *min && *n <= *max, "invalid replay range");
                runs += 1;
                if let Some(reason) = adapter.check(json!(n))? {
                    failing = Some((*n, reason));
                }
            } else {
                let mut runner = seeded(*seed);
                let range = (*min + 1)..=*max;
                for i in 0..=*cases {
                    let n = if i == 0 {
                        *max
                    } else {
                        sample(range.clone(), &mut runner)?
                    };
                    runs += 1;
                    if let Some(mut reason) = adapter.check(json!(n))? {
                        // Keep a passing and a failing endpoint. This reduces a
                        // witness without assuming that the property is monotone.
                        let (mut low, mut high) = (*min, n);
                        while high.abs_diff(low) > 1 {
                            let mid = low.midpoint(high);
                            runs += 1;
                            if let Some(detail) = adapter.check(json!(mid))? {
                                high = mid;
                                reason = detail;
                            } else {
                                low = mid;
                            }
                        }
                        failing = Some((high, reason));
                        break;
                    }
                }
            }
            adapter.finish()?;
            let failure = failing
                .map(|(n, reason)| confirm(command, end, &json!(min), Input::Number(n), reason))
                .transpose()?;
            Ok(Outcome::Single {
                cases: runs,
                failure,
                digest: None,
            })
        }
        Recipe::Combinations {
            vary, cases, seed, ..
        } => {
            let total = combinations(vary).map_err(anyhow::Error::msg)?;
            check_count(*cases)?;
            let plan = match replay {
                Some(input) => vec![saved_case(vary, input)?],
                None => plan(vary, total, *cases as usize, *seed)?,
            };
            let control = json!(control_values(vary));
            let mut adapter = start_controlled(command, end, &control)?;
            let mut ran = HashSet::from([vec![0; vary.len()]]);
            let mut failing = None;
            for case in plan {
                ran.insert(case.clone());
                if let Some(reason) = adapter.check(json!(values(vary, &case)))? {
                    failing = Some(if replay.is_some() {
                        (case, reason)
                    } else {
                        reduce(case, reason, &mut ran, |c| {
                            adapter.check(json!(values(vary, c)))
                        })?
                    });
                    break;
                }
            }
            adapter.finish()?;
            let failure = failing
                .map(|(case, reason)| {
                    let input = Input::Values(values(vary, &case));
                    confirm(command, end, &control, input, reason)
                })
                .transpose()?;
            Ok(Outcome::Single {
                cases: ran.len(),
                failure,
                digest: None,
            })
        }
    }
}

fn check_count(cases: u32) -> Result<()> {
    ensure!(
        (1..=10000).contains(&cases),
        "cases must be between 1 and 10000"
    );
    Ok(())
}

/// A combination holds the position of each input's value. Position 0 is the
/// control value.
type Combination = Vec<usize>;

fn values(vary: &[Vary], case: &[usize]) -> Map<String, Value> {
    vary.iter()
        .zip(case)
        .map(|(input, &i)| (input.name.clone(), input.values[i].clone()))
        .collect()
}

pub fn control_values(vary: &[Vary]) -> Map<String, Value> {
    values(vary, &vec![0; vary.len()])
}

fn saved_case(vary: &[Vary], input: &Input) -> Result<Combination> {
    let Input::Values(saved) = input else {
        anyhow::bail!("invalid replay input")
    };
    let case = vary
        .iter()
        .map(|v| {
            let value = saved.get(&v.name)?;
            v.values.iter().position(|known| known == value)
        })
        .collect::<Option<Combination>>()
        .filter(|case| saved.len() == vary.len() && case.iter().any(|&i| i > 0));
    case.context("invalid replay input")
}

/// List the combinations to try after the control. Those with one changed input
/// come first, then two, and so on while a whole group fits in the limit. Seeded
/// samples of all the remaining combinations use up the limit, so every input
/// can still change when the groups are too large.
fn plan(vary: &[Vary], total: u64, limit: usize, seed: u64) -> Result<Vec<Combination>> {
    let mut plan = Vec::new();
    for changed in 1..=vary.len() {
        let whole_groups = plan.len();
        add_group(vary, changed, limit, &mut Vec::new(), &mut plan);
        if plan.len() > limit {
            plan.truncate(whole_groups);
            break;
        }
    }
    let limit = limit.min(usize::try_from(total - 1).unwrap_or(usize::MAX));
    let mut seen: HashSet<_> = plan.iter().cloned().collect();
    seen.insert(vec![0; vary.len()]);
    let mut runner = seeded(seed);
    while plan.len() < limit {
        let case = vary
            .iter()
            .map(|input| sample(0..input.values.len(), &mut runner))
            .collect::<Result<Combination>>()?;
        if seen.insert(case.clone()) {
            plan.push(case);
        }
    }
    Ok(plan)
}

/// Add each combination with exactly `changed` more changed inputs after
/// `start`. Stop once the plan exceeds the limit.
fn add_group(
    vary: &[Vary],
    changed: usize,
    limit: usize,
    start: &mut Combination,
    plan: &mut Vec<Combination>,
) {
    let left = vary.len() - start.len();
    if plan.len() > limit || changed > left {
        return;
    }
    if left == 0 {
        plan.push(start.clone());
        return;
    }
    let choices = if changed == 0 {
        1
    } else {
        vary[start.len()].values.len()
    };
    for i in 0..choices {
        start.push(i);
        add_group(vary, changed - usize::from(i > 0), limit, start, plan);
        start.pop();
    }
}

/// Return inputs to their control values until no single one can return without
/// the failure going away. Every combination in `ran` other than a failing one
/// has passed, so it needs no second run.
fn reduce(
    mut case: Combination,
    mut reason: String,
    ran: &mut HashSet<Combination>,
    mut check: impl FnMut(&[usize]) -> Result<Option<String>>,
) -> Result<(Combination, String)> {
    let mut i = 0;
    while i < case.len() {
        let mut smaller = case.clone();
        smaller[i] = 0;
        i += 1;
        if ran.insert(smaller.clone())
            && let Some(detail) = check(&smaller)?
        {
            (case, reason) = (smaller, detail);
            // An input that was needed before may not be needed now.
            i = 0;
        }
    }
    Ok((case, reason))
}

fn seeded(seed: u64) -> TestRunner {
    TestRunner::new(Config {
        rng_seed: RngSeed::Fixed(seed),
        failure_persistence: None,
        ..Default::default()
    })
}

fn sample<S: Strategy>(from: S, runner: &mut TestRunner) -> Result<S::Value> {
    let tree = from.new_tree(runner).map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(tree.current())
}

/// Save a failure only when two fresh adapters give the same reason for it.
pub(crate) fn confirm(
    command: &[String],
    end: Instant,
    control: &Value,
    input: Input,
    diagnostic: String,
) -> Result<Failure> {
    for _ in 0..2 {
        let mut fresh = start_controlled(command, end, control)?;
        ensure!(
            fresh.check(json!(input))?.as_deref() == Some(diagnostic.as_str()),
            "counterexample and reason must reproduce in a fresh adapter"
        );
        fresh.finish()?;
    }
    Ok(Failure {
        input,
        expected: json!(true),
        actual: json!(false),
        diagnostic,
    })
}

pub(crate) fn start_controlled(
    command: &[String],
    end: Instant,
    control: &Value,
) -> Result<Adapter> {
    let mut worker = Adapter::start(command, end)?;
    if let Some(reason) = worker.check(control.clone())? {
        anyhow::bail!(
            "control {control} failed, check the adapter and the control input. {reason}"
        );
    }
    Ok(worker)
}
