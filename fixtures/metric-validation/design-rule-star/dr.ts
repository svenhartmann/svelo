// Source: Mo, Cai, Kazman et al. (ICSE 2016) "Decoupling Level" &
// MacCormack, Baldwin, Rusnak "Core-Periphery".
// Design-rule star sink (dr): DL = 4/5 + 1/25 = 0.84, core_periphery.shared = 1.
export interface DesignRule {
  readonly version: number;
}

export const DESIGN_RULE_VERSION = 1;
