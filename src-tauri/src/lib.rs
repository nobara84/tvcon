use std::collections::HashMap;

#[cfg(any(target_os = "macos", target_os = "windows"))]
use anyhow::Context;
use anyhow::Error;

use tauri::{AppHandle, Manager, State};
use tokio::sync::Mutex;
use types::{
    AppState, Channel, CustomChannel, CustomChannelExtraData, EPG, EPGNotify, Filters, Group,
    IdName, NetworkInfo, Settings, Source,
};
#[cfg(any(target_os = "macos", target_os = "windows"))]
use {
    std::sync::LazyLock,
    tauri::{
        menu::{Menu, MenuItem},
        tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    },
};

pub mod analysis_progress;
pub mod bulk_action_type;
pub mod category_selection;
pub mod epg;
pub mod log;
pub mod m3u;
pub mod media_type;
pub mod mpv;
pub mod network_status;
pub mod restream;
pub mod series_library;
pub mod series_parser;
pub mod settings;
pub mod share;
pub mod sort_type;
pub mod source_analysis;
pub mod source_type;
pub mod sql;
pub mod types;
pub mod utils;
pub mod view_type;
pub mod xtream;

#[cfg(any(target_os = "macos", target_os = "windows"))]
static ENABLE_TRAY_ICON: LazyLock<bool> = LazyLock::new(|| {
    settings::get_settings()
        .and_then(|s| s.enable_tray_icon.context("no value"))
        .unwrap_or(true)
});

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            let window = app.get_webview_window("main").expect("no main window");
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
        }))
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            series_library::search_series_library,
            series_library::series_seasons,
            series_library::series_episodes,
            series_library::set_series_favorite,
            network_status::get_network_status,
            analyze_source,
            get_source_category_selections,
            set_source_category_selections,
            create_source_with_categories,
            import_source_categories,
            get_m3u8,
            get_m3u8_from_link,
            play,
            get_settings,
            update_settings,
            search,
            bulk_update,
            check_xtream_auth,
            get_xtream,
            refresh_source,
            get_episodes,
            favorite_channel,
            unfavorite_channel,
            source_name_exists,
            get_sources,
            delete_source,
            refresh_all,
            get_enabled_sources,
            toggle_source,
            delete_database,
            add_custom_channel,
            get_custom_channel_extra_data,
            edit_custom_channel,
            delete_custom_channel,
            add_custom_source,
            share_custom_channel,
            group_auto_complete,
            edit_custom_channel,
            edit_custom_group,
            add_custom_group,
            delete_custom_group,
            group_not_empty,
            group_exists,
            share_custom_group,
            share_custom_source,
            import,
            channel_exists,
            update_source,
            get_epg,
            download,
            add_epg,
            remove_epg,
            get_epg_ids,
            on_start_check_epg,
            start_restream,
            stop_restream,
            watch_self,
            get_network_info,
            share_restream,
            add_last_watched,
            backup_favs,
            restore_favs,
            abort_download,
            clear_history,
            is_container,
            cancel_play,
            hide_channel,
            hide_group,
            preview_prefix_visibility,
            apply_prefix_visibility,
            remove_from_history,
            get_all_expiries
        ])
        .setup(|app| {
            app.manage(Mutex::new(AppState {
                ..Default::default()
            }));
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            if *ENABLE_TRAY_ICON {
                let _ = build_tray_icon(app);
            }
            Ok(())
        })
        .on_window_event(|_window, event| match event {
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            tauri::WindowEvent::CloseRequested { api, .. } => {
                if !*ENABLE_TRAY_ICON {
                    return;
                }

                _window.hide().unwrap();
                api.prevent_close();
            }
            _ => {}
        })
        .build(tauri::generate_context!())
        .expect("error while running tauri application")
        .run(|_app, event| match event {
            #[cfg(target_os = "macos")]
            tauri::RunEvent::Reopen { .. } => {
                if !*ENABLE_TRAY_ICON {
                    return;
                }
                let window = _app.get_webview_window("main").expect("no main window");
                let _ = window.show();
                let _ = window.set_focus();
            }
            _ => {}
        });
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn build_tray_icon(app: &mut tauri::App) -> anyhow::Result<()> {
    let quit_i = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let show_i = MenuItem::with_id(app, "show", "Show", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show_i, &quit_i])?;
    TrayIconBuilder::new()
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "quit" => {
                app.exit(0);
            }
            "show" => {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.unminimize();
                    let _ = window.show();
                    let _ = window.set_focus();
                }
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| match event {
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } => {
                let app = tray.app_handle();
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.unminimize();
                    let _ = window.show();
                    let _ = window.set_focus();
                }
            }
            _ => {}
        })
        .icon(app.default_window_icon().unwrap().clone())
        .build(app)?;
    Ok(())
}

