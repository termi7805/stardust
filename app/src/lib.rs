mod assets;
mod attach;
mod client;
mod diff;
pub mod files;
mod frame;
mod fuzzy;
mod git;
mod ink;
mod launch;
mod layout;
mod log;
mod model;
mod page;
mod settings;
mod sign_in;
mod snippets;
mod syntax;
mod text;
mod theme;
mod tree;
mod ui;
mod usage;

use std::{path::PathBuf, sync::Arc, time::Duration};

use anyhow::{Context as _, Result, ensure};
use async_channel::Receiver;
use gpui::{
    App, AppContext as _, AsyncApp, Entity, QuitMode, TitlebarOptions, Window, WindowDecorations,
    WindowOptions,
};
use stardust_core::protocol::socket_path;
use stardust_texts::t;

use crate::{client::Incoming, launch::Launcher, model::Model, ui::act};

pub fn run() -> Result<()> {
    run_with(|_, _| {})
}

pub fn run_with(on_open: impl FnOnce(&mut Window, &mut App) + 'static) -> Result<()> {
    let settings = settings::Settings::load();
    settings.language.apply();
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").context(t!(app.no_runtime_dir))?;
    let runtime = PathBuf::from(runtime);
    ensure!(runtime.is_absolute(), t!(app.relative_runtime_dir));
    let mut launcher = Launcher::default();
    let (link, incoming) = client::start(socket_path(&runtime), move || launcher.launch());

    gpui_platform::application()
        .with_assets(assets::Assets)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx| {
            theme::init(cx);
            ui::init(cx);
            let model = cx.new(|_| Model::new(link));
            ui::watch_alerts(&model, cx);
            let (listener, alerted) = (model.clone(), model.clone());
            cx.spawn(async move |cx| listen(listener, incoming, cx).await).detach();
            let clock = model.clone();
            cx.spawn(async move |cx| tick(clock, cx).await).detach();

            let options = WindowOptions {
                window_bounds: Some(settings.window.bounds(cx)),
                window_min_size: Some(frame::Frame::min_size()),
                titlebar: Some(TitlebarOptions {
                    title: Some("Stardust".into()),
                    ..Default::default()
                }),
                window_decorations: Some(WindowDecorations::Client),
                app_id: Some("dev.stardust.app".into()),
                icon: assets::app_icon().map(Arc::new),
                ..Default::default()
            };
            let window = cx.open_window(options, move |window, cx| {
                let root = cx.new(|cx| ui::Root::new(model, window, cx));
                settings.window.settle(window);
                on_open(window, cx);
                root
            });
            cx.spawn(async move |cx| match window.await {
                Ok(window) => cx.update(|cx| ui::answer_alerts(&alerted, window, cx)),
                Err(e) => {
                    eprintln!("{}: {e:#}", t!(app.no_window));
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
            cx.activate(true);
        });
    Ok(())
}

async fn listen(model: Entity<Model>, incoming: Receiver<Incoming>, cx: &mut AsyncApp) {
    while let Ok(first) = incoming.recv().await {
        cx.update(|cx| {
            act(&model, cx, |model| {
                model.receive(first);
                (0..64).map_while(|_| incoming.try_recv().ok()).for_each(|m| model.receive(m));
            });
        });
    }
}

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
