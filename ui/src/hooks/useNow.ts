import { useEffect, useState } from "react";
import { clock } from "../stores/clock";

/** The UI clock, refreshed every `intervalMs`. */
export function useNow(intervalMs = 1000): number {
  const [now, setNow] = useState(clock);
  useEffect(() => {
    const id = setInterval(() => setNow(clock()), intervalMs);
    return () => clearInterval(id);
  }, [intervalMs]);
  return now;
}
