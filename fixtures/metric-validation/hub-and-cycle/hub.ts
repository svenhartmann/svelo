// Source: Fontana et al., "Automatic Detection of Instability Architectural Smells"
// (Arcan, ICSME 2016). Hub-Like Dependency: fan_in = 3 (in1..in3), fan_out = 3 (out1..out3).
import { out1 } from "./out1";
import { out2 } from "./out2";
import { out3 } from "./out3";

export function hubDispatch(): number {
  return out1() + out2() + out3();
}
