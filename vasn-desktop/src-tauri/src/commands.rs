//! Tauri v2 IPC command wrappers delegating directly to `crate::core` and native OS dialogs.

use std::path::{Path, PathBuf};

use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;

use crate::core::{
    self, AddCustomProtocolRequest, ApiError, ApiResult, AppState, CompileSourcesRequest,
    DecodePduRequest, DeleteCustomProtocolRequest, DeleteProfileRequest, DeleteProfileResponse,
    EncodeAndTraceRequest, ExportRustRequest, ExportRustResponse, GenerateRustRequest,
    GenerateRustResponse, InspectIrRequest, IrInspectResponse, LoadLocalPathsRequest,
    LoadProtocolRequest, PickDialogRequest, PickDialogResponse, ProfileListResponse,
    ProtocolEntryDto, ProtocolListResponse, ReadHexFileRequest, ReadHexFileResponse,
    SaveHexFileRequest, SaveHexFileResponse, SaveProfileRequest, SavedProfileDto, TraceResponse,
    UserConfigDto, WorkspaceLoadedResponse,
};

#[tauri::command]
pub fn list_protocols(state: State<'_, AppState>) -> ApiResult<ProtocolListResponse> {
    state.list_protocols()
}

#[tauri::command]
pub fn load_protocol(
    state: State<'_, AppState>,
    req: LoadProtocolRequest,
) -> ApiResult<WorkspaceLoadedResponse> {
    state.load_protocol(req)
}

#[tauri::command]
pub fn add_custom_protocol(
    state: State<'_, AppState>,
    req: AddCustomProtocolRequest,
) -> ApiResult<ProtocolEntryDto> {
    state.add_custom_protocol(req)
}

#[tauri::command]
pub fn delete_custom_protocol(
    state: State<'_, AppState>,
    req: DeleteCustomProtocolRequest,
) -> ApiResult<ProtocolListResponse> {
    state.delete_custom_protocol(req)
}

#[tauri::command]
pub fn reset_builtin_protocols(state: State<'_, AppState>) -> ApiResult<ProtocolListResponse> {
    state.reset_builtin_protocols()
}

#[tauri::command]
pub fn get_user_config(state: State<'_, AppState>) -> ApiResult<UserConfigDto> {
    state.get_user_config()
}

#[tauri::command]
pub fn save_user_config(
    state: State<'_, AppState>,
    req: UserConfigDto,
) -> ApiResult<UserConfigDto> {
    state.save_user_config(req)
}

#[tauri::command]
pub fn list_profiles(state: State<'_, AppState>) -> ApiResult<ProfileListResponse> {
    state.list_profiles()
}

#[tauri::command]
pub fn save_profile(
    state: State<'_, AppState>,
    req: SaveProfileRequest,
) -> ApiResult<SavedProfileDto> {
    state.save_profile(req)
}

#[tauri::command]
pub fn delete_profile(
    state: State<'_, AppState>,
    req: DeleteProfileRequest,
) -> ApiResult<DeleteProfileResponse> {
    state.delete_profile(req)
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
pub fn read_hex_file(req: ReadHexFileRequest) -> ApiResult<ReadHexFileResponse> {
    core::read_hex_file(&req.path)
}

#[tauri::command]
pub fn save_hex_file(req: SaveHexFileRequest) -> ApiResult<SaveHexFileResponse> {
    core::save_hex_file(req)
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

fn resolve_initial_dialog_dir(
    requested: Option<&str>,
    fallback_dir: Option<PathBuf>,
) -> Option<PathBuf> {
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
    if let Some(fb) = fallback_dir
        && fb.is_dir()
    {
        return Some(fb);
    }
    let builtin_dir = core::resolve_user_dir().join("protocols").join("builtin");
    if builtin_dir.is_dir() {
        return Some(builtin_dir);
    }
    None
}

#[tauri::command]
pub async fn pick_asn_files(
    app: AppHandle,
    req: PickDialogRequest,
) -> ApiResult<PickDialogResponse> {
    let initial_dir = resolve_initial_dialog_dir(req.default_dir.as_deref(), None);
    tauri::async_runtime::spawn_blocking(move || {
        let mut builder = app
            .dialog()
            .file()
            .set_title("Open ASN.1 File(s) — Select one or multiple related module files")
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
pub async fn pick_hex_file(
    app: AppHandle,
    state: State<'_, AppState>,
    req: PickDialogRequest,
) -> ApiResult<PickDialogResponse> {
    let streams_dir = state.effective_streams_dir();
    let initial_dir = resolve_initial_dialog_dir(req.default_dir.as_deref(), Some(streams_dir));
    tauri::async_runtime::spawn_blocking(move || {
        let mut builder = app
            .dialog()
            .file()
            .set_title("Open Signaling Stream (.hex / .txt / .bin)")
            .add_filter("Signaling Stream", &["hex", "txt", "bin", "per"]);
        if let Some(dir) = initial_dir {
            builder = builder.set_directory(dir);
        }
        let picked = builder.blocking_pick_file();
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
    .map_err(|e| ApiError::with_detail("DIALOG_ERROR", "hex file dialog task failed", e.to_string()))
}

#[tauri::command]
pub async fn pick_save_hex_path(
    app: AppHandle,
    state: State<'_, AppState>,
    req: PickDialogRequest,
) -> ApiResult<PickDialogResponse> {
    let streams_dir = state.effective_streams_dir();
    let initial_dir = resolve_initial_dialog_dir(req.default_dir.as_deref(), Some(streams_dir));
    let default_name = req
        .default_name
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "signaling_stream.hex".to_owned());
    tauri::async_runtime::spawn_blocking(move || {
        let mut builder = app
            .dialog()
            .file()
            .set_title("Save Signaling Stream As (.hex)")
            .set_file_name(&default_name)
            .add_filter("Hex Signaling Stream", &["hex", "txt"]);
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
    .map_err(|e| ApiError::with_detail("DIALOG_ERROR", "save stream dialog task failed", e.to_string()))
}

#[tauri::command]
pub async fn pick_directory(
    app: AppHandle,
    state: State<'_, AppState>,
    req: PickDialogRequest,
) -> ApiResult<PickDialogResponse> {
    let streams_dir = state.effective_streams_dir();
    let initial_dir = resolve_initial_dialog_dir(req.default_dir.as_deref(), Some(streams_dir));
    tauri::async_runtime::spawn_blocking(move || {
        let mut builder = app
            .dialog()
            .file()
            .set_title("Select Signaling Streams Directory");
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
    .map_err(|e| ApiError::with_detail("DIALOG_ERROR", "directory picker failed", e.to_string()))
}

#[tauri::command]
pub async fn pick_export_rust_path(
    app: AppHandle,
    req: PickDialogRequest,
) -> ApiResult<PickDialogResponse> {
    let initial_dir = resolve_initial_dialog_dir(req.default_dir.as_deref(), None);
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
