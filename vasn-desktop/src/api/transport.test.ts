import { afterEach, describe, expect, it, vi } from "vitest";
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

  it("dispatches generate_rust with 2-tier forceTier and parses 2-tier response contract", async () => {
    const mockResponse = {
      code: "// generated rust",
      byteLen: 17,
      lineCount: 1,
      rule: "aper" as const,
      totalTypes: 3,
      structCount: 2,
      choiceCount: 1,
      tableCount: 1,
      unrolledCount: 2,
      simdUnrolledCount: 1,
      hotUnrolledCount: 2,
      typeTiers: [
        { typeId: 0, name: "S1AP-PDU", tier: "unrolled" as const, isSimd: true, isHot: true },
        { typeId: 1, name: "InitiatingMessage", tier: "unrolled" as const, isSimd: false, isHot: true },
        { typeId: 2, name: "ProtocolIE-Field", tier: "table" as const, isSimd: false, isHot: false },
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
      profileText: "hot = S1AP-PDU\nhot_depth = 4\nsimd_auto_unroll = true",
      forceTier: "unrolled",
    });

    expect(res.tableCount).toBe(1);
    expect(res.unrolledCount).toBe(2);
    expect(res.simdUnrolledCount).toBe(1);
    expect(res.hotUnrolledCount).toBe(2);
    expect(res.typeTiers[0]).toEqual({
      typeId: 0,
      name: "S1AP-PDU",
      tier: "unrolled",
      isSimd: true,
      isHot: true,
    });
    expect(fetchMock).toHaveBeenCalledWith(
      "/api/generate_rust",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({
          workspaceId: "ws1",
          rule: "aper",
          roots: ["S1AP-PDU"],
          profileText: "hot = S1AP-PDU\nhot_depth = 4\nsimd_auto_unroll = true",
          forceTier: "unrolled",
        }),
      }),
    );
  });
});
