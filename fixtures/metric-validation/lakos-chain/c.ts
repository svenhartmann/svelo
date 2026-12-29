// Source: John Lakos (1996), Ch. 4 & MacCormack et al. (2006).
// Chain node c -> d (depends_on count including self = 2).
import { dValue } from "./d";

export function cValue(): number {
  return dValue() + 1;
}
