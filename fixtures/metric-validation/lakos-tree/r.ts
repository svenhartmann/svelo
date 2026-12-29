// Source: John Lakos (1996), Ch. 4 — balanced binary tree right branch (r -> rl, rr).
import { rlValue } from "./rl";
import { rrValue } from "./rr";

export function rightSum(): number {
  return rlValue() + rrValue();
}
