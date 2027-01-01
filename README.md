# Casework

Casework is a command-line toolkit that helps large language models check the
software they write. A coding agent supplies a working example and a rule the
software must follow. Casework varies the input, runs the program, and gives
the agent a concrete example it can use to reproduce a failure and verify a fix.

## An example

Suppose a document importer accepts a project with an optional attachments
directory. Every example in the project includes that directory. The importer
passes the existing tests.

An agent can ask Casework to try the same document with an empty attachments
directory and with the directory missing. If the importer rejects the second
copy, the agent gets the exact change that triggered the failure. It can replay
that case after editing the importer and turn it into a regression test.

## Using Casework with a coding agent

Give the agent access to the `casework` executable alongside the project's
usual tools. The agent can use the project's own commands and fixtures, read
a short result, and request details when it needs them. Casework runs locally
and requires no model credentials.

The agent supplies the judgment about which changes are valid. For example,
an importer that **requires** an attachments directory should reject a project
without one. A useful check starts with a rule from the software's contract.

## Quick start

Casework runs on macOS and Linux. Put the `casework` binary on your
`PATH` and run `casework` to see the available checks and recent failures
in the current directory. To build from this repository with stable Rust,
run `cargo install --path . --locked`. Only the person building the binary
needs Rust. The target program uses its own runtime.

### Try it with a coding agent

The [sample command](examples/batch.mjs) has a deliberate bug. With Node.js
available, give the agent the following task from the repository root.

> The batch command accepts integer sizes 1 through 50 inclusive. It exits
> with 0 for valid sizes and 1 otherwise. Run it as `node examples/batch.mjs N`.
> Use the installed `casework` CLI to find a counterexample before editing
> the command. Fix the command, replay the counterexample and recheck the
> boundary. Report the original failing size and the result after the fix.

To try the same check directly, run the following from the repository root.

```sh
casework check boundary --limit 50 -- node examples/batch.mjs '{value}'
```

The first run should report input `50`, expected exit `0`, actual exit `1`
and a case ID. Casework runs the control and the failing example three
times in total before saving a finding. After editing the application, run
`casework replay <id>` from the same directory. A successful replay covers
the saved input and its control. Run `casework recheck <id>` to repeat the
original search and cover all three boundary values after the fix.

### Pick a check

| When the contract says… | Use | Casework tries |
| --- | --- | --- |
| An empty directory can be omitted | `check optional-dir` | Empty as the control, then absent |
| A maximum is inclusive | `check boundary` | One below as the control, then the maximum and one above |
| A property holds over a range | `check integers` | The minimum as the control, then the maximum and seeded samples |
| A group fails if any member fails alone, and passes otherwise | `check isolate` | Split failing groups and confirm each failing unit independently |
| Several rules apply to one input | `check combinations` | The first value of each input as the control, then changes to one input, two inputs and more |

For an importer with an optional directory, start from a small valid example
with that directory empty or absent. The parent directory must exist.

```sh
casework check optional-dir --fixture sample --path attachments \
  --expect-exit 0 -- importer '{fixture}'
```

Casework preserves the fixture's directory name and gives the target a new
copy each time. It rejects links, special files and populated optional
directories. A changed fixture invalidates both replay and recheck. Keep
temporary files and Casework state outside the source fixture.

For both direct checks, `--` separates options from the target executable
and its arguments. Casework substitutes the placeholder directly in the
arguments. It does not invoke a shell. A boundary check expects exit 0 up to
the limit and 1 above it. Override these with `--expect-exit` and `--over-exit`.
Exit checks only measure the exit code. Use an adapter to check returned data.

### Save a recipe or supply a property

`casework run examples/boundary.json` runs the same [boundary check](examples/boundary.json).
The JSON keys match the check name in `kind`, an array of strings in `command`,
and the options with underscores in place of hyphens. Paths are relative to
the working directory. Recipes execute commands, so use only trusted recipes.

The [example adapter](examples/adapter.mjs) checks the batch rule through
a function call. Any language that reads and writes JSON Lines will work.

```sh
casework check integers --min 1 --max 100 --cases 100 --seed 7 \
  -- node examples/adapter.mjs
```

The adapter stays alive across cases. Read one line such as
`{"id":1,"input":12}` and flush a reply such as `{"id":1,"ok":true}` or
`{"id":1,"ok":false,"reason":"unexpected rejection"}`. Echo the numeric ID.
Keep responses under 16 KiB, send logs to stderr and exit 0 on EOF. Each input
must be independent. Use a stable reason for the same input so fresh adapters
can confirm the same failure. If setup fails, exit nonzero so the run is
inconclusive.

Use signed 32-bit bounds and 1–10,000 samples. The default is 100 samples
with seed 1. Repeated values are possible. On a mismatch, Casework bisects
between a passing and a failing input, then checks the reduced example with
two fresh adapters. Disjoint failures can have smaller examples elsewhere.

### Check rules together

Each rule in a contract can pass its own test while the program fails when two
rules apply to the same input. The [sample preview](examples/preview.mjs) must
skip invalid rows and return at most 100 rows. It applies the limit first, so
an invalid row takes the place of a valid one.

