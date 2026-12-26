// Deliberately faulty variations of examples/preview.mjs for offline evaluation.
import { createInterface } from 'node:readline'

const fault = process.env.PREVIEW_FAULT
const rule = process.argv[2]

function preview(rows) {
  const valid = rows.filter(Boolean)
  switch (fault) {
    case 'clean': return valid.slice(0, 100)
    case 'cap99': return valid.slice(0, 99)
    case 'leak': return rows.slice(0, 100)
    case 'early': return rows.slice(0, 100).filter(Boolean)
    case 'tail': return rows.at(-1) ? valid.slice(0, 100) : valid.slice(0, -1)
    case 'both': return rows.at(-1) ? rows.slice(0, 100).filter(Boolean) : valid.slice(0, -1)
    default: throw new Error('Unknown fixture')
  }
}

function check(input) {
  if (rule === 'threshold' || rule === 'island') {
    return input < 37 && !(rule === 'island' && input === 7)
  }
  const { valid, invalid, trailing } = input
  const base = Array(valid).fill(true)
  const extra = Array(invalid).fill(false)
  const rows = trailing ? base.concat(extra) : extra.concat(base)
  const actual = preview(rows).length
  if (rule === 'insertion') return actual === preview(base).length
  if (rule === 'count') return actual === Math.min(valid, 100)
  throw new Error('Unknown rule')
}

for await (const line of createInterface({ input: process.stdin })) {
  const { id, input } = JSON.parse(line)
  const ok = check(input)
  const reason = process.env.UNSTABLE === 'yes' ? String(process.pid) : 'Unexpected result'
  console.log(JSON.stringify(ok ? { id, ok } : { id, ok, reason }))
}
