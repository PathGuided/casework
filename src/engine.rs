use crate::{
    cli::Recipe,
    fixture::Fixture,
    process::{Adapter, execute},
};
use anyhow::{Context, Result, ensure};
use proptest::{
    strategy::{Strategy, ValueTree},
    test_runner::{Config, RngSeed, TestRunner},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Input {
    Empty,
    Absent,
    #[serde(untagged)]
    Number(i32),
}

#[derive(Serialize, Deserialize)]
pub struct Failure {
    pub input: Input,
    pub expected: Value,
    pub actual: Value,
    pub diagnostic: String,
}

pub struct Outcome {
    pub cases: usize,
    pub failure: Option<Failure>,
    pub digest: Option<String>,
}

fn exit_check(
    command: &[String],
    marker: &str,
    replacement: &str,
    input: Input,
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
        input,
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
    control_input: Input,
    inputs: &[Input],
    replay: Option<Input>,
    mut check: impl FnMut(Input) -> Result<Option<Failure>>,
) -> Result<Outcome> {
    if let Some(case) = replay {
        ensure!(inputs.contains(&case), "invalid replay input");
    }
    control(check(control_input)?)?;
    let mut cases = 1;
    for &input in inputs {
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
            return Ok(Outcome {
                cases,
                failure: Some(failure),
                digest: None,
            });
        }
    }
    Ok(Outcome {
        cases,
        failure: None,
        digest: None,
    })
}

pub fn run(
    recipe: &Recipe,
    replay: Option<Input>,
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
            let mut outcome = command_cases(Input::Empty, &[Input::Absent], replay, |case| {
                let (_dir, copy) = original.make(case == Input::Empty, end)?;
                exit_check(command, "{fixture}", &copy, case, *expect_exit, end)
            })?;
            outcome.digest = Some(original.digest);
            Ok(outcome)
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
                Input::Number(before),
                &[Input::Number(*limit), Input::Number(after)],
                replay,
                |case| {
                    let Input::Number(n) = case else {
                        unreachable!()
                    };
                    let expected = if n > *limit { *over_exit } else { *expect_exit };
                    exit_check(command, "{value}", &n.to_string(), case, expected, end)
                },
            )
        }
        Recipe::Integers {
            min,
            max,
            cases,
            seed,
            ..
        } => {
            ensure!(min < max, "min must be less than max");
            ensure!(
                (1..=10000).contains(cases),
                "cases must be between 1 and 10000"
            );
            let mut adapter = start_controlled(command, end, *min)?;
            let mut runs = 1;
            let mut failing = None;
            if let Some(input) = replay {
                let Input::Number(n) = input else {
                    anyhow::bail!("invalid replay input")
                };
                ensure!(n > *min && n <= *max, "invalid replay range");
                runs += 1;
                if let Some(reason) = adapter.check(n)? {
                    failing = Some((n, reason));
                }
            } else {
                let mut runner = TestRunner::new(Config {
                    rng_seed: RngSeed::Fixed(*seed),
                    failure_persistence: None,
                    ..Default::default()
                });
                let range = (*min + 1)..=*max;
                for i in 0..=*cases {
                    let n = if i == 0 {
                        *max
                    } else {
                        range
                            .new_tree(&mut runner)
                            .map_err(|e| anyhow::anyhow!("{e}"))?
                            .current()
                    };
                    runs += 1;
                    if let Some(mut reason) = adapter.check(n)? {
                        // Keep a passing and a failing endpoint. This reduces a
                        // witness without assuming that the property is monotone.
                        let (mut low, mut high) = (*min, n);
                        while high.abs_diff(low) > 1 {
                            let mid = low.midpoint(high);
                            runs += 1;
                            if let Some(detail) = adapter.check(mid)? {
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
            let failure = if let Some((n, diagnostic)) = failing {
                for _ in 0..2 {
                    let mut fresh = start_controlled(command, end, *min)?;
                    ensure!(
                        fresh.check(n)?.as_deref() == Some(diagnostic.as_str()),
                        "counterexample and reason must reproduce in a fresh adapter"
                    );
                    fresh.finish()?;
                }
                Some(Failure {
                    input: Input::Number(n),
                    expected: json!(true),
                    actual: json!(false),
                    diagnostic,
                })
            } else {
                None
            };
            Ok(Outcome {
                cases: runs,
                failure,
                digest: None,
            })
        }
    }
}

fn start_controlled(command: &[String], end: Instant, min: i32) -> Result<Adapter> {
    let mut worker = Adapter::start(command, end)?;
    if let Some(reason) = worker.check(min)? {
        anyhow::bail!("control {min} failed, check adapter and minimum. {reason}");
    }
    Ok(worker)
}
