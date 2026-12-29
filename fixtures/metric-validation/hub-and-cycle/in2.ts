// Source: Fontana et al. (Arcan, ICSME 2016) — pure source in2 -> hub (must not be hub-like).
import { hubDispatch } from "./hub";

export function in2(): number {
  return hubDispatch() + 2;
}
