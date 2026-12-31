/**
 * The UI's clock for wait times, elapsed times, and the stalled check.
 * A fixture fast-forward advances it by the delays it skips, so a replayed
 * run shows the same times it would have shown live.
 */
let skew = 0;

export function clock(): number {
  return Date.now() + skew;
}

export function advanceClock(ms: number): void {
  skew += ms;
}

export function resetClock(): void {
  skew = 0;
}
