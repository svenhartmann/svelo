// Source: Fontana et al. (Arcan, ICSME 2016) — pure source in3 -> hub (must not be hub-like).
import { hubDispatch } from "./hub";

export function in3(): number {
  return hubDispatch() + 3;
}
