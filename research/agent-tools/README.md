# What can an agent conclude from a passing check?

**Give replay a distinct success message and a direct route back to the original check.** In a two-defect example the agent could see `passed` three times for three different reasons. The first search missed both defects (4/8 combinations), a replay after one repair covered only the control and saved case (2/8), and the final search after both repairs covered the grid (8/8).

This is an offline study of [Casework 992a9cf](https://github.com/PathGuided/casework/tree/992a9cfbae8867974016f9d199a7b8da37efb45a). It tests the evidence available to an agent. Whether agents use it to deliver better patches remains an open question.

## Five uses for Casework

The [adapter](adapter.mjs) varies the [preview example](../../examples/preview.mjs). A preview should discard invalid rows and retain up to 100 valid rows. The grid crosses 1 or 100 valid rows, 0 or 1 invalid row and placement at the front or back. The first value on each axis supplies the control. Placement has no effect without an invalid row, so eight input combinations include repeated row sequences.

| Method | Observation | Decision |
| --- | --- | --- |
| Factorial design | Control plus one change at a time missed both ordering faults. Allowing all eight combinations exposed both. | Use named combinations for small interacting rules. Check the search budget before claiming coverage. |
| Experimental isolation | Integer reduction on 0–1024 returned 37 for a rule failing from 37 upward. It still returned 37 with an extra isolated failure at 7. | Report a reduced witness. Claim a minimum only with additional evidence such as monotonicity. |
| Metamorphic testing | Comparing the count before and after inserting an invalid row caught three faults. Both sides agreed on a wrong cap of 99. | Pair a relation with an independently known answer at the boundary. Keep the relation in the adapter. |
| Reproduction and falsification | A stable counterexample reproduced 3/3. Changing only the reason between processes produced `inconclusive` and no new saved case. One repair passed replay and failed the next search. | Separate unstable evidence, reproduced failure, successful replay and successful search. Rerun the search after replay. |
| Reliability under faults | Four injected defects distinguish the checks below. The clean implementation passed every plan. | Use this technique to test the checks themselves before spending model calls. Keep clean controls, surviving faults and execution problems visible. |

### Which faults escaped?

“Detected” means Casework saved a reproducible mismatch. The exact count is `min(valid, 100)`. The insertion rule compares two outputs of the same implementation without knowing the cap.

| Implementation | Exact count, control + singles | Exact count, full budget | Insertion rule, full budget |
| --- | --- | --- | --- |
| Clean | Passed | Passed | Passed |
| Cap at 99 | Detected | Detected | Missed |
| Keep invalid rows | Detected | Detected | Detected |
| Limit before filtering | Missed | Detected | Detected |
| Drop last valid row when invalid row trails | Missed | Detected | Detected |
| Faults detected | 2/4 | 4/4 | 3/4 |

The full budget allows seven searches after the control. A finding stops the search early. Increasing coverage also increases the budget, so this comparison cannot establish which sampling method wins at equal cost. The faults were chosen to exercise these checks. Their detection rates cannot estimate production reliability. Neither count check can detect returning the wrong rows with the right length.

### When to stop repairing

With both ordering defects present, Casework found one valid row followed by an invalid row. Reverting either `invalid` or `trailing` to its control removed this failure. These fields describe a local condition. They do not identify the faulty line or rule out other failures.

After repairing that condition, replay passed. The original search then found 100 valid rows preceded by one invalid row. After the second repair, all eight combinations passed. A useful agent report should preserve each of those facts. Three identical observations can still confirm a mistaken expectation.

## AXI review for agent callers

The [AXI principles](https://github.com/kunchenguid/axi/blob/15742d1e10b0e04949ea830eeea0d9204d5762c9/principles.yaml) guide the interface. These observations describe the tested CLI. The proposed changes below have no effect on runtime behavior.

| Principles | Observed behavior | Recommendation |
| --- | --- | --- |
| 1–2. Output and schema | Default TOON took 511 bytes for the first two-defect finding versus 541 in JSON. Failed replay used 392 versus 420, including newlines. The finding repeats the interaction in `input`, `needed` and `cause`. | Keep the stable fields and short next commands. Measure actual model tokens and successful follow-up actions before removing the explanation. Bytes do not measure token cost. |
| 3. Truncation | A 900-character reason showed 360 characters and a truncation marker. `inspect <id> --full` recovered all 900 in `record.failure.diagnostic`. | Report omitted size and keep the default bounded. |
| 4–5. Aggregates and empty states | Passes include zero failures and combination counts. Fresh state and a state location pointing to a regular file both returned zero saved cases on the home screen. | Distinguish an unusable state directory from an empty history. |
| 6. Errors and exits | Bad flag gave `usage_error` (2). Both a finding and an inconclusive check returned 1. Inspecting an existing failure returned 0 with stored status `failed`. | Branch on command and status. Keep a stable failure reason independent of process IDs and clocks. |
| 7–8. Discovery | No arguments gave live local history, checks and example commands. No session integration was present in this source tree. Two local builds reported 0.1.0 and only one understood combinations. | Probe `casework check combinations --help` before generating a recipe. Keep any session hint opt-in and small. |
| 9–10. Next action and help | Findings offered replay and full inspection. Successful replay exposed `replayOf` and counts but no next command. Subcommand help included the adapter protocol. | Prioritize scope and a next action on successful replay. Preserve the original search command at the call site today. |

The tested revision lacked a `recheck` command. The current [CLI](../../README.md#interpret-the-result) implements the proposal below with the next command in `help`. It reruns the trusted saved recipe with its original budget and seed, then reports actual coverage. The historical byte counts and history access observations above apply to the tested revision.

```text
status: passed
scope: replay
combinations: {run: 2, total: 8}
next: casework recheck <id>
```

For a new search, derive `complete` only from all declared combinations being checked. A seeded integer sample may repeat values. Its case count cannot establish distinct coverage.

## Reproduce

From the repository root with Node.js and Rust installed, build locally or point `CASEWORK_BIN` at an existing matching executable.

```sh
cargo build --locked
CASEWORK_BIN=target/debug/casework node research/agent-tools/evaluate.mjs
```

The [runner](evaluate.mjs) uses a private temporary state directory and removes it on exit. It reports the matrix, reductions, two-defect sequence, unstable confirmation and byte counts. The fixture changes through the environment to simulate a repair while keeping the replay command unchanged. The long reason, unusable state location and installed binary comparison were separate manual probes. No model, session integration or installation is required.
