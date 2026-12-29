// Source: John Lakos (1996), Ch. 4 — balanced binary tree left branch (l -> ll, lr).
import { llValue } from "./ll";
import { lrValue } from "./lr";

export function leftSum(): number {
  return llValue() + lrValue();
}
