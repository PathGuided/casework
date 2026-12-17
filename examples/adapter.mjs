// One newline-terminated response per input, then a clean exit on EOF.
import { createInterface } from 'node:readline'
import { accepts } from './batch.mjs'

for await (const line of createInterface({ input: process.stdin })) {
  const { id, input } = JSON.parse(line)
  const expected = input >= 1 && input <= 50
  const ok = accepts(input) === expected
  console.log(JSON.stringify(ok ? { id, ok } : {
    id, ok, reason: 'The batch size must be in the inclusive range 1 to 50'
  }))
}
