// Each editor preference is independent. Use the default only when a
// preference is absent. The reader deliberately mishandles false and zero.
import { createInterface } from 'node:readline'

const defaults = {
  theme: 'light', zoom: 100, autosave: true, locale: 'en',
  volume: 50, tabs: 4, wrap: false, font: 'mono'
}
const saved = {
  theme: 'dark', zoom: 125, autosave: false, locale: 'fr',
  volume: 0, tabs: 2, wrap: true, font: 'serif'
}

function readPreference(name) {
  return saved[name] || defaults[name]
}

for await (const line of createInterface({ input: process.stdin })) {
  const { id, input } = JSON.parse(line)
  const failed = input.filter(name => {
    if (!Object.hasOwn(saved, name)) throw new Error(`Unknown preference ${name}`)
    return readPreference(name) !== saved[name]
  })
  const ok = failed.length === 0
  console.log(JSON.stringify(ok ? { id, ok } : {
    id, ok, reason: 'A saved preference was replaced by its default'
  }))
}
