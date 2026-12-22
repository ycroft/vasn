import { afterEach, describe, expect, it, vi } from "vitest";
import { createDefaultCostModel } from "../engine/buildProfile";
import { parseApiError, vasnApi, VasnApiError } from "./transport";

describe("parseApiError", () => {
  it("parses structured ApiError JSON strings including missingModules", () => {
    const err = parseApiError(
      JSON.stringify({
        code: "COMPILE_ERROR",
        message: "Missing imported ASN.1 module(s): S1AP-CommonDataTypes",
        detail: "unresolved import 'Criticality' from 'S1AP-CommonDataTypes'",
        missingModules: ["S1AP-CommonDataTypes", "S1AP-IEs"],
      }),
    );
    expect(err).toBeInstanceOf(VasnApiError);
    expect(err.code).toBe("COMPILE_ERROR");
    expect(err.missingModules).toEqual(["S1AP-CommonDataTypes", "S1AP-IEs"]);
  });

  it("parses structured ApiError objects", () => {
    const err = parseApiError({
      code: "DECODE_ERROR",
      message: "Truncated bitstream",
    });
    expect(err.code).toBe("DECODE_ERROR");
    expect(err.message).toBe("Truncated bitstream");
    expect(err.detail).toBeUndefined();
    expect(err.missingModules).toBeUndefined();
  });
});

