import { describe, expect, it } from "vitest";
import {
  COST_MODEL_BOUNDS,
  type CostModelIntFieldKey,
} from "../engine/buildProfile";
import { TRANSLATIONS } from "../i18n";
import { COST_MODEL_GROUPS, COST_MODEL_TOTAL_PARAMS } from "./CostModelPanel";

describe("CostModelPanel metadata", () => {
  it("covers every CostModelIntFieldKey exactly once across 20 logical rows", () => {
    const seen: CostModelIntFieldKey[] = [];
    for (const group of COST_MODEL_GROUPS) {
      expect(group.rows.length).toBeGreaterThan(0);
      for (const row of group.rows) {
        if (row.kind === "int") {
          seen.push(row.field);
        } else {
          seen.push(row.numField, row.denField);
        }
      }
    }

    const expected = Object.keys(COST_MODEL_BOUNDS).sort();
    expect([...seen].sort()).toEqual(expected);
    expect(new Set(seen).size).toBe(expected.length);
    expect(COST_MODEL_TOTAL_PARAMS).toBe(20);
  });

  it("uses valid EN and ZH translation keys for all groups and rows", () => {
    for (const group of COST_MODEL_GROUPS) {
      expect(TRANSLATIONS.en[group.titleKey]).toBeTruthy();
      expect(TRANSLATIONS.zh[group.titleKey]).toBeTruthy();
      for (const row of group.rows) {
        expect(TRANSLATIONS.en[row.labelKey]).toBeTruthy();
        expect(TRANSLATIONS.zh[row.labelKey]).toBeTruthy();
        expect(TRANSLATIONS.en[row.tipKey]).toBeTruthy();
        expect(TRANSLATIONS.zh[row.tipKey]).toBeTruthy();
      }
    }
  });
});
