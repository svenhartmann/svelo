// Source: John Lakos, "Large-Scale C++ Software Design" (1996), Ch. 4;
// MacCormack et al. (2006). Balanced binary tree N=7: CCD=17, ACD=17/7, NCCD=1.0, PC=17/49.
import { leftSum } from "./l";
import { rightSum } from "./r";

export function rootSum(): number {
  return leftSum() + rightSum();
}
