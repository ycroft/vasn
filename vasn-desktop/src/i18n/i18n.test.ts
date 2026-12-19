import { afterEach, describe, expect, it, vi } from "vitest";
import type { SpanRoleName } from "../api/types";
import {
  LOCALE_STORAGE_KEY,
  loadInitialLocale,
  roleLabelForLocale,
  SPAN_ROLE_LABELS,
  t,
  TRANSLATIONS,
  type Locale,
  type TranslationKey,
} from "./index";

const ALL_SPAN_ROLES: readonly SpanRoleName[] = [
  "value",
  "opt_bitmap",
  "ext_marker",
  "ext_bitmap_length",
  "ext_bitmap",
  "choice_index",
  "length",
  "align_pad",
  "open_type_length",
  "fragment_length",
  "pdu_pad",
];

function extractPlaceholders(template: string): string[] {
  const matches = template.match(/\{(\w+)\}/g) ?? [];
  return Array.from(new Set(matches)).sort();
}

describe("vasn-desktop i18n", () => {
  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("maintains 100% key parity between en and zh dictionaries", () => {
    const enKeys = Object.keys(TRANSLATIONS.en).sort();
    const zhKeys = Object.keys(TRANSLATIONS.zh).sort();

    expect(enKeys.length).toBeGreaterThan(0);
    expect(zhKeys).toEqual(enKeys);
  });

  it("contains only non-empty trimmed strings in both locales", () => {
    for (const locale of ["en", "zh"] as const satisfies readonly Locale[]) {
      const dict = TRANSLATIONS[locale];
      for (const [key, value] of Object.entries(dict)) {
        expect(typeof value, `${locale}.${key} must be string`).toBe("string");
        expect(
          value.trim().length,
          `${locale}.${key} must be non-empty`,
        ).toBeGreaterThan(0);
      }
    }
  });

  it("preserves identical {placeholder} parameter sets across en and zh", () => {
    const keys = Object.keys(TRANSLATIONS.en) as TranslationKey[];
    for (const key of keys) {
      const enParams = extractPlaceholders(TRANSLATIONS.en[key]);
      const zhParams = extractPlaceholders(TRANSLATIONS.zh[key]);
      expect(zhParams, `Placeholder mismatch for key '${key}'`).toEqual(
        enParams,
      );
    }
  });

  it("substitutes placeholders cleanly in en and zh and defaults to en", () => {
    expect(t("bar.filterRootTypes", { count: 42 })).toBe(
      "Filter 42 root types…",
    );
    expect(t("bar.filterRootTypes", { count: 42 }, "zh")).toBe(
      "筛选 42 个根类型…",
    );

    expect(
      t("inspector.bitPos", { bit: 13, byte: 1, bitInByte: 2 }, "en"),
    ).toBe("Bit #13 (Byte 1 · b2)");
    expect(
      t("inspector.bitPos", { bit: 13, byte: 1, bitInByte: 2 }, "zh"),
    ).toBe("比特 #13（字节 1 · b2）");

    expect(
      t("compiler.compiledBanner", { modules: 3, types: 120, iocSets: 4 }, "en"),
    ).toBe("Compiled 3 modules · 120 types · 4 IOC sets");
    expect(
      t("compiler.compiledBanner", { modules: 3, types: 120, iocSets: 4 }, "zh"),
    ).toBe("已编译 3 个模块 · 120 个类型 · 4 个 IOC 集合");

    // Missing params leave placeholder token intact rather than emitting "undefined"
    expect(t("bar.filterRootTypes", {}, "en")).toBe(
      "Filter {count} root types…",
    );
  });

  it("covers all 11 SpanRoleName values in both en and zh", () => {
    expect(ALL_SPAN_ROLES).toHaveLength(11);
    expect(Object.keys(SPAN_ROLE_LABELS.en).sort()).toEqual(
      [...ALL_SPAN_ROLES].sort(),
    );
    expect(Object.keys(SPAN_ROLE_LABELS.zh).sort()).toEqual(
      [...ALL_SPAN_ROLES].sort(),
    );

    for (const role of ALL_SPAN_ROLES) {
      const enLabel = roleLabelForLocale(role, "en");
      const zhLabel = roleLabelForLocale(role, "zh");

      expect(enLabel.trim().length, `en label for ${role}`).toBeGreaterThan(0);
      expect(zhLabel.trim().length, `zh label for ${role}`).toBeGreaterThan(0);
      expect(enLabel).not.toBe(role);
      expect(zhLabel).not.toBe(role);
      expect(zhLabel).not.toBe(enLabel);
      // Every Chinese role label should include at least one CJK character
      expect(/[\u4e00-\u9fff]/.test(zhLabel), `zh label '${zhLabel}' for ${role}`).toBe(
        true,
      );
    }
  });

  it("loads initial locale from localStorage['vasn-locale'] with 'en' fallback", () => {
    const store = new Map<string, string>();
    vi.stubGlobal("window", {
      localStorage: {
        getItem: (k: string) => store.get(k) ?? null,
        setItem: (k: string, v: string) => store.set(k, v),
      },
    });

    // Unset -> "en"
    expect(loadInitialLocale()).toBe("en");

    // Persisted "zh" -> "zh"
    store.set(LOCALE_STORAGE_KEY, "zh");
    expect(LOCALE_STORAGE_KEY).toBe("vasn-locale");
    expect(loadInitialLocale()).toBe("zh");

    // Persisted "en" -> "en"
    store.set(LOCALE_STORAGE_KEY, "en");
    expect(loadInitialLocale()).toBe("en");

    // Unknown value -> falls back to "en"
    store.set(LOCALE_STORAGE_KEY, "fr");
    expect(loadInitialLocale()).toBe("en");
  });

  it("exposes 2-tier SIMD-First labels and strictly uses 跟踪 (never 追踪) in zh", () => {
    expect(t("compiler.tablePill", { count: 12 }, "en")).toBe("Table: 12");
    expect(t("compiler.unrolledPill", { count: 5 }, "en")).toBe("Unrolled: 5");
    expect(t("compiler.simdPill", { count: 3 }, "en")).toBe("SIMD: 3");
    expect(t("compiler.hotPill", { count: 2 }, "en")).toBe("HOT: 2");

    expect(t("compiler.tablePill", { count: 12 }, "zh")).toBe("查表：12");
    expect(t("compiler.unrolledPill", { count: 5 }, "zh")).toBe("展开：5");
    expect(t("compiler.simdPill", { count: 3 }, "zh")).toBe("SIMD 触发：3");
    expect(t("compiler.hotPill", { count: 2 }, "zh")).toBe("HOT 路径：2");

    for (const [key, value] of Object.entries(TRANSLATIONS.zh)) {
      expect(value, `zh.${key} must never contain '追踪'`).not.toContain("追踪");
    }
  });
});
