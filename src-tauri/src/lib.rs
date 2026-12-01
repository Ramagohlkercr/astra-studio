mod logo_storage;
mod ruida_transport;
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
  tauri::Builder::default()
    .invoke_handler(tauri::generate_handler![
      logo_storage::save_logo_files,
      logo_storage::read_clipboard_logo,
      ruida_transport::upload_rd_to_ruida,
      ruida_transport::open_lbrn2_in_lightburn,
      ruida_transport::probe_ruida_connection,
      ruida_transport::query_ruida_machine_status,
      ruida_transport::query_ruida_motion_params,
      ruida_transport::query_ruida_rotary_telemetry,
      ruida_transport::list_ruida_files,
      ruida_transport::send_ruida_panel_action,
      ruida_transport::trigger_smart_relay_http
    ])
    .setup(|app| {
      if cfg!(debug_assertions) {
        app.handle().plugin(
          tauri_plugin_log::Builder::default()
            .level(log::LevelFilter::Info)
            .build(),
        )?;
      }
      Ok(())
    })
    .run(tauri::generate_context!())
    .expect("error while building tauri application");
}