fn map_err_frontend(e: Error) -> String {
    return crate::log::redact(&format!("{:?}", e));
}

#[tauri::command(async)]
fn get_source_category_selections(
    source_id: i64,
) -> Result<Vec<category_selection::CategorySelection>, String> {
    category_selection::saved(source_id)
        .map_err(|_| "Unable to load category selections".to_string())
}

// Only structural diagnostics cross IPC or reach logs. Raw errors may contain
// provider URLs, HTTP headers or SQLite values supplied by a trigger.
fn category_error(stage: &str, error: anyhow::Error) -> String {
    if let Some(message) = xtream::diagnostic(&error) {
        return message;
    }
    let stage = error
        .chain()
        .find_map(|cause| match cause.to_string().as_str() {
            "category download request" => Some("download-request"),
            "category download status" => Some("download-status"),
            "category download body" => Some("download-body"),
            "category download cache" => Some("download-cache"),
            "category import wipe" => Some("import-wipe"),
            "category import series" => Some("import-series"),
            "category import channel" => Some("import-channel"),
            "category import group" => Some("import-group"),
            "category import commit" => Some("import-commit"),
            _ => None,
        })
        .unwrap_or(stage);
    let mut detail = "operation".to_string();
    for cause in error.chain() {
        if let Some(sqlite) = cause.downcast_ref::<rusqlite::Error>() {
            detail = match sqlite {
                rusqlite::Error::SqliteFailure(code, _) => format!("sqlite:{}", code.extended_code),
                _ => "sqlite".into(),
            };
            break;
        }
        if let Some(http) = cause.downcast_ref::<reqwest::Error>() {
            detail = if let Some(status) = http.status() {
                format!("http:{}", status.as_u16())
            } else if http.is_timeout() {
                "timeout".into()
            } else if http.is_connect() {
                "connection".into()
            } else {
                "http".into()
            };
            break;
        }
        if let Some(io) = cause.downcast_ref::<std::io::Error>() {
            detail = format!("io:{:?}", io.kind());
            break;
        }
    }
    let diagnostic = format!("TVCON_CATEGORY:{stage}:{detail}");
    eprintln!("{diagnostic}");
    diagnostic
}

// An empty array explicitly clears the filter. Replacement is one transaction.
#[tauri::command(async)]
fn set_source_category_selections(
    source_id: i64,
    selections: Vec<category_selection::CategorySelection>,
) -> Result<(), String> {
    sql::do_tx(|tx| category_selection::replace(tx, source_id, selections))
        .map_err(|error| category_error("save", error))
}

#[tauri::command(async)]
fn create_source_with_categories(
    source: Source,
    selections: Vec<category_selection::CategorySelection>,
) -> Result<i64, String> {
    sql::do_tx(|tx| category_selection::create_source(tx, &source, selections))
        .map_err(|error| category_error("create", error))
}

// Use saved source configuration and avoid returning credential-bearing request errors.
#[tauri::command]
async fn import_source_categories(source_id: i64) -> Result<(), String> {
    let source =
        sql::get_source_from_id(source_id).map_err(|error| category_error("load", error))?;
    utils::refresh_source(source)
        .await
        .map_err(|error| category_error("import", error))
}

/// Accepts an unsaved Source; never imports or refreshes it.
#[tauri::command]
async fn analyze_source(
    source: Source,
    request_id: Option<String>,
    window: tauri::WebviewWindow,
) -> Result<Vec<types::ProviderCategory>, String> {
    use tauri::Emitter;
    #[derive(Clone, serde::Serialize)]
    struct EventProgress {
        request_id: String,
        #[serde(flatten)]
        progress: analysis_progress::AnalysisProgress,
    }
    let callback: Option<analysis_progress::ProgressCallback> = request_id.map(|request_id| {
        Box::new(move |progress| {
            let _ = window.emit_to(
                tauri::EventTarget::WebviewWindow {
                    label: window.label().to_string(),
                },
                "source-analysis-progress",
                EventProgress {
                    request_id: request_id.clone(),
                    progress,
                },
            );
        }) as analysis_progress::ProgressCallback
    });
    source_analysis::analyze_with_progress(source, callback).await
}

