import type {
  AddCustomProtocolRequest,
  ApiError,
  CompileSourcesRequest,
  DecodePduRequest,
  DeleteCustomProtocolRequest,
  DeleteProfileRequest,
  DeleteProfileResponse,
  EncodeAndTraceRequest,
  ExportRustRequest,
  ExportRustResponse,
  GenerateRustRequest,
  GenerateRustResponse,
  HealthResponse,
  InspectIrRequest,
  IrInspectResponse,
  LoadLocalPathsRequest,
  LoadProtocolRequest,
  PickDialogRequest,
  PickDialogResponse,
  ProfileListResponse,
  ProtocolEntryDto,
  ProtocolListResponse,
  ReadHexFileRequest,
  ReadHexFileResponse,
  SavedProfileDto,
  SaveHexFileRequest,
  SaveHexFileResponse,
  SaveProfileRequest,
  TraceResponse,
  UpdateUserConfigRequest,
  UserConfigDto,
  UserConfigResponse,
  WorkspaceLoadedResponse,
} from "./types";

interface TauriInternals {
  invoke: <T = unknown>(
    cmd: string,
    args?: Record<string, unknown>,
  ) => Promise<T>;
}

declare global {
  interface Window {
    __TAURI_INTERNALS__?: TauriInternals;
    __VASN_API_BASE__?: string;
  }
}

export class VasnApiError extends Error implements ApiError {
  readonly code: string;
  readonly detail?: string;
  readonly missingModules?: string[];

  constructor(
    code: string,
    message: string,
    detail?: string,
    missingModules?: string[],
  ) {
    super(message);
    this.name = "VasnApiError";
    this.code = code;
    this.detail = detail;
    this.missingModules =
      missingModules && missingModules.length > 0 ? missingModules : undefined;
  }
}

export type RuntimeMode = "tauri" | "http";

export function isTauriRuntime(): boolean {
  return (
    typeof window !== "undefined" &&
    "__TAURI_INTERNALS__" in window &&
    typeof window.__TAURI_INTERNALS__?.invoke === "function"
  );
}

export function getRuntimeMode(): RuntimeMode {
  return isTauriRuntime() ? "tauri" : "http";
}

const LOOPBACK_HOSTS = new Set(["127.0.0.1", "localhost", "[::1]", "::1"]);

export function validateLoopbackApiBase(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;

  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return null;
  }

  // Reject embedded credentials, query strings, hashes, or non-root paths
  if (parsed.username || parsed.password) return null;
  if (parsed.search || parsed.hash) return null;
  if (parsed.pathname !== "/" && parsed.pathname !== "") return null;

  // Allow exact same-origin
  if (
    typeof window !== "undefined" &&
    window.location?.origin &&
    window.location.origin !== "null" &&
    parsed.origin === window.location.origin
  ) {
    return parsed.origin;
  }

  // Allow strictly HTTP loopback hosts (127.0.0.1, localhost, [::1])
  if (
    parsed.protocol === "http:" &&
    LOOPBACK_HOSTS.has(parsed.hostname.toLowerCase())
  ) {
    return parsed.origin;
  }

  return null;
}

function getHttpApiBase(): string {
  if (typeof window !== "undefined") {
    if (window.__VASN_API_BASE__) {
      const valid = validateLoopbackApiBase(window.__VASN_API_BASE__);
      if (valid) return valid;
    }
    const params = new URLSearchParams(window.location?.search ?? "");
    const paramBase = params.get("apiBase");
    if (paramBase) {
      const valid = validateLoopbackApiBase(paramBase);
      if (valid) return valid;
    }
  }
  return "";
}

function extractMissingModules(val: unknown): string[] | undefined {
  if (!Array.isArray(val)) return undefined;
  const list = val.filter((x): x is string => typeof x === "string" && x.length > 0);
  return list.length > 0 ? list : undefined;
}

