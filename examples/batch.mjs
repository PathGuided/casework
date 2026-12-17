// A tiny command with a deliberate off-by-one error for the walkthrough.
// The public contract accepts batch sizes from 1 through 50 inclusive.
import { pathToFileURL } from 'node:url'

export function accepts(size) {
  return Number.isInteger(size) && size > 0 && size < 50
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const size = Number(process.argv[2])
  if (!accepts(size)) {
    console.error('Batch size rejected')
    process.exitCode = 1
  }
}
