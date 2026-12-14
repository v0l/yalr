import { solvePow, type PowChallenge } from './pow'

self.onmessage = (event: MessageEvent<PowChallenge>) => {
  self.postMessage(solvePow(event.data))
}
