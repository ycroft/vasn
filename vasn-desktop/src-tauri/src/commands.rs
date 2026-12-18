//! Tauri v2 IPC command wrappers delegating directly to `crate::core`.

use tauri::State;

use crate::core::{
    self, ApiResult, AppState, CompileSourcesRequest, DecodePduRequest, EncodeAndTraceRequest,
    ExportRustRequest, ExportRustResponse, GenerateRustRequest, GenerateRustResponse,
    InspectIrRequest, IrInspectResponse, LoadLocalPathsRequest, LoadPresetRequest, PresetSummary,
    TraceResponse, WorkspaceLoadedResponse,
};

#[tauri::command]
pub fn list_presets() -> Vec<PresetSummary> {
    core::list_presets()
}

#[tauri::command]
pub fn load_preset(
    state: State<'_, AppState>,
    req: LoadPresetRequest,
) -> ApiResult<WorkspaceLoadedResponse> {
    state.load_preset(req)
}

#[tauri::command]
pub fn compile_sources(
    state: State<'_, AppState>,
    req: CompileSourcesRequest,
) -> ApiResult<WorkspaceLoadedResponse> {
    state.compile_sources(req)
}

#[tauri::command]
pub fn load_local_paths(
    state: State<'_, AppState>,
    req: LoadLocalPathsRequest,
) -> ApiResult<WorkspaceLoadedResponse> {
    state.load_local_paths(req)
}

#[tauri::command]
pub fn decode_pdu(state: State<'_, AppState>, req: DecodePduRequest) -> ApiResult<TraceResponse> {
    core::decode_pdu(&state, req)
}

#[tauri::command]
pub fn encode_and_trace(
    state: State<'_, AppState>,
    req: EncodeAndTraceRequest,
) -> ApiResult<TraceResponse> {
    core::encode_and_trace(&state, req)
}

#[tauri::command]
pub fn inspect_ir(
    state: State<'_, AppState>,
    req: InspectIrRequest,
) -> ApiResult<IrInspectResponse> {
    core::inspect_ir(&state, req)
}

#[tauri::command]
pub fn generate_rust(
    state: State<'_, AppState>,
    req: GenerateRustRequest,
) -> ApiResult<GenerateRustResponse> {
    core::generate_rust(&state, req)
}

#[tauri::command]
pub fn export_rust_file(req: ExportRustRequest) -> ApiResult<ExportRustResponse> {
    core::export_rust_file(req)
}
