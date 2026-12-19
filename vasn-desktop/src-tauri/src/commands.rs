//! Tauri v2 IPC command wrappers delegating directly to `crate::core` and native OS dialogs.

use std::path::{Path, PathBuf};

use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;

use crate::core::{
    self, ApiError, ApiResult, AppState, CompileSourcesRequest, DecodePduRequest,
    DefaultPathsResponse, EncodeAndTraceRequest, ExportRustRequest, ExportRustResponse,
    GenerateRustRequest, GenerateRustResponse, InspectIrRequest, IrInspectResponse,
    LoadLocalPathsRequest, LoadPresetRequest, PickDialogRequest, PickDialogResponse,
    PresetSummary, TraceResponse, WorkspaceLoadedResponse,
};

#[tauri::command]
pub fn list_presets() -> Vec<PresetSummary> {
    core::list_presets()
}

#[tauri::command]
pub fn get_default_paths() -> DefaultPathsResponse {
    core::get_default_paths()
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

fn resolve_initial_dialog_dir(requested: Option<&str>) -> Option<PathBuf> {
    if let Some(raw) = requested {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !trimmed.contains('\0') {
            let p = Path::new(trimmed);
            if p.is_dir() {
                return Some(p.to_path_buf());
            }
            if let Some(parent) = p.parent()
                && parent.is_dir()
            {
                return Some(parent.to_path_buf());
            }
        }
    }
    core::get_default_paths()
        .examples_dir
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
}

#[tauri::command]
pub async fn pick_asn_files(
    app: AppHandle,
    req: PickDialogRequest,
) -> ApiResult<PickDialogResponse> {
    let initial_dir = resolve_initial_dialog_dir(req.default_dir.as_deref());
    tauri::async_runtime::spawn_blocking(move || {
        let mut builder = app
            .dialog()
            .file()
            .set_title("Open ASN.1 Schema File(s)")
            .add_filter("ASN.1 Schema", &["asn", "asn1"]);
        if let Some(dir) = initial_dir {
            builder = builder.set_directory(dir);
        }
        let picked = builder.blocking_pick_files();
        let mut paths = Vec::new();
        let mut parent_dir = None;
        if let Some(items) = picked {
            for fp in items {
                if let Ok(pb) = fp.into_path() {
                    if parent_dir.is_none() {
                        parent_dir = pb.parent().map(|p| p.to_string_lossy().into_owned());
                    }
                    paths.push(pb.to_string_lossy().into_owned());
                }
            }
        }
        PickDialogResponse { paths, parent_dir }
    })
    .await
    .map_err(|e| ApiError::with_detail("DIALOG_ERROR", "file dialog task failed", e.to_string()))
}

#[tauri::command]
pub async fn pick_asn_folder(
    app: AppHandle,
    req: PickDialogRequest,
) -> ApiResult<PickDialogResponse> {
    let initial_dir = resolve_initial_dialog_dir(req.default_dir.as_deref());
    tauri::async_runtime::spawn_blocking(move || {
        let mut builder = app
            .dialog()
            .file()
            .set_title("Open ASN.1 Schema Folder");
        if let Some(dir) = initial_dir {
            builder = builder.set_directory(dir);
        }
        let picked = builder.blocking_pick_folder();
        let mut paths = Vec::new();
        let mut parent_dir = None;
        if let Some(fp) = picked
            && let Ok(pb) = fp.into_path()
        {
            parent_dir = Some(pb.to_string_lossy().into_owned());
            paths.push(pb.to_string_lossy().into_owned());
        }
        PickDialogResponse { paths, parent_dir }
    })
    .await
    .map_err(|e| ApiError::with_detail("DIALOG_ERROR", "folder dialog task failed", e.to_string()))
}

#[tauri::command]
pub async fn pick_export_rust_path(
    app: AppHandle,
    req: PickDialogRequest,
) -> ApiResult<PickDialogResponse> {
    let initial_dir = resolve_initial_dialog_dir(req.default_dir.as_deref());
    let default_name = req
        .default_name
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "vasn_generated.rs".to_owned());
    tauri::async_runtime::spawn_blocking(move || {
        let mut builder = app
            .dialog()
            .file()
            .set_title("Export Generated Rust Codec")
            .set_file_name(&default_name)
            .add_filter("Rust Source", &["rs"]);
        if let Some(dir) = initial_dir {
            builder = builder.set_directory(dir);
        }
        let picked = builder.blocking_save_file();
        let mut paths = Vec::new();
        let mut parent_dir = None;
        if let Some(fp) = picked
            && let Ok(pb) = fp.into_path()
        {
            parent_dir = pb.parent().map(|p| p.to_string_lossy().into_owned());
            paths.push(pb.to_string_lossy().into_owned());
        }
        PickDialogResponse { paths, parent_dir }
    })
    .await
    .map_err(|e| ApiError::with_detail("DIALOG_ERROR", "save dialog task failed", e.to_string()))
}
