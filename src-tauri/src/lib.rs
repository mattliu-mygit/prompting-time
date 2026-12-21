pub mod cloud;
pub mod commands;
pub mod menu_bar;
pub mod plugin_pages;
pub mod state;

#[cfg(test)]
mod cloud_tests;

use std::sync::Arc;

use prompting_time_api::StartupDiagnostic;
use state::AppState;
use tauri::Manager;
use tauri::path::BaseDirectory;

/// Where `bundle.resources` in tauri.conf.json puts `pt-cloud.mjs`.
const PT_CLOUD: &str = "pt-cloud/pt-cloud.mjs";

pub fn run() {
    let command_builder = commands::binding_builder();
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(command_builder.invoke_handler())
        .manage(menu_bar::MenuBar::default())
        .menu(menu_bar::app_menu)
        .on_menu_event(|app, event| menu_bar::handle_menu_event(app, event.id().as_ref()))
        .register_asynchronous_uri_scheme_protocol(
            plugin_pages::SCHEME,
            |context, request, responder| {
                let state = context
                    .app_handle()
                    .try_state::<Arc<AppState>>()
                    .map(|state| Arc::clone(state.inner()));
                // Reading a file can wait on the disk, and this runs on the thread that draws the
                // window.
                tauri::async_runtime::spawn_blocking(move || {
                    let plugins = state
                        .as_ref()
                        .and_then(|state| state.handler().plugins().ok());
                    responder.respond(plugin_pages::respond(plugins, &request));
                });
            },
        )
        .setup(|app| {
            let state = match app.path().app_data_dir() {
                Ok(app_data_dir) => tauri::async_runtime::block_on(AppState::new(
                    app_data_dir,
                    cloud::PtCloud::bundled(
                        app.path()
                            .resolve(PT_CLOUD, BaseDirectory::Resource)
                            .unwrap_or_else(|_| PT_CLOUD.into()),
                    ),
                    Arc::new(state::TauriNotifier::new(app.handle().clone())),
                )),
                Err(_) => AppState::failed(
                    StartupDiagnostic {
                        code: "storage-error",
                        message:
                            "Prompting Time could not resolve its Application Support directory."
                                .to_owned(),
                        action: Some(
                            "Restart Prompting Time and verify macOS storage access.".to_owned(),
                        ),
                    },
                    // Plugins live in the Application Support folder too.
                    None,
                ),
            };
            state.start_event_forwarding(app.handle().clone());
            app.manage(state);
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building Prompting Time");

    app.run(|app, event| match event {
        tauri::RunEvent::WindowEvent {
            label,
            event: tauri::WindowEvent::Focused(focused),
            ..
        } if label == "main" => {
            app.state::<Arc<AppState>>().set_focused(focused);
        }
        tauri::RunEvent::Exit => {
            let state = Arc::clone(app.state::<Arc<AppState>>().inner());
            tauri::async_runtime::block_on(state.shutdown());
        }
        _ => {}
    });
}
