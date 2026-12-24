import { describe, expect, it } from "vitest";
import {
  buildLegacyProfileText,
  countCustomizedCostModelFields,
  createDefaultBuildProfile,
  createDefaultCostModel,
  DEFAULT_AUTO_STATIC_THRESHOLD,
  deriveStoragePolicy,
  formatHotTypesText,
  formatPathCapsText,
  normalizeBuildProfile,
  parseBuildProfileJson,
  parseHotTypesText,
  parsePathCapsText,
  profilesEqual,
  serializeBuildProfileJson,
} from "./buildProfile";

describe("buildProfile helpers", () => {
  it("creates canonical default profile and roundtrips cleanly via JSON", () => {
    const def = createDefaultBuildProfile();
    expect(def).toEqual({
      schemaVersion: 1,
      codegen: {
        roots: [],
        apiExport: "roots",
        flattenProtocolIe: false,
      },
      memory: {
        mode: "pool",
        autoStaticThreshold: DEFAULT_AUTO_STATIC_THRESHOLD,
        pathCaps: {},
      },
      optimization: {
        simdAutoUnroll: true,
        hotEnabled: false,
        hotTypes: [],
        hotDepth: 4,
        costModel: createDefaultCostModel(),
      },
    });
    expect(countCustomizedCostModelFields(def.optimization.costModel)).toBe(0);

    const json = serializeBuildProfileJson(def);
    const parsed = parseBuildProfileJson(json);
    expect(parsed.error).toBeUndefined();
    expect(parsed.profile).toEqual(def);
    expect(profilesEqual(def, parsed.profile!)).toBe(true);
    expect(deriveStoragePolicy(def.memory)).toBe("pool");
  });

  it("supports static_hybrid with autoStaticThreshold = 0 (manual pathCaps only)", () => {
    const manualOnly = {
      schemaVersion: 1,
      codegen: {
        roots: ["S1AP-PDU"],
        apiExport: "roots" as const,
        flattenProtocolIe: true,
      },
      memory: {
        mode: "static_hybrid" as const,
        autoStaticThreshold: 0,
        pathCaps: { "S1SetupRequest.protocolIEs": 16 },
      },
      optimization: {
        simdAutoUnroll: true,
        hotEnabled: false,
        hotTypes: [],
        hotDepth: 4,
        costModel: createDefaultCostModel(),
      },
    };

    const json = serializeBuildProfileJson(manualOnly);
    const parsed = parseBuildProfileJson(json);
    expect(parsed.error).toBeUndefined();
    expect(parsed.profile).toEqual(manualOnly);
    expect(deriveStoragePolicy(manualOnly.memory)).toBe("static-hybrid=0");

    const normalized = normalizeBuildProfile(manualOnly);
    expect(normalized.codegen).toEqual(manualOnly.codegen);
    expect(normalized.memory.mode).toBe("static_hybrid");
    expect(normalized.memory.autoStaticThreshold).toBe(0);
  });

  it("migrates legacy JSON lacking codegen/costModel and using static_cap / staticCap gracefully", () => {
    const legacyJson = JSON.stringify({
      schemaVersion: 1,
      memory: {
        mode: "static_cap",
        staticCap: 48,
        pathCaps: { "E-RABToBeSetupList.items": 32 },
      },
      optimization: {
        simdAutoUnroll: true,
        hotEnabled: false,
        hotTypes: [],
        hotDepth: 4,
      },
    });

    const parsed = parseBuildProfileJson(legacyJson);
    expect(parsed.error).toBeUndefined();
    expect(parsed.profile?.codegen).toEqual({
      roots: [],
      apiExport: "roots",
      flattenProtocolIe: false,
    });
    expect(parsed.profile?.memory).toEqual({
      mode: "static_hybrid",
      autoStaticThreshold: 48,
      pathCaps: { "E-RABToBeSetupList.items": 32 },
    });
    expect(parsed.profile?.optimization.costModel).toEqual(
      createDefaultCostModel(),
    );

    const serialized = serializeBuildProfileJson(parsed.profile!);
    expect(serialized).toContain('"apiExport": "roots"');
    expect(serialized).toContain('"flattenProtocolIe": false');
    expect(serialized).toContain('"mode": "static_hybrid"');
    expect(serialized).toContain('"autoStaticThreshold": 48');
    expect(serialized).toContain('"costModel"');
    expect(serialized).not.toContain("static_cap");
    expect(serialized).not.toContain("staticCap");

    const normalized = normalizeBuildProfile({
      memory: {
        mode: "static_cap" as unknown as "static_hybrid",
        staticCap: 24,
        pathCaps: {},
      } as unknown as {
        mode: "static_hybrid";
        autoStaticThreshold: number;
        pathCaps: Record<string, number>;
      },
    });
    expect(normalized.codegen).toEqual({
      roots: [],
      apiExport: "roots",
      flattenProtocolIe: false,
    });
    expect(normalized.memory).toEqual({
      mode: "static_hybrid",
      autoStaticThreshold: 24,
      pathCaps: {},
    });
    expect(normalized.optimization.costModel).toEqual(createDefaultCostModel());
  });

  it("rejects invalid codegen, memory mode, out-of-range autoStaticThreshold, forceTier, and invalid costModel keys", () => {
    const badApi = parseBuildProfileJson(
      JSON.stringify({
        schemaVersion: 1,
        codegen: { roots: ["S1AP-PDU"], apiExport: "custom", flattenProtocolIe: false },
        memory: { mode: "pool", autoStaticThreshold: 16, pathCaps: {} },
        optimization: {
          simdAutoUnroll: true,
          hotEnabled: false,
          hotTypes: [],
          hotDepth: 4,
        },
      }),
    );
    expect(badApi.profile).toBeUndefined();
    expect(badApi.error).toContain("codegen.apiExport");

    const badFlatten = parseBuildProfileJson(
      JSON.stringify({
        schemaVersion: 1,
        codegen: { roots: [], apiExport: "roots", flattenProtocolIe: "yes" },
        memory: { mode: "pool", autoStaticThreshold: 16, pathCaps: {} },
        optimization: {
          simdAutoUnroll: true,
          hotEnabled: false,
          hotTypes: [],
          hotDepth: 4,
        },
      }),
    );
    expect(badFlatten.profile).toBeUndefined();
    expect(badFlatten.error).toContain("codegen.flattenProtocolIe");

    const badMode = parseBuildProfileJson(
      JSON.stringify({
        schemaVersion: 1,
        memory: { mode: "custom", autoStaticThreshold: 16, pathCaps: {} },
        optimization: {
          simdAutoUnroll: true,
          hotEnabled: false,
          hotTypes: [],
          hotDepth: 4,
        },
      }),
    );
    expect(badMode.profile).toBeUndefined();
    expect(badMode.error).toContain("memory.mode");

    const badThreshold = parseBuildProfileJson(
      JSON.stringify({
        schemaVersion: 1,
        memory: {
          mode: "static_hybrid",
          autoStaticThreshold: -1,
          pathCaps: {},
        },
        optimization: {
          simdAutoUnroll: true,
          hotEnabled: false,
          hotTypes: [],
          hotDepth: 4,
        },
      }),
    );
    expect(badThreshold.profile).toBeUndefined();
    expect(badThreshold.error).toContain("autoStaticThreshold");

    const badForceTier = parseBuildProfileJson(
      JSON.stringify({
        schemaVersion: 1,
        memory: { mode: "pool", autoStaticThreshold: 16, pathCaps: {} },
        optimization: {
          simdAutoUnroll: true,
          hotEnabled: false,
          hotTypes: [],
          hotDepth: 4,
          forceTier: "unrolled",
        },
      }),
    );
    expect(badForceTier.profile).toBeUndefined();
    expect(badForceTier.error).toContain("forceTier");

    const badDepth = parseBuildProfileJson(
      JSON.stringify({
        schemaVersion: 1,
        memory: { mode: "pool", autoStaticThreshold: 16, pathCaps: {} },
        optimization: {
          simdAutoUnroll: true,
          hotEnabled: true,
          hotTypes: ["S1AP-PDU"],
          hotDepth: 99,
        },
      }),
    );
    expect(badDepth.profile).toBeUndefined();
    expect(badDepth.error).toContain("hotDepth");

    const badCostZeroDen = parseBuildProfileJson(
      JSON.stringify({
        schemaVersion: 1,
        memory: { mode: "pool", autoStaticThreshold: 16, pathCaps: {} },
        optimization: {
          simdAutoUnroll: true,
          hotEnabled: false,
          hotTypes: [],
          hotDepth: 4,
          costModel: { minBitWindowCoverageDen: 0 },
        },
      }),
    );
    expect(badCostZeroDen.profile).toBeUndefined();
    expect(badCostZeroDen.error).toContain("minBitWindowCoverageDen");

    const badCostRatio = parseBuildProfileJson(
      JSON.stringify({
        schemaVersion: 1,
        memory: { mode: "pool", autoStaticThreshold: 16, pathCaps: {} },
        optimization: {
          simdAutoUnroll: true,
          hotEnabled: false,
          hotTypes: [],
          hotDepth: 4,
          costModel: {
            minBitWindowCoverageNum: 4,
            minBitWindowCoverageDen: 3,
          },
        },
      }),
    );
    expect(badCostRatio.profile).toBeUndefined();
    expect(badCostRatio.error).toContain("minBitWindowCoverageNum");

    const badFuseDepth = parseBuildProfileJson(
      JSON.stringify({
        schemaVersion: 1,
        memory: { mode: "pool", autoStaticThreshold: 16, pathCaps: {} },
        optimization: {
          simdAutoUnroll: true,
          hotEnabled: false,
          hotTypes: [],
          hotDepth: 4,
          costModel: { maxCrossLayerFuseDepth: 0 },
        },
      }),
    );
    expect(badFuseDepth.profile).toBeUndefined();
    expect(badFuseDepth.error).toContain("maxCrossLayerFuseDepth");
  });

  it("parses and formats per-path list capacities with validation", () => {
    const ok = parsePathCapsText(
      "# comment\nS1SetupRequest.protocolIEs = 16\n// another comment\nE-RABToBeSetupList.items = 64\n",
    );
    expect(ok.error).toBeUndefined();
    expect(ok.pathCaps).toEqual({
      "S1SetupRequest.protocolIEs": 16,
      "E-RABToBeSetupList.items": 64,
    });
    expect(formatPathCapsText(ok.pathCaps!)).toBe(
      "S1SetupRequest.protocolIEs = 16\nE-RABToBeSetupList.items = 64",
    );

    expect(parsePathCapsText("InvalidLine").error).toEqual({
      kind: "format",
      line: 1,
      text: "InvalidLine",
    });
    expect(parsePathCapsText("Foo.bar = 0").error).toEqual({
      kind: "bounds",
      line: 1,
      key: "Foo.bar",
      val: 0,
    });
    expect(parsePathCapsText("Foo.bar = abc").error).toEqual({
      kind: "notInt",
      line: 1,
      key: "Foo.bar",
      val: "abc",
    });
  });

  it("parses hot types from commas or newlines and builds legacy profile text with non-default cost.* lines only", () => {
    const parsed = parseHotTypesText(
      "S1AP-PDU, InitiatingMessage\nS1AP-PDU\nS1SetupRequest",
    );
    expect(parsed).toEqual(["S1AP-PDU", "InitiatingMessage", "S1SetupRequest"]);
    expect(formatHotTypesText(parsed)).toBe(
      "S1AP-PDU, InitiatingMessage, S1SetupRequest",
    );

    const profile = {
      schemaVersion: 1,
      codegen: {
        roots: ["S1AP-PDU"],
        apiExport: "all" as const,
        flattenProtocolIe: true,
      },
      memory: {
        mode: "static_hybrid" as const,
        autoStaticThreshold: 48,
        pathCaps: {},
      },
      optimization: {
        simdAutoUnroll: false,
        hotEnabled: true,
        hotTypes: ["S1AP-PDU"],
        hotDepth: 6,
        costModel: createDefaultCostModel(),
      },
    };
    expect(deriveStoragePolicy(profile.memory)).toBe("static-hybrid=48");
    expect(buildLegacyProfileText(profile)).toBe(
      "roots = S1AP-PDU\nhot = S1AP-PDU\nhot_depth = 6\nunroll = none\napi = all\nflatten_protocol_ie = true",
    );

    // Non-default CostModel fields are emitted as `cost.*` lines and counted accurately.
    const tuned = {
      ...profile,
      optimization: {
        ...profile.optimization,
        costModel: {
          ...createDefaultCostModel(),
          maxColdUnrollRootFields: 32,
          minBitWindowCoverageNum: 1,
          minBitWindowCoverageDen: 4,
          maxCrossLayerFuseDepth: 2,
          maxAutoSeqOfElemFields: 8,
          maxAutoChoiceArms: 24,
          maxAutoRootEnvelopeDepth: 4,
          maxAutoInlineChoiceArms: 3,
        },
      },
    };
    expect(countCustomizedCostModelFields(tuned.optimization.costModel)).toBe(7);
    expect(profilesEqual(profile, tuned)).toBe(false);
    expect(buildLegacyProfileText(tuned)).toBe(
      [
        "roots = S1AP-PDU",
        "hot = S1AP-PDU",
        "hot_depth = 6",
        "unroll = none",
        "api = all",
        "flatten_protocol_ie = true",
        "cost.max_cold_unroll_root_fields = 32",
        "cost.min_bit_window_coverage_ratio = 1/4",
        "cost.max_cross_layer_fuse_depth = 2",
        "cost.max_auto_seq_of_elem_fields = 8",
        "cost.max_auto_choice_arms = 24",
        "cost.max_auto_root_envelope_depth = 4",
        "cost.max_auto_inline_choice_arms = 3",
      ].join("\n"),
    );
  });
});

