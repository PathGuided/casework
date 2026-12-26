// Run with a private state directory so the study cannot alter an agent's cases.
import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

const adapter = fileURLToPath(new URL('./adapter.mjs', import.meta.url))
const home = mkdtempSync(join(tmpdir(), 'casework-probe-'))
const axes = ['--vary', 'valid=1,100', '--vary', 'invalid=0,1', '--vary', 'trailing=0,1']
const target = rule => ['--', process.execPath, adapter, rule]
const grid = (rule, limit) => ['check', 'combinations', ...axes, '--cases', String(limit), ...target(rule)]

function invoke(args, fault = 'clean', options = {}) {
  const flags = options.compact ? [] : ['--json']
  const run = spawnSync(process.env.CASEWORK_BIN || 'casework', [...flags, ...args], {
    encoding: 'utf8', timeout: 15000,
    env: { ...process.env, CASEWORK_HOME: home, PREVIEW_FAULT: fault, UNSTABLE: options.unstable ? 'yes' : 'no' }
  })
  if (run.error) throw run.error
  if (!run.stdout) throw new Error(run.stderr || 'No result')
  const bytes = Buffer.byteLength(run.stdout)
  if (options.compact) return { bytes, exit: run.status }
  const result = JSON.parse(run.stdout)
  const code = { passed: 0, failed: 1, inconclusive: 1, usage_error: 2 }
  assert.equal(run.status, args.length ? code[result.status] : 0, run.stdout)
  if (result.status === 'failed') assert.equal(result.reproduced, '3/3')
  return { ...result, bytes }
}

function study() {
  const start = invoke([])
  assert.equal(start.savedCasesHere, 0)
  assert.ok(start.checks.some(name => name.startsWith('combinations')), 'Build Casework with check combinations')
  const plans = [['count', 3], ['count', 7], ['insertion', 7]]
  const rows = {}
  for (const fault of ['clean', 'cap99', 'leak', 'early', 'tail']) {
    rows[fault] = plans.map(([rule, limit]) => {
      const result = invoke(grid(rule, limit), fault)
      assert.ok(['passed', 'failed'].includes(result.status), result.error)
      return result.status
    })
  }
  const reductions = ['threshold', 'island'].map(rule => {
    const result = invoke(['check', 'integers', '--min', '0', '--max', '1024',
      '--cases', '20', '--seed', '7', ...target(rule)])
    assert.equal(result.status, 'failed')
    return result.input
  })

  const args = grid('count', 7)
  const limited = invoke(grid('count', 3), 'both')
  assert.equal(limited.status, 'passed')
  const first = invoke(args, 'both')
  assert.equal(first.status, 'failed')
  const replay = ['replay', first.id]
  const before = invoke(replay, 'both')
  assert.equal(before.status, 'failed')
  const remaining = first.input.trailing ? 'early' : 'tail'
  const partial = invoke(replay, remaining)
  const second = invoke(args, remaining)
  const repaired = invoke(args)
  assert.equal(partial.status, 'passed')
  assert.equal(second.status, 'failed')
  assert.equal(repaired.status, 'passed')

  const saved = invoke([]).savedCasesHere
  const unstable = invoke(args, 'both', { unstable: true })
  assert.equal(unstable.status, 'inconclusive')
  assert.equal(invoke([]).savedCasesHere, saved)
  const misuse = invoke(['--unknown'])
  assert.equal(misuse.status, 'usage_error')

  const sizes = [args, replay].map(command => {
    const compact = invoke(command, 'both', { compact: true })
    assert.equal(compact.exit, 1)
    return { toon: compact.bytes, json: invoke(command, 'both').bytes }
  })
  return {
    version: start.version, plans, rows, reductions, limited: limited.combinations,
    first: first.input, before: before.status,
    partial: partial.combinations, remaining: second.input, repaired: repaired.combinations,
    unstable: unstable.status, failureBytes: sizes[0], replayFailureBytes: sizes[1]
  }
}

try {
  console.log(JSON.stringify(study(), null, 2))
} finally {
  rmSync(home, { recursive: true, force: true })
}
