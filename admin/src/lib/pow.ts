import { sha256 } from '@noble/hashes/sha2.js'

export interface PowChallenge {
  challenge: string
  difficulty: number
}

export function leadingZeroBits(digest: Uint8Array): number {
  let bits = 0
  for (const byte of digest) {
    if (byte === 0) {
      bits += 8
      continue
    }
    return bits + Math.clz32(byte) - 24
  }
  return bits
}

export function solvePow({ challenge, difficulty }: PowChallenge): string {
  const encoder = new TextEncoder()
  for (let n = 0; ; n++) {
    const candidate = `${challenge}:${n}`
    if (leadingZeroBits(sha256(encoder.encode(candidate))) >= difficulty) return candidate
  }
}
