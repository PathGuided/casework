// An adapter for `check combinations` with a deliberate bug in preview().
// The contract: skip invalid rows, then return at most 100 rows.
import { createInterface } from 'node:readline'

const preview = rows => rows.slice(0, 100).filter(row => row.valid)

for await (const line of createInterface({ input: process.stdin })) {
  const { id, input } = JSON.parse(line)
  const rows = [
    ...Array(input.invalid).fill({ valid: false }),
    ...Array(input.valid).fill({ valid: true })
  ]
  const expected = Math.min(input.valid, 100)
  const actual = preview(rows).length
  const ok = actual === expected
  console.log(JSON.stringify(ok ? { id, ok } : {
    id, ok, reason: `Expected ${expected} rows, got ${actual}`
  }))
}
