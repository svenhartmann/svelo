// Source: John Lakos (1996), Ch. 4 & MacCormack et al. (2006).
// Chain node b -> c (depends_on count including self = 3).
import { cValue } from "./c";

export function bValue(): number {
  return cValue() + 1;
}
