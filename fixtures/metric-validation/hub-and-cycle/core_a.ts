// Source: MacCormack et al. Core-Periphery & Fontana et al. (Arcan, ICSME 2016).
// Cyclic core member core_a <-> core_b (lands in core_periphery.core >= 2).
import { coreB } from "./core_b";

export function coreA(depth: number): number {
  return depth <= 0 ? 1 : coreB(depth - 1);
}