#[tauri::command(async)]
fn get_m3u8(source: Source) -> Result<(), String> {
    m3u::read_m3u8(source, false).map_err(map_err_frontend)
}

#[tauri::command]
async fn get_m3u8_from_link(source: Source) -> Result<(), String> {
    m3u::get_m3u8_from_link(source, false)
        .await
        .map_err(map_err_frontend)
}

#[tauri::command]
async fn play(
    channel: Channel,
    record: bool,
    record_path: Option<String>,
    state: State<'_, Mutex<AppState>>,
) -> Result<(), String> {
    mpv::play(channel, record, record_path, state)
        .await
        .map_err(map_err_frontend)
}

#[tauri::command(async)]
fn get_settings() -> Result<Settings, String> {
    settings::get_settings().map_err(map_err_frontend)
}

#[tauri::command(async)]
fn update_settings(settings: Settings) -> Result<(), String> {
    settings::update_settings(settings).map_err(map_err_frontend)
}

#[tauri::command(async)]
fn search(filters: Filters) -> Result<Vec<Channel>, String> {
    sql::search(filters).map_err(map_err_frontend)
}

#[tauri::command(async)]
fn bulk_update(filters: Filters, action: u8) -> Result<(), String> {
    sql::bulk_update(filters, action).map_err(map_err_frontend)
}

#[tauri::command]
async fn check_xtream_auth(source: Source) -> Result<(), String> {
    xtream::check_authentication(source)
        .await
        .map_err(|error| category_error("auth", error))
}

#[tauri::command]
async fn get_xtream(source: Source) -> Result<(), String> {
    xtream::get_xtream(source, false)
        .await
        .map_err(|error| category_error("import", error))
}

#[tauri::command]
async fn refresh_source(source: Source) -> Result<(), String> {
    utils::refresh_source(source)
        .await
        .map_err(map_err_frontend)
}

#[tauri::command]
async fn refresh_all() -> Result<(), String> {
    utils::refresh_all().await.map_err(map_err_frontend)
}

#[tauri::command]
async fn get_episodes(channel: Channel) -> Result<(), String> {
    xtream::get_episodes(channel)
        .await
        .map_err(map_err_frontend)
}

#[tauri::command(async)]
fn favorite_channel(channel_id: i64) -> Result<(), String> {
    sql::favorite_channel(channel_id, true).map_err(map_err_frontend)
}

#[tauri::command(async)]
fn unfavorite_channel(channel_id: i64) -> Result<(), String> {
    sql::favorite_channel(channel_id, false).map_err(map_err_frontend)
}

#[tauri::command(async)]
fn hide_channel(id: i64, hidden: bool) -> Result<(), String> {
    sql::hide_channel(id, hidden).map_err(map_err_frontend)
}

#[tauri::command(async)]
fn hide_group(id: i64, hidden: bool) -> Result<(), String> {
    sql::hide_group(id, hidden).map_err(map_err_frontend)
}

#[tauri::command(async)]
fn preview_prefix_visibility(
    source_id: i64,
    prefix: String,
    restore_matching: bool,
) -> Result<sql::PrefixVisibilityPreview, String> {
    sql::preview_prefix_visibility(source_id, &prefix, restore_matching)
        .map_err(|error| log::redact(&format!("{error:#}")))
}

#[tauri::command(async)]
fn apply_prefix_visibility(
    source_id: i64,
    prefix: String,
    restore_matching: bool,
    expected: sql::PrefixVisibilityPreview,
) -> Result<sql::PrefixVisibilityPreview, String> {
    sql::apply_prefix_visibility(source_id, &prefix, restore_matching, expected)
        .map_err(|error| log::redact(&format!("{error:#}")))
}

#[tauri::command(async)]
fn remove_from_history(id: i64) -> Result<(), String> {
    sql::remove_last_watched(id).map_err(map_err_frontend)
}

#[tauri::command(async)]
fn source_name_exists(name: String) -> Result<bool, String> {
    sql::source_name_exists(&name).map_err(map_err_frontend)
}

#[tauri::command(async)]
fn get_sources() -> Result<Vec<Source>, String> {
    sql::get_sources().map_err(map_err_frontend)
}

