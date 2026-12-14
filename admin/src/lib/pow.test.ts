import { describe, expect, test } from 'bun:test'
import { sha256 } from '@noble/hashes/sha2.js'
import { leadingZeroBits, solvePow } from './pow'

describe('proof of work', () => {
  test('counts leading zero bits across bytes', () => {
    expect(leadingZeroBits(new Uint8Array([0, 0, 0x10, 0xff]))).toBe(19)
    expect(leadingZeroBits(new Uint8Array([0x80]))).toBe(0)
    expect(leadingZeroBits(new Uint8Array([0, 0]))).toBe(16)
  })

  test('a solution has the asked number of zero bits and starts with the challenge', () => {
    const solution = solvePow({ challenge: 'v1.1.12.abc.def', difficulty: 12 })
    expect(solution.startsWith('v1.1.12.abc.def:')).toBe(true)
    expect(leadingZeroBits(sha256(new TextEncoder().encode(solution)))).toBeGreaterThanOrEqual(12)
  })
})
