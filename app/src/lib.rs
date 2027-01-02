mod agent;
mod assets;
mod attach;
mod client;
mod comments;
mod diff;
mod editors;
mod edits;
mod file_icon;
pub mod files;
mod fixes;
mod footprint;
mod frame;
mod fuzzy;
mod git;
mod graph;
mod history;
mod ink;
mod install;
mod launch;
mod layout;
mod lines;
mod log;
mod model;
mod output;
mod own;
mod page;
mod pairs;
mod record;
mod replace;
mod review;
mod route;
mod rules;
mod scale;
mod search;
mod settings;
mod sheet;
mod sign_in;
mod snippets;
mod supplies;
mod syntax;
mod talk;
mod terminal;
mod text;
mod theme;
mod tree;
mod ui;
mod usage;
mod watching;

use std::time::Duration;

use anyhow::{Result, anyhow};
use async_channel::Receiver;
use gpui::{App, AppContext as _, AsyncApp, Entity, QuitMode, Window};
use stardust_core::protocol::socket_path;
use stardust_texts::{failure, t};

use crate::{client::Incoming, frame::Which, launch::Launcher, model::Model, ui::act};

pub fn run() -> Result<()> {
    run_with(|_, _| {})
}

pub fn run_with(on_open: impl FnOnce(&mut Window, &mut App) + 'static) -> Result<()> {
    let settings = settings::Settings::load();
    settings.language.apply();
    let runtime = stardust_system::runtime().map_err(|e| anyhow!(failure(&e.into())))?;
    let mut launcher = Launcher::default();
    let (link, incoming) =
        client::start(socket_path(&runtime), launch::beside("stardustd").ok(), move || {
            launcher.launch()
        });

    gpui_platform::application()
        .with_assets(assets::Assets)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx| {
            theme::init(cx);
            scale::init(settings.sizes, cx);
            cx.on_app_quit(|_| {
                review::leave();
                terminal::wait();
                async {}
            })
            .detach();
            ui::init(cx);
            let model = cx.new(|_| {
                let mut model = Model::new(link);
                model.watch_texts = settings.watch_texts;
                model
            });
            ui::watch_alerts(&model, cx);
            let (listener, alerted) = (model.clone(), model.clone());
            cx.spawn(async move |cx| listen(listener, incoming, cx).await).detach();
            let clock = model.clone();
            cx.spawn(async move |cx| tick(clock, cx).await).detach();

            let options = settings.window.options(Which::Main, "Stardust".into(), 0, cx);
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
    review::leave();
    terminal::wait();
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
