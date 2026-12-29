// Source: John Lakos, "Large-Scale C++ Software Design" (1996), Ch. 4;
// Alan MacCormack et al., Management Science 52(7) (2006).
// Linear chain N=4 (a -> b -> c -> d): CCD=10, ACD=2.5, PC_global=10/16=0.625.
import { bValue } from "./b";

export function aValue(): number {
  return bValue() + 1;
}
