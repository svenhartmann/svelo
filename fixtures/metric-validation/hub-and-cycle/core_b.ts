// Source: MacCormack et al. Core-Periphery & Fontana et al. (Arcan, ICSME 2016).
// Cyclic core member core_b <-> core_a (lands in core_periphery.core >= 2).
import { coreA } from "./core_a";

export function coreB(depth: number): number {
  return depth <= 0 ? 2 : coreA(depth - 1);
}
