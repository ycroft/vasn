import { afterEach, describe, expect, it, vi } from "vitest";
import { parseApiError, vasnApi, VasnApiError } from "./transport";

describe("parseApiError", () => {
  it("parses structured ApiError JSON strings from Tauri rejections", () => {
    const err = parseApiError(
      JSON.stringify({
        code: "SYNTAX_ERROR",
        message: "Unexpected token at line 12",
        detail: "expected '::=' near 'FOO'",
      }),
    );
    expect(err).toBeInstanceOf(VasnApiError);
    expect(err.code).toBe("SYNTAX_ERROR");
    expect(err.message).toBe("Unexpected token at line 12");
    expect(err.detail).toBe("expected '::=' near 'FOO'");
  });

  it("parses structured ApiError objects", () => {
    const err = parseApiError({
      code: "DECODE_ERROR",
      message: "Truncated bitstream",
    });
    expect(err.code).toBe("DECODE_ERROR");
    expect(err.message).toBe("Truncated bitstream");
    expect(err.detail).toBeUndefined();
  });
});

describe("vasnApi transport dispatch", () => {
  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("dispatches list_presets as zero-arg Tauri invoke and payload commands with { req }", async () => {
    const invokeMock = vi
      .fn()
      .mockResolvedValueOnce([])
      .mockResolvedValueOnce({ workspaceId: "ws1" });

    vi.stubGlobal("window", {
      __TAURI_INTERNALS__: { invoke: invokeMock },
      location: { search: "" },
    });

    await vasnApi.listPresets();
    expect(invokeMock).toHaveBeenNthCalledWith(1, "list_presets");

    await vasnApi.loadPreset({ presetId: "s1ap-demo" });
    expect(invokeMock).toHaveBeenNthCalledWith(2, "load_preset", {
      req: { presetId: "s1ap-demo" },
    });
  });

  it("dispatches HTTP bridge POST requests and parses HTTP ApiError responses", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(
        new Response(JSON.stringify([]), {
          status: 200,
          headers: { "Content-Type": "application/json" },
        }),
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

    await vasnApi.listPresets();
    expect(fetchMock).toHaveBeenNthCalledWith(1, "/api/list_presets", {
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
        new Response(JSON.stringify([]), {
          status: 200,
          headers: { "Content-Type": "application/json" },
        }),
    );
    vi.stubGlobal("fetch", fetchMock);

    // Attacker external host -> ignored
    vi.stubGlobal("window", {
      location: {
        origin: "http://127.0.0.1:1420",
        search: "?apiBase=https://attacker.tld",
      },
    });
    await vasnApi.listPresets();
    expect(fetchMock).toHaveBeenLastCalledWith("/api/list_presets", expect.any(Object));

    // Credentials or path tricks on loopback -> ignored
    vi.stubGlobal("window", {
      location: {
        origin: "http://127.0.0.1:1420",
        search: "?apiBase=http://user:pass@127.0.0.1:47110",
      },
    });
    await vasnApi.listPresets();
    expect(fetchMock).toHaveBeenLastCalledWith("/api/list_presets", expect.any(Object));

    vi.stubGlobal("window", {
      location: {
        origin: "http://127.0.0.1:1420",
        search: "?apiBase=http://127.0.0.1:47110/steal",
      },
    });
    await vasnApi.listPresets();
    expect(fetchMock).toHaveBeenLastCalledWith("/api/list_presets", expect.any(Object));

    // Valid loopback origins -> allowed
    vi.stubGlobal("window", {
      location: {
        origin: "http://127.0.0.1:1420",
        search: "?apiBase=http://127.0.0.1:47110",
      },
    });
    await vasnApi.listPresets();
    expect(fetchMock).toHaveBeenLastCalledWith(
      "http://127.0.0.1:47110/api/list_presets",
      expect.any(Object),
    );

    vi.stubGlobal("window", {
      location: {
        origin: "http://127.0.0.1:1420",
        search: "?apiBase=http://[::1]:47110",
      },
    });
    await vasnApi.listPresets();
    expect(fetchMock).toHaveBeenLastCalledWith(
      "http://[::1]:47110/api/list_presets",
      expect.any(Object),
    );
  });
});