```sh
casework check combinations --vary valid=0,1,99,100,101 --vary invalid=0,1 \
  -- node examples/preview.mjs
```

The finding contains the input that failed and the inputs that the failure needs.

```yaml
input:
  valid: 100
  invalid: 1
needed[2]: valid,invalid
```

Give two or more inputs, each with its control value first. The adapter works
as it does for `check integers`, but `input` is an object, as in
`{"id":7,"input":{"valid":100,"invalid":1}}`. A plain signed 64-bit integer such
as `100` is sent as a number. Any other text, such as `archived`, `true` or
`007`, is sent as a string. Values cannot contain commas. In a recipe, write the
same text in an array: `"vary": ["valid=0,100", "invalid=0,1"]`.

Casework changes one input at a time, then two, then more. On a failure it
returns inputs to their control values until no single one can return without
the failure going away. `needed` lists the inputs that still differ from the
control, and `cause` says whether one is enough or they are needed together.
Other combinations can fail for other reasons, so run the check again after a fix.

`--cases` limits the initial search after the control. The default is 100 and
the maximum is 10,000. When the next group of changes would exceed the limit,
Casework samples the remaining combinations to fill the budget. The same
`--seed` selects the same sample.

On failure, Casework can try extra combinations to reduce the failing input.
`combinations.run` counts distinct combinations tested, including the control
and reduction attempts. The two fresh adapters that confirm a failure add
requests without increasing this count. A pass covers all combinations only
when `combinations.run` equals `combinations.total`.

### Isolate independent failures

Use `check isolate` when the adapter can run a subset of independent checks in
one request. A group must fail exactly when one or more members fail alone.
For example, [the preference reader](examples/isolate.mjs) incorrectly uses
defaults for saved values of `false` and `0`.

```sh
casework check isolate --units theme,zoom,autosave,locale,volume,tabs,wrap,font \
  -- node examples/isolate.mjs
```

The adapter receives `{"id":1,"input":[]}` as a passing control. Each later
input is an array of unit names. Use the same JSON Lines responses as
`check integers`. Run each request from the same starting state. On failure,
return a stable diagnostic that explains the violated rule.

Casework checks the full group, splits failing groups and tests suspected units
individually. It restarts the search on the remaining units after each finding.
Read these fields before editing.

- `isolated` gives each failing unit, diagnostic and saved case ID. The example
  finds `autosave` and `volume`. Each failed alone in three adapter processes.
  Try changing `||` to `??` in the reader. Use `casework replay <id>` for one
  finding and `casework recheck <id>` on either ID for the whole search.
- `passingPools` lists groups that passed together. This only supports leaving
  their members alone under the independence assumption. Interacting failures
  can hide inside a passing group. If units can mask or trigger each other,
  use `check combinations` with the relevant inputs instead.
- `unresolved` lists units still open when the search budget runs out. The
  status is `failed` if a failure was confirmed and `inconclusive` otherwise.
  Increase `--probes` or check these units separately. A contradiction during
  splitting or confirmation also gives an inconclusive result.

Use 1–128 unique names of up to 64 bytes each, without commas, control
characters or surrounding spaces. A JSON recipe uses `"kind":"isolate"` and
`"units":["parse","sort","export"]`. The optional `probes` limit defaults to 64
and accepts 1–10,000. In a search result, `probes` counts nonempty requests,
`cases` includes the initial control and `requests` also counts two fresh
control-and-witness pairs per finding. Sparse failures can take fewer search
probes than checking every unit. Include confirmations and startup costs when
comparing total work.

### Interpret the result

| Status | Exit | Meaning |
| --- | --- | --- |
| `passed` | 0 | The exercised cases met the stated expectation. |
| `failed` | 1 | A mismatch reproduced. Inspect the input and verify the expectation. |
| `inconclusive` | 1 | The control failed, results varied, or execution could not finish. |
| `usage_error` | 2 | Fix the command syntax. |

Read `scope` alongside `status` on a pass or a finding.

| Scope | Inputs exercised |
| --- | --- |
| `replay` | The control and one saved counterexample. Follow the suggested `casework recheck <id>` after a pass. |
| `complete` | Both directory variants, all three boundary inputs or every combination in the declared grid. |
| `pooled` | Each unit appears in a passing group or failed alone. Only the listed groups were checked for passes. |
| `singleton` | An inspected isolation record describes one failing unit. Recheck to see current group coverage. |
| `sampled` | A passing integer search or a passing subset of combinations. Integer draws may repeat. |
| `partial` | The search stopped at a failure or exhausted its budget before resolving every unit. |

Recheck uses the saved recipe, including its case budget and seed. A recheck
can still sample inputs or stop at a failure. Its result identifies the original
case in `recheckOf`. A different failure gets its own ID. The original case
remains available for replay.

