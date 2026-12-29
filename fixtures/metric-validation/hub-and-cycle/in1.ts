// Source: Fontana et al. (Arcan, ICSME 2016) — pure source in1 -> hub (must not be hub-like).
import { hubDispatch } from "./hub";

export function in1(): number {
  return hubDispatch() + 1;
}