export function parseApiError(
  err: unknown,
  fallbackCode = "UNKNOWN_ERROR",
): VasnApiError {
  if (err instanceof VasnApiError) {
    return err;
  }

  if (typeof err === "string") {
    const trimmed = err.trim();
    if (trimmed.startsWith("{")) {
      try {
        const parsed = JSON.parse(trimmed) as Partial<ApiError>;
        if (typeof parsed.message === "string") {
          return new VasnApiError(
            typeof parsed.code === "string" ? parsed.code : fallbackCode,
            parsed.message,
            typeof parsed.detail === "string" ? parsed.detail : undefined,
            extractMissingModules(parsed.missingModules),
          );
        }
      } catch {
        // Fall through to plain message
      }
    }
    return new VasnApiError(fallbackCode, trimmed || "Request failed");
  }

  if (err && typeof err === "object") {
    const record = err as Record<string, unknown>;
    if (typeof record.message === "string") {
      const msg = record.message.trim();
      if (msg.startsWith("{")) {
        try {
          const parsed = JSON.parse(msg) as Partial<ApiError>;
          if (typeof parsed.message === "string") {
            return new VasnApiError(
              typeof parsed.code === "string" ? parsed.code : fallbackCode,
              parsed.message,
              typeof parsed.detail === "string" ? parsed.detail : undefined,
              extractMissingModules(parsed.missingModules),
            );
          }
        } catch {
          // ignore
        }
      }
      return new VasnApiError(
        typeof record.code === "string" ? record.code : fallbackCode,
        record.message,
        typeof record.detail === "string" ? record.detail : undefined,
        extractMissingModules(record.missingModules),
      );
    }
  }

  return new VasnApiError(fallbackCode, String(err));
}

async function callZeroArg<Res>(cmd: string): Promise<Res> {
  if (isTauriRuntime()) {
    try {
      return await window.__TAURI_INTERNALS__!.invoke<Res>(cmd);
    } catch (err) {
      throw parseApiError(err, "TAURI_INVOKE_ERROR");
    }
  }

  const url = `${getHttpApiBase()}/api/${cmd}`;
  let response: Response;
  try {
    response = await fetch(url, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: "{}",
    });
  } catch (err) {
    throw new VasnApiError(
      "NETWORK_ERROR",
      `Failed to connect to VASN bridge (${url})`,
      err instanceof Error ? err.message : String(err),
    );
  }

  return handleHttpResponse<Res>(response);
}

async function callCommand<Req, Res>(cmd: string, req: Req): Promise<Res> {
  if (isTauriRuntime()) {
    try {
      return await window.__TAURI_INTERNALS__!.invoke<Res>(cmd, { req });
    } catch (err) {
      throw parseApiError(err, "TAURI_INVOKE_ERROR");
    }
  }

  const url = `${getHttpApiBase()}/api/${cmd}`;
  let response: Response;
  try {
    response = await fetch(url, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(req),
    });
  } catch (err) {
    throw new VasnApiError(
      "NETWORK_ERROR",
      `Failed to connect to VASN bridge (${url})`,
      err instanceof Error ? err.message : String(err),
    );
  }

  return handleHttpResponse<Res>(response);
}

async function handleHttpResponse<Res>(response: Response): Promise<Res> {
  const text = await response.text();
  if (!response.ok) {
    if (text.trim().startsWith("{")) {
      try {
        const parsed = JSON.parse(text) as Partial<ApiError>;
        throw new VasnApiError(
          typeof parsed.code === "string" ? parsed.code : `HTTP_${response.status}`,
          typeof parsed.message === "string"
            ? parsed.message
            : response.statusText || "Request failed",
          typeof parsed.detail === "string" ? parsed.detail : undefined,
          extractMissingModules(parsed.missingModules),
        );
      } catch (e) {
        if (e instanceof VasnApiError) throw e;
      }
    }
    throw new VasnApiError(
      `HTTP_${response.status}`,
      text || response.statusText || `Request failed with status ${response.status}`,
    );
  }

  try {
    return JSON.parse(text) as Res;
  } catch (err) {
    throw new VasnApiError(
      "INVALID_JSON",
      "Backend returned malformed JSON response",
      err instanceof Error ? err.message : String(err),
    );
  }
}