describe("vasnApi transport dispatch", () => {
  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("dispatches list_protocols as zero-arg Tauri invoke and load_protocol with { req }", async () => {
    const invokeMock = vi
      .fn()
      .mockResolvedValueOnce({ userDir: "/home/u/.vasn", protocolsDir: "/home/u/.vasn/protocols", protocols: [] })
      .mockResolvedValueOnce({ workspaceId: "ws1" });

    vi.stubGlobal("window", {
      __TAURI_INTERNALS__: { invoke: invokeMock },
      location: { search: "" },
    });

    await vasnApi.listProtocols();
    expect(invokeMock).toHaveBeenNthCalledWith(1, "list_protocols");

    await vasnApi.loadProtocol({ protocolId: "s1ap" });
    expect(invokeMock).toHaveBeenNthCalledWith(2, "load_protocol", {
      req: { protocolId: "s1ap" },
    });
  });

  it("dispatches HTTP bridge POST requests and parses HTTP ApiError responses", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(
        new Response(
          JSON.stringify({ userDir: "/tmp/.vasn", protocolsDir: "/tmp/.vasn/protocols", protocols: [] }),
          {
            status: 200,
            headers: { "Content-Type": "application/json" },
          },
        ),
      )
      .mockResolvedValueOnce(
        new Response(
          JSON.stringify({
            code: "DECODE_FAILED",
            message: "Invalid APER length determinant",
            detail: "at bit 16",
          }),
          {
            status: 422,
            headers: { "Content-Type": "application/json" },
          },
        ),
      );

    vi.stubGlobal("window", { location: { search: "" } });
    vi.stubGlobal("fetch", fetchMock);

    await vasnApi.listProtocols();
    expect(fetchMock).toHaveBeenNthCalledWith(1, "/api/list_protocols", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: "{}",
    });

    await expect(
      vasnApi.decodePdu({
        workspaceId: "ws1",
        rule: "aper",
        rootType: "S1AP-PDU",
        hex: "FF",
      }),
    ).rejects.toMatchObject({
      code: "DECODE_FAILED",
      message: "Invalid APER length determinant",
      detail: "at bit 16",
    });

    expect(fetchMock).toHaveBeenNthCalledWith(2, "/api/decode_pdu", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        workspaceId: "ws1",
        rule: "aper",
        rootType: "S1AP-PDU",
        hex: "FF",
      }),
    });
  });

  it("ignores non-loopback or tricky ?apiBase= query params and falls back to same-origin", async () => {
    const fetchMock = vi.fn().mockImplementation(
      () =>
        new Response(
          JSON.stringify({ userDir: "/tmp/.vasn", protocolsDir: "/tmp/.vasn/protocols", protocols: [] }),
          {
            status: 200,
            headers: { "Content-Type": "application/json" },
          },
        ),
    );
    vi.stubGlobal("fetch", fetchMock);

    vi.stubGlobal("window", {
      location: {
        origin: "http://127.0.0.1:1420",
        search: "?apiBase=https://attacker.tld",
      },
    });
    await vasnApi.listProtocols();
    expect(fetchMock).toHaveBeenLastCalledWith("/api/list_protocols", expect.any(Object));

    vi.stubGlobal("window", {
      location: {
        origin: "http://127.0.0.1:1420",
        search: "?apiBase=http://user:pass@127.0.0.1:47110",
      },
    });
    await vasnApi.listProtocols();
    expect(fetchMock).toHaveBeenLastCalledWith("/api/list_protocols", expect.any(Object));

    vi.stubGlobal("window", {
      location: {
        origin: "http://127.0.0.1:1420",
        search: "?apiBase=http://127.0.0.1:47110/steal",
      },
    });
    await vasnApi.listProtocols();
    expect(fetchMock).toHaveBeenLastCalledWith("/api/list_protocols", expect.any(Object));

    vi.stubGlobal("window", {
      location: {
        origin: "http://127.0.0.1:1420",
        search: "?apiBase=http://127.0.0.1:47110",
      },
    });
    await vasnApi.listProtocols();
    expect(fetchMock).toHaveBeenLastCalledWith(
      "http://127.0.0.1:47110/api/list_protocols",
      expect.any(Object),
    );

    vi.stubGlobal("window", {
      location: {
        origin: "http://127.0.0.1:1420",
        search: "?apiBase=http://[::1]:47110",
      },
    });
    await vasnApi.listProtocols();
    expect(fetchMock).toHaveBeenLastCalledWith(
      "http://[::1]:47110/api/list_protocols",
      expect.any(Object),
    );
  });

  it("dispatches generate_rust with structured BuildProfile (no forceTier) and parses OptimizationSummary", async () => {
    const profile = {
      schemaVersion: 1,
      codegen: {
        roots: ["S1AP-PDU"],
        apiExport: "roots" as const,
        flattenProtocolIe: false,
      },
      memory: {
        mode: "pool" as const,
        autoStaticThreshold: 16,
        pathCaps: { "S1SetupRequest.protocolIEs": 16 },
      },
      optimization: {
        simdAutoUnroll: true,
        hotEnabled: true,
        hotTypes: ["S1AP-PDU"],
        hotDepth: 4,
        costModel: createDefaultCostModel(),
      },
    };
    const mockResponse = {
      code: "// generated rust\npub struct S1apPdu;",
      byteLen: 37,
      lineCount: 2,
      rule: "aper" as const,
      totalTypes: 3,
      structCount: 2,
      choiceCount: 1,
      tableCount: 1,
      unrolledCount: 2,
      simdUnrolledCount: 1,
      hotUnrolledCount: 2,
      summary: {
        totalNominalTypes: 3,
        tableCount: 1,
        unrolledCount: 2,
        simdOnlyCount: 0,
        hotOnlyCount: 1,
        hotAndSimdCount: 1,
        fixedBitWindowCount: 1,
        crossLayerWindowCount: 0,
        batchStructCount: 0,
        sparsePreambleCount: 0,
        batchIntCount: 0,
        blockedSimdCount: 0,
        apiExportedCount: 1,
        flatContainerCount: 0,
        flatExtContainerCount: 0,
        flatEmptyExtCount: 0,
        flatChoiceExtCount: 0,
        flatPduEnvelopeCount: 0,
        flatSingleIeListCount: 0,
        flatSuppressedCount: 0,
      },
      typeTiers: [
        {
          typeId: 0,
          name: "S1AP-PDU",
          tier: "unrolled" as const,
          isSimd: true,
          isHot: true,
          activeOps: ["FixedBitWindow"],
          codeLine: 2,
        },
        {
          typeId: 1,
          name: "InitiatingMessage",
          tier: "unrolled" as const,
          isSimd: false,
          isHot: true,
          activeOps: [],
          codeLine: 45,
        },
        {
          typeId: 2,
          name: "ProtocolIE-Field",
          tier: "table" as const,
          isSimd: false,
          isHot: false,
          activeOps: [],
          codeLine: 90,
        },
      ],
    };

    const fetchMock = vi.fn().mockResolvedValueOnce(
      new Response(JSON.stringify(mockResponse), {
        status: 200,
        headers: { "Content-Type": "application/json" },
      }),
    );

    vi.stubGlobal("window", { location: { search: "" } });
    vi.stubGlobal("fetch", fetchMock);

    const res = await vasnApi.generateRust({
      workspaceId: "ws1",
      rule: "aper",
      roots: ["S1AP-PDU"],
      profile,
    });

    expect(res.summary.hotAndSimdCount).toBe(1);
    expect(res.summary.fixedBitWindowCount).toBe(1);
    expect(res.typeTiers[0]).toEqual({
      typeId: 0,
      name: "S1AP-PDU",
      tier: "unrolled",
      isSimd: true,
      isHot: true,
      activeOps: ["FixedBitWindow"],
      codeLine: 2,
    });
    expect(fetchMock).toHaveBeenCalledWith(
      "/api/generate_rust",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({
          workspaceId: "ws1",
          rule: "aper",
          roots: ["S1AP-PDU"],
          profile,
        }),
      }),
    );
  });

  it("dispatches list_profiles, save_profile, delete_profile via Tauri invoke and HTTP bridge", async () => {
    const profile = {
      schemaVersion: 1,
      codegen: {
        roots: ["UL-CCCH-Message"],
        apiExport: "roots" as const,
        flattenProtocolIe: false,
      },
      memory: { mode: "static_hybrid" as const, autoStaticThreshold: 64, pathCaps: {} },
      optimization: {
        simdAutoUnroll: true,
        hotEnabled: false,
        hotTypes: [],
        hotDepth: 4,
        costModel: createDefaultCostModel(),
      },
    };
    const listResp = {
      profilesDir: "/home/u/.vasn/profiles",
      defaultProfilesDir: "/home/u/.vasn/profiles",
      profiles: [
        {
          id: "builtin-default",
          name: "Default",
          description: "Built-in",
          isBuiltin: true,
          filePath: null,
          profile,
        },
      ],
    };
    const savedResp = {
      id: "uper-fast",
      name: "UPER Fast",
      description: "Low latency",
      isBuiltin: false,
      filePath: "/home/u/.vasn/profiles/uper-fast.vasn-profile.json",
      profile,
    };

    const deletedResp = {
      deleted: true,
      id: "uper-fast",
    };

    const invokeMock = vi
      .fn()
      .mockResolvedValueOnce(listResp)
      .mockResolvedValueOnce(savedResp)
      .mockResolvedValueOnce(deletedResp);

    vi.stubGlobal("window", {
      __TAURI_INTERNALS__: { invoke: invokeMock },
      location: { search: "" },
    });

    await vasnApi.listProfiles();
    expect(invokeMock).toHaveBeenNthCalledWith(1, "list_profiles");

    await vasnApi.saveProfile({
      name: "UPER Fast",
      description: "Low latency",
      profile,
    });
    expect(invokeMock).toHaveBeenNthCalledWith(2, "save_profile", {
      req: { name: "UPER Fast", description: "Low latency", profile },
    });

    const delTauri = await vasnApi.deleteProfile({ id: "uper-fast" });
    expect(delTauri).toEqual({ deleted: true, id: "uper-fast" });
    expect(invokeMock).toHaveBeenNthCalledWith(3, "delete_profile", {
      req: { id: "uper-fast" },
    });

    // Verify HTTP bridge routes as well
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(
        new Response(JSON.stringify(listResp), {
          status: 200,
          headers: { "Content-Type": "application/json" },
        }),
      )
      .mockResolvedValueOnce(
        new Response(JSON.stringify(savedResp), {
          status: 200,
          headers: { "Content-Type": "application/json" },
        }),
      )
      .mockResolvedValueOnce(
        new Response(JSON.stringify(deletedResp), {
          status: 200,
          headers: { "Content-Type": "application/json" },
        }),
      );

    vi.stubGlobal("window", { location: { search: "" } });
    vi.stubGlobal("fetch", fetchMock);

    await vasnApi.listProfiles();
    expect(fetchMock).toHaveBeenNthCalledWith(
      1,
      "/api/list_profiles",
      expect.objectContaining({ method: "POST", body: "{}" }),
    );

    await vasnApi.saveProfile({ name: "UPER Fast", profile });
    expect(fetchMock).toHaveBeenNthCalledWith(
      2,
      "/api/save_profile",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ name: "UPER Fast", profile }),
      }),
    );

    const delHttp = await vasnApi.deleteProfile({ id: "uper-fast" });
    expect(delHttp).toEqual({ deleted: true, id: "uper-fast" });
    expect(fetchMock).toHaveBeenNthCalledWith(
      3,
      "/api/delete_profile",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ id: "uper-fast" }),
      }),
    );
  });
});