#[tauri::command(async)]
fn get_enabled_sources() -> Result<Vec<Source>, String> {
    sql::get_enabled_sources().map_err(map_err_frontend)
}

#[tauri::command(async)]
fn delete_source(id: i64) -> Result<(), String> {
    sql::delete_source(id).map_err(map_err_frontend)
}

#[tauri::command(async)]
fn toggle_source(value: bool, source_id: i64) -> Result<(), String> {
    sql::set_source_enabled(value, source_id).map_err(map_err_frontend)
}

#[tauri::command(async)]
fn delete_database() -> Result<(), String> {
    utils::create_nuke_request().map_err(map_err_frontend)
}

#[tauri::command(async)]
fn add_custom_channel(channel: CustomChannel) -> Result<(), String> {
    sql::do_tx(|tx| sql::add_custom_channel(tx, channel)).map_err(map_err_frontend)
}

#[tauri::command(async)]
fn edit_custom_channel(channel: CustomChannel) -> Result<(), String> {
    sql::edit_custom_channel(channel).map_err(map_err_frontend)
}

#[tauri::command(async)]
fn delete_custom_channel(id: i64) -> Result<(), String> {
    sql::delete_custom_channel(id).map_err(map_err_frontend)
}

#[tauri::command(async)]
fn get_custom_channel_extra_data(
    id: i64,
    group_id: Option<i64>,
) -> Result<CustomChannelExtraData, String> {
    sql::get_custom_channel_extra_data(id, group_id).map_err(map_err_frontend)
}

#[tauri::command(async)]
fn add_custom_source(name: String) -> Result<(), String> {
    sql::do_tx(|tx| sql::create_or_find_source_by_name(tx, &mut sql::get_custom_source(name)))
        .map_err(map_err_frontend)?;
    Ok(())
}

#[tauri::command(async)]
fn share_custom_channel(channel: Channel, path: String) -> Result<(), String> {
    share::share_custom_channel(channel, path).map_err(map_err_frontend)
}

#[tauri::command(async)]
fn group_auto_complete(query: Option<String>, source_id: i64) -> Result<Vec<IdName>, String> {
    sql::group_auto_complete(query, source_id).map_err(map_err_frontend)
}

#[tauri::command(async)]
fn edit_custom_group(group: Group) -> Result<(), String> {
    sql::edit_custom_group(group).map_err(map_err_frontend)
}

#[tauri::command(async)]
fn add_custom_group(group: Group) -> Result<(), String> {
    sql::do_tx(|tx| {
        sql::add_custom_group(tx, group)?;
        Ok(())
    })
    .map_err(map_err_frontend)
}

#[tauri::command(async)]
fn delete_custom_group(
    id: i64,
    new_id: Option<i64>,
    do_channels_update: bool,
) -> Result<(), String> {
    sql::delete_custom_group(id, new_id, do_channels_update).map_err(map_err_frontend)
}

#[tauri::command(async)]
fn group_not_empty(id: i64) -> Result<bool, String> {
    sql::group_not_empty(id).map_err(map_err_frontend)
}

#[tauri::command(async)]
fn group_exists(name: String, source_id: i64) -> Result<bool, String> {
    sql::group_exists(&name, source_id).map_err(map_err_frontend)
}

#[tauri::command(async)]
fn share_custom_group(group: Channel, path: String) -> Result<(), String> {
    share::share_custom_group(group, path).map_err(map_err_frontend)
}

#[tauri::command(async)]
fn share_custom_source(source: Source, path: String) -> Result<(), String> {
    share::share_custom_source(source, path).map_err(map_err_frontend)
}

#[tauri::command(async)]
fn import(
    path: String,
    source_id: Option<i64>,
    name_override: Option<String>,
) -> Result<(), String> {
    share::import(path, source_id, name_override).map_err(map_err_frontend)
}

#[tauri::command(async)]
fn channel_exists(name: String, url: String, source_id: i64) -> Result<bool, String> {
    sql::channel_exists(&name, &url, source_id).map_err(map_err_frontend)
}

#[tauri::command(async)]
fn update_source(source: Source) -> Result<(), String> {
    sql::update_source(source).map_err(|error| category_error("source", error))
}

#[tauri::command]
async fn get_epg(channel: Channel) -> Result<Vec<EPG>, String> {
    xtream::get_epg(channel).await.map_err(map_err_frontend)
}