Default output uses compact [TOON](https://toonformat.dev/). Use `--json`
before `--` for automation. The `cases` count includes controls and reduction
attempts in the first run, excluding confirmation runs. Use
`casework inspect <id> --full` to read the saved command and diagnostic
without executing it. Inspection exits 0 on success and shows the original
finding. Use `--timeout-ms` to change the 10-second execution budget for the
whole check, up to 300 seconds. Each command has `--help`.

## Local data and execution

Casework runs trusted commands with your environment and working directory.
Fixture copying protects the input passed through `{fixture}`. The target
still has your normal permissions. Run untrusted code in a separate sandbox.

Saved failures include the command, arguments, input, fixture digest when
applicable, and diagnostic text. The runner retains up to 8 KiB per output
stream for exit checks. Avoid secrets in arguments or output. Records are
scoped to the working directory under `$CASEWORK_HOME`, defaulting to
`$XDG_STATE_HOME/casework` or `$HOME/.local/state/casework`. For an ephemeral
session set `CASEWORK_HOME` to an absolute private scratch directory and
remove it when finished. With no arguments, a missing history directory gives
zero saved cases. An unreadable directory gives `inconclusive`.

Replay and recheck execute the saved command with the current program and
environment. Only run trusted cases. Both require the same Casework version.
The timeout applies per invocation. Pass `--timeout-ms` again to override it.

## Edit and group JSON records

Use `casework edit` when several records need the same setting. It previews a
plan without writing anything. Export always creates a new file. Use
`casework group` to count identical records before investigating a repeated
failure. These data commands accept a JSON array of objects with string values.
Each input file and the exported inventory must fit in 256 KiB.

Start with `casework columns rows.json` to see field names and distinct
values. It shows up to 16 fields and eight values per field in sorted order,
stopping before a field name over 128 bytes and skipping values over 64 bytes.
Check `omittedColumns` and each field's `omitted` count. Use `--full` to
remove those limits. Read the original rows when the task depends on which
values occur together. Like grouping, this displays actual data.

For example, save this array as `rows.json`.

```json
[
  {"env":"stable","ring":"gold","image":"app-24"},
  {"env":"test","ring":"blue","image":"app-23"},
  {"env":"test","ring":"gold","image":"app-22"}
]
```

Save this plan as `plan.json` to copy the image from row 1 to test records
outside the gold ring. Use `"value":"app-24"` in place of `"from"` for a
literal.

```json
{
  "field": "image",
  "from": {"row": 1, "field": "image"},
  "select": [{"where": {"env": ["test"]}, "except": {"ring": ["gold"]}}]
}
```

```sh
casework edit rows.json --plan plan.json
# Use the snapshot from the preview after checking the affected rows.
casework edit rows.json --plan plan.json --snapshot "$SNAPSHOT" --output next.json
casework group next.json --full
```

The preview reports one match, one change and row 2. Each clause matches
all keys and any listed exact string per key. An empty map matches every
row. Exclusions apply only to their own clause. Matching any remaining
clause selects the row once. All rows must have the same fields. All reads
use the original inventory. Invalid fields, duplicate keys, empty choices
and an unknown source reject the plan.

The preview lists up to five changed row numbers, starting at 1. Use
`--full` for all changed numbers. Review zero matches and unexpectedly
large counts before export. A snapshot identifies the exact input and
plan bytes. Even a formatting change requires another preview. Export
preserves array order and writes compact JSON with sorted object keys.
The snapshot guards against stale input. The caller still decides whether
the requested change is correct and whether to adopt the new file.

Grouping preserves first occurrence order and compares every key and value.
The default shows up to five groups, stopping before any row over 512
serialized bytes. Check `omitted` before using the counts. Use `--full`
to get every group. Group output includes record contents, so only use
records appropriate for the current context.

Data commands exit 0 with `columns`, `preview`, `exported` or `grouped` and 2 on error.
Use `--json` when parsing results programmatically.

## Latency budgets and deterministic security scans

Casework also provides two zero-setup evaluation commands whose `--json` outputs
feed directly into `@pathguided/verification-planning` multi-modal receipts:

```sh
# Measure p50/p95/p99 latency against explicit budgets and an optional baseline
casework --json latency --samples 20 --warmup 2 --p95-ms 150 \
  --baseline main-latency.json -- node bench.mjs

# Scan source files for hardcoded secrets, disabled TLS verification, and risky sinks
casework --json security --root . --fail-on high
```

`casework latency` runs the command directly (no shell) across warmup and measured
iterations, computes exact percentiles (`minMs`, `meanMs`, `p50Ms`, `p95Ms`,
`p99Ms`, `maxMs`), compares against `--baseline`, and exits 1 if any sample exits
unexpectedly or exceeds a configured budget.

`casework security` scans UTF-8 source files under `--root` (or `--files`),
redacts matched secret literals before printing excerpts, supports auditable inline
`casework-ignore: <rule-id>` comments (reported in `ignoredCount`), and exits 1
whenever any finding meets or exceeds `--fail-on`.

## Research

The [agent tool evaluation](research/agent-tools/README.md) demonstrates how a
partial repair can pass replay while a second defect remains. It compares
three checks on four seeded defects and reviews the CLI against AXI.

## License

[MIT](LICENSE)
