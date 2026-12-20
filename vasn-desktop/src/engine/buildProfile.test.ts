import { describe, expect, it } from "vitest";
import {
  buildLegacyProfileText,
  createDefaultBuildProfile,
  deriveStoragePolicy,
  formatHotTypesText,
  formatPathCapsText,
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
      memory: { mode: "pool", staticCap: 32, pathCaps: {} },
      optimization: {
        simdAutoUnroll: true,
        hotEnabled: false,
        hotTypes: [],
        hotDepth: 4,
      },
    });

    const json = serializeBuildProfileJson(def);
    const parsed = parseBuildProfileJson(json);
    expect(parsed.error).toBeUndefined();
    expect(parsed.profile).toEqual(def);
    expect(profilesEqual(def, parsed.profile!)).toBe(true);
  });

  it("rejects unsupported memory mode 'custom' and unsupported forceTier / unrollAll keys", () => {
    const badMode = parseBuildProfileJson(
      JSON.stringify({
        schemaVersion: 1,
        memory: { mode: "custom", staticCap: 32, pathCaps: {} },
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

    const badForceTier = parseBuildProfileJson(
      JSON.stringify({
        schemaVersion: 1,
        memory: { mode: "pool", staticCap: 32, pathCaps: {} },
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
        memory: { mode: "pool", staticCap: 32, pathCaps: {} },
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

  it("parses hot types from commas or newlines and builds legacy profile text", () => {
    const parsed = parseHotTypesText("S1AP-PDU, InitiatingMessage\nS1AP-PDU\nS1SetupRequest");
    expect(parsed).toEqual(["S1AP-PDU", "InitiatingMessage", "S1SetupRequest"]);
    expect(formatHotTypesText(parsed)).toBe(
      "S1AP-PDU, InitiatingMessage, S1SetupRequest",
    );

    const profile = {
      schemaVersion: 1,
      memory: { mode: "static_cap" as const, staticCap: 48, pathCaps: {} },
      optimization: {
        simdAutoUnroll: false,
        hotEnabled: true,
        hotTypes: ["S1AP-PDU"],
        hotDepth: 6,
      },
    };
    expect(deriveStoragePolicy(profile.memory)).toBe("static-cap=48");
    expect(buildLegacyProfileText(profile)).toBe(
      "hot = S1AP-PDU\nhot_depth = 6\nsimd_auto_unroll = false",
    );
  });
});
