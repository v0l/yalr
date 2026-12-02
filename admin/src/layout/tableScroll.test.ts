import { expect, test } from 'bun:test'
import { Glob } from 'bun'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'

const root = join(import.meta.dir, '..')

function unwrappedTables(source: string): number[] {
  const tokens = /<div\b[^>]*?(\/?)>|<\/div>|<table\b/gs
  const stack: boolean[] = []
  const bad: number[] = []
  for (const m of source.matchAll(tokens)) {
    const text = m[0]
    if (text === '</div>') {
      stack.pop()
    } else if (text.startsWith('<table')) {
      if (!stack.some(Boolean)) bad.push(source.slice(0, m.index).split('\n').length)
    } else if (m[1] !== '/') {
      stack.push(text.includes('overflow-x-auto'))
    }
  }
  return bad
}

test('every table sits inside an overflow-x-auto container', () => {
  const failures: string[] = []
  for (const file of new Glob('**/*.tsx').scanSync(root)) {
    const source = readFileSync(join(root, file), 'utf8')
    for (const line of unwrappedTables(source)) failures.push(`${file}:${line}`)
  }
  expect(failures).toEqual([])
})