#[tauri::command]
async fn download(
    state: State<'_, Mutex<AppState>>,
    app: AppHandle,
    channel: Channel,
    download_id: String,
    path: Option<String>,
) -> Result<(), String> {
    utils::download(state.clone(), app, channel, &download_id, path)
        .await
        .map_err(map_err_frontend)
}

#[tauri::command]
async fn abort_download(
    state: State<'_, Mutex<AppState>>,
    source_id: i64,
    download_id: String,
) -> Result<(), String> {
    mpv::cancel_play(source_id, download_id, state)
        .await
        .map_err(map_err_frontend)
}

#[tauri::command]
async fn add_epg(
    state: State<'_, Mutex<AppState>>,
    app: AppHandle,
    epg: EPGNotify,
) -> Result<(), String> {
    epg::add_epg(state, app, epg)
        .await
        .map_err(map_err_frontend)
}

#[tauri::command(async)]
async fn remove_epg(
    state: State<'_, Mutex<AppState>>,
    app: AppHandle,
    epg_id: String,
) -> Result<(), String> {
    epg::remove_epg(state, app, epg_id)
        .await
        .map_err(map_err_frontend)
}

#[tauri::command(async)]
fn get_epg_ids() -> Result<Vec<String>, String> {
    sql::get_epg_ids().map_err(map_err_frontend)
}

#[tauri::command]
async fn on_start_check_epg(
    state: State<'_, Mutex<AppState>>,
    app: AppHandle,
) -> Result<(), String> {
    epg::on_start_check_epg(state, app)
        .await
        .map_err(map_err_frontend)
}

#[tauri::command]
async fn start_restream(
    port: u16,
    state: State<'_, Mutex<AppState>>,
    app: AppHandle,
    channel: Channel,
) -> Result<(), String> {
    crate::restream::start_restream(port, state, app, channel)
        .await
        .map_err(map_err_frontend)
}

#[tauri::command]
async fn stop_restream(state: State<'_, Mutex<AppState>>) -> Result<(), String> {
    crate::restream::stop_restream(state)
        .await
        .map_err(map_err_frontend)
}

#[tauri::command]
async fn watch_self(port: u16, state: State<'_, Mutex<AppState>>) -> Result<(), String> {
    restream::watch_self(port, state)
        .await
        .map_err(map_err_frontend)
}

#[tauri::command]
async fn get_network_info() -> Result<NetworkInfo, String> {
    restream::get_network_info().await.map_err(map_err_frontend)
}

#[tauri::command(async)]
fn share_restream(address: String, channel: Channel, path: String) -> Result<(), String> {
    restream::share_restream(address, channel, path).map_err(map_err_frontend)
}

#[tauri::command(async)]
fn add_last_watched(id: i64) -> Result<(), String> {
    sql::add_last_watched(id).map_err(map_err_frontend)
}

#[tauri::command(async)]
fn backup_favs(id: i64, path: String) -> Result<(), String> {
    utils::backup_favs(id, path).map_err(map_err_frontend)
}

#[tauri::command(async)]
fn restore_favs(id: i64, path: String) -> Result<(), String> {
    utils::restore_favs(id, path).map_err(map_err_frontend)
}

#[tauri::command(async)]
fn clear_history() -> Result<(), String> {
    sql::clear_history().map_err(map_err_frontend)
}

#[tauri::command(async)]
fn is_container() -> bool {
    utils::is_container()
}

#[tauri::command]
async fn cancel_play(
    source_id: i64,
    channel_id: i64,
    state: State<'_, Mutex<AppState>>,
) -> Result<(), String> {
    mpv::cancel_play(source_id, channel_id.to_string(), state)
        .await
        .map_err(map_err_frontend)
}

#[tauri::command]
async fn get_all_expiries() -> Result<HashMap<i64, i64>, String> {
    xtream::get_all_expiries().await.map_err(map_err_frontend)
}

#[cfg(test)]
mod category_error_tests {
    #[test]
    fn diagnostics_never_include_error_text_or_secrets() {
        let error = anyhow::Error::new(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(19),
            Some("https://secret.invalid/password token header".into()),
        ));
        assert_eq!(
            super::category_error("save", error),
            "TVCON_CATEGORY:save:sqlite:19"
        );
        assert_eq!(
            super::category_error("import", anyhow::anyhow!("https://secret.invalid/password")),
            "TVCON_CATEGORY:import:operation"
        );
    }
}
