use gpui::{App, WindowOptions, prelude::*};
use gpui_platform::application;
use ri_desktop::app::{RiApp, bind_app_keys, load_fonts, window_options};
use ri_desktop::components::IconAssets;
use ri_desktop::platform::config::{load_bootstrap, resolved_backend, resolved_data_dir};
use ri_desktop::platform::{LocalServerHost, install_menus};
use ri_desktop::transport::TransportHandle;

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let bootstrap = load_bootstrap()?;
    let backend = resolved_backend(&bootstrap);
    let data_dir = resolved_data_dir(&bootstrap)?;
    // Run the local server inside this process when the port is free.
    // Remote gateways and externally managed local servers are used as-is.
    let local_server = LocalServerHost::start(&backend, &data_dir)?;

    application()
        .with_assets(IconAssets)
        .run(move |cx: &mut App| {
            if let Err(err) = load_fonts(cx) {
                tracing::error!("failed to load Geist fonts: {err:#}");
            }
            bind_app_keys(cx);
            install_menus(cx);
            let transport = TransportHandle::start(
                bootstrap.clone(),
                ri_desktop::platform::CredentialStore::for_backend(&backend),
            );
            let options: WindowOptions = window_options(cx);
            cx.open_window(options, |_, cx| {
                cx.new(|cx| RiApp::new(cx, transport.clone(), bootstrap.clone()))
            })
            .unwrap();
            cx.activate(true);
        });
    // The launch callback returns before the event loop exits. Keep the server
    // in this scope so it stays alive until the desktop app has finished.
    drop(local_server);
    Ok(())
}