export const vasnApi = {
  listProtocols(): Promise<ProtocolListResponse> {
    return callZeroArg<ProtocolListResponse>("list_protocols");
  },

  loadProtocol(req: LoadProtocolRequest): Promise<WorkspaceLoadedResponse> {
    return callCommand<LoadProtocolRequest, WorkspaceLoadedResponse>(
      "load_protocol",
      req,
    );
  },

  addCustomProtocol(req: AddCustomProtocolRequest): Promise<ProtocolEntryDto> {
    return callCommand<AddCustomProtocolRequest, ProtocolEntryDto>(
      "add_custom_protocol",
      req,
    );
  },

  deleteCustomProtocol(
    req: DeleteCustomProtocolRequest,
  ): Promise<ProtocolListResponse> {
    return callCommand<DeleteCustomProtocolRequest, ProtocolListResponse>(
      "delete_custom_protocol",
      req,
    );
  },

  resetBuiltinProtocols(): Promise<ProtocolListResponse> {
    return callZeroArg<ProtocolListResponse>("reset_builtin_protocols");
  },

  getUserConfig(): Promise<UserConfigResponse> {
    return callZeroArg<UserConfigResponse>("get_user_config");
  },

  saveUserConfig(req: UserConfigDto): Promise<UserConfigResponse> {
    return callCommand<UserConfigDto, UserConfigResponse>(
      "save_user_config",
      req,
    );
  },

  updateUserConfig(req: UpdateUserConfigRequest): Promise<UserConfigResponse> {
    return callCommand<UpdateUserConfigRequest, UserConfigResponse>(
      "update_user_config",
      req,
    );
  },

  listProfiles(): Promise<ProfileListResponse> {
    return callZeroArg<ProfileListResponse>("list_profiles");
  },

  saveProfile(req: SaveProfileRequest): Promise<SavedProfileDto> {
    return callCommand<SaveProfileRequest, SavedProfileDto>(
      "save_profile",
      req,
    );
  },

  deleteProfile(req: DeleteProfileRequest): Promise<DeleteProfileResponse> {
    return callCommand<DeleteProfileRequest, DeleteProfileResponse>(
      "delete_profile",
      req,
    );
  },

  compileSources(req: CompileSourcesRequest): Promise<WorkspaceLoadedResponse> {
    return callCommand<CompileSourcesRequest, WorkspaceLoadedResponse>(
      "compile_sources",
      req,
    );
  },

  loadLocalPaths(req: LoadLocalPathsRequest): Promise<WorkspaceLoadedResponse> {
    return callCommand<LoadLocalPathsRequest, WorkspaceLoadedResponse>(
      "load_local_paths",
      req,
    );
  },

  readHexFile(req: ReadHexFileRequest): Promise<ReadHexFileResponse> {
    return callCommand<ReadHexFileRequest, ReadHexFileResponse>(
      "read_hex_file",
      req,
    );
  },

  saveHexFile(req: SaveHexFileRequest): Promise<SaveHexFileResponse> {
    return callCommand<SaveHexFileRequest, SaveHexFileResponse>(
      "save_hex_file",
      req,
    );
  },

  decodePdu(req: DecodePduRequest): Promise<TraceResponse> {
    return callCommand<DecodePduRequest, TraceResponse>("decode_pdu", req);
  },

  encodeAndTrace(req: EncodeAndTraceRequest): Promise<TraceResponse> {
    return callCommand<EncodeAndTraceRequest, TraceResponse>(
      "encode_and_trace",
      req,
    );
  },

  inspectIr(req: InspectIrRequest): Promise<IrInspectResponse> {
    return callCommand<InspectIrRequest, IrInspectResponse>("inspect_ir", req);
  },

  generateRust(req: GenerateRustRequest): Promise<GenerateRustResponse> {
    return callCommand<GenerateRustRequest, GenerateRustResponse>(
      "generate_rust",
      req,
    );
  },

  exportRustFile(req: ExportRustRequest): Promise<ExportRustResponse> {
    return callCommand<ExportRustRequest, ExportRustResponse>(
      "export_rust_file",
      req,
    );
  },

  pickAsnFiles(req: PickDialogRequest = {}): Promise<PickDialogResponse> {
    return callCommand<PickDialogRequest, PickDialogResponse>(
      "pick_asn_files",
      req,
    );
  },

  pickHexFile(req: PickDialogRequest = {}): Promise<PickDialogResponse> {
    return callCommand<PickDialogRequest, PickDialogResponse>(
      "pick_hex_file",
      req,
    );
  },

  pickSaveHexPath(req: PickDialogRequest = {}): Promise<PickDialogResponse> {
    return callCommand<PickDialogRequest, PickDialogResponse>(
      "pick_save_hex_path",
      req,
    );
  },

  pickDirectory(req: PickDialogRequest = {}): Promise<PickDialogResponse> {
    return callCommand<PickDialogRequest, PickDialogResponse>(
      "pick_directory",
      req,
    );
  },

  pickExportRustPath(req: PickDialogRequest = {}): Promise<PickDialogResponse> {
    return callCommand<PickDialogRequest, PickDialogResponse>(
      "pick_export_rust_path",
      req,
    );
  },

  async checkHealth(): Promise<HealthResponse> {
    if (isTauriRuntime()) {
      return { ok: true, version: __APP_VERSION__ };
    }
    const url = `${getHttpApiBase()}/api/health`;
    const response = await fetch(url);
    return handleHttpResponse<HealthResponse>(response);
  },
};
