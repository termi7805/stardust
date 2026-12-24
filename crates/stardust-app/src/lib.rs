//! Ventana nativa de Stardust: muestra lo que cuenta `stardustd` y le envía órdenes. No es dueña
//! de los workflows, así que cerrarla no los detiene.

mod assets;
mod client;
mod diff;
mod fuzzy;
mod launch;
mod layout;
mod log;
mod model;
mod session;
mod settings;
mod text;
mod theme;
mod ui;

use std::{path::PathBuf, sync::Arc, time::Duration};

use anyhow::{Context as _, Result, ensure};
use async_channel::Receiver;
use gpui::{
    App, AppContext as _, AsyncApp, Entity, QuitMode, TitlebarOptions, Window, WindowBounds,
    WindowOptions, px, size,
};
use stardust_core::protocol::socket_path;

use crate::{client::Incoming, launch::Launcher, model::Model, ui::act};

/// Abre la ventana y no vuelve hasta que se cierra.
pub fn run() -> Result<()> {
    run_with(|_, _| {})
}

/// Como [`run`], con acceso a la ventana recién abierta. Lo usa el ejemplo `drive`.
pub fn run_with(on_open: impl FnOnce(&mut Window, &mut App) + 'static) -> Result<()> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").context("falta XDG_RUNTIME_DIR")?;
    let runtime = PathBuf::from(runtime);
    ensure!(runtime.is_absolute(), "XDG_RUNTIME_DIR debe ser una ruta absoluta");
    let mut launcher = Launcher::default();
    let (link, incoming) = client::start(socket_path(&runtime), move || launcher.launch());

    gpui_platform::application()
        .with_assets(assets::Assets)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx| {
            theme::init(cx);
            ui::init(cx);
            let model = cx.new(|_| Model::new(link));
            let listener = model.clone();
            cx.spawn(async move |cx| listen(listener, incoming, cx).await).detach();
            let clock = model.clone();
            cx.spawn(async move |cx| tick(clock, cx).await).detach();

            let bounds = gpui::Bounds::centered(None, size(px(1480.), px(900.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(1040.), px(620.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Stardust".into()),
                    ..Default::default()
                }),
                app_id: Some("dev.stardust.app".into()),
                icon: assets::app_icon().map(Arc::new),
                ..Default::default()
            };
            let window = cx.open_window(options, |window, cx| {
                let root = cx.new(|cx| ui::Root::new(model, window, cx));
                on_open(window, cx);
                root
            });
            cx.spawn(async move |cx| {
                if let Err(e) = window.await {
                    eprintln!("no se puede abrir la ventana: {e:#}");
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
            cx.activate(true);
        });
    Ok(())
}

/// Prueba: una ventana con una sola sesión de Claude Code sobre `repo`, sin `stardustd`.
pub fn run_session(
    repo: PathBuf,
    model: Option<String>,
    on_open: impl FnOnce(&mut Window, &mut App) + 'static,
) -> Result<()> {
    let session::Link { place, ask, tell } = session::start(repo, model)?;
    gpui_platform::application()
        .with_assets(assets::Assets)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx| {
            theme::init(cx);
            ui::init(cx);
            let bounds = gpui::Bounds::centered(None, size(px(1480.), px(900.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Stardust · sesión".into()),
                    ..Default::default()
                }),
                app_id: Some("dev.stardust.app".into()),
                icon: assets::app_icon().map(Arc::new),
                ..Default::default()
            };
            let opened = cx.open_window(options, |window, cx| {
                let view = cx.new(|cx| ui::SessionView::new(place, ask, tell, window, cx));
                on_open(window, cx);
                view
            });
            cx.spawn(async move |cx| {
                if let Err(e) = opened.await {
                    eprintln!("no se puede abrir la ventana: {e:#}");
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
            cx.activate(true);
        });
    Ok(())
}

/// Pasa los mensajes del daemon al modelo, agrupando los que ya estén en la cola.
async fn listen(model: Entity<Model>, incoming: Receiver<Incoming>, cx: &mut AsyncApp) {
    while let Ok(first) = incoming.recv().await {
        cx.update(|cx| {
            act(&model, cx, |model| {
                model.receive(first);
                // Con tope, para que una ráfaga no bloquee la ventana.
                (0..64).map_while(|_| incoming.try_recv().ok()).for_each(|m| model.receive(m));
            });
        });
    }
}

/// Mantiene al día los tiempos: cada segundo con algo en marcha y, si no, cada minuto.
async fn tick(model: Entity<Model>, cx: &mut AsyncApp) {
    for second in 1..=u64::MAX {
        cx.background_executor().timer(Duration::from_secs(1)).await;
        cx.update(|cx| {
            if second.is_multiple_of(60) || model.read(cx).anything_running() {
                act(&model, cx, Model::tick);
            }
        });
    }
}
