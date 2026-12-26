use std::{cell::Cell, fs, rc::Rc};

use gpui::{AnyWindowHandle, AsyncApp, EntityInputHandler, Focusable, Keystroke, QuitMode};
use tempfile::TempDir;

use super::*;
use crate::{
    client::Link,
    files::{Clash, Order},
    ui::Quit,
};

struct Stage {
    main: WindowHandle<Root>,
    dir: TempDir,
}

fn play(scene: impl AsyncFnOnce(&Stage, &mut AsyncApp) + 'static) {
    let done = Rc::new(Cell::new(false));
    let ended = done.clone();
    let app = gpui_platform::headless().with_quit_mode(QuitMode::Explicit);
    app.run(move |cx| {
        crate::theme::init(cx);
        crate::ui::init(cx);
        let model = cx.new(|_| Model::new(Link::for_test().0));
        let main = cx.open_window(Default::default(), |window, cx| {
            cx.new(|cx| Root::new(model, window, cx))
        });
        cx.spawn(async move |cx| {
            let dir = tempfile::tempdir().unwrap();
            for (path, text) in [
                ("uno/a.txt", "a1\na2\na3\n"),
                ("uno/b.txt", "b\n"),
                ("uno/dentro/c.txt", "c\n"),
                ("dos/d.txt", "d\n"),
            ] {
                let path = dir.path().join(path);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, text).unwrap();
            }
            let stage = Stage { main: main.await.unwrap(), dir };
            scene(&stage, cx).await;
            ended.set(true);
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    assert!(done.get());
}

async fn until(cx: &mut AsyncApp, what: &str, done: impl Fn(&mut App) -> bool) {
    for _ in 0..500 {
        if cx.update(|cx| done(cx)) {
            return;
        }
        cx.background_executor().timer(Duration::from_millis(10)).await;
    }
    panic!("no ha llegado a pasar: {what}");
}

type Own = WindowHandle<FilesWindow>;

impl Stage {
    fn root(&self, folder: &str) -> files::Root {
        files::Root::new(self.dir.path().join(folder))
    }

    fn text(&self, path: &str) -> String {
        fs::read_to_string(self.dir.path().join(path)).unwrap()
    }

    fn write(&self, path: &str, text: &str) {
        fs::write(self.dir.path().join(path), text).unwrap();
    }

    fn on<R>(
        &self,
        cx: &mut AsyncApp,
        run: impl FnOnce(&mut Root, &mut Window, &mut Context<Root>) -> R,
    ) -> R {
        self.main.update(cx, run).unwrap()
    }

    async fn edit(&self, folder: &str, path: &str, text: &str, cx: &mut AsyncApp) {
        let ask = OpenFile { root: self.root(folder), path: path.into(), lines: None };
        self.on(cx, |main, window, cx| main.open_file(&ask, window, cx));
        let own = cx.update(|cx| desk::own(&ask.root, cx));
        let files = match own {
            Some(own) => own.update(cx, |own, _, _| own.files().clone()).unwrap(),
            None => self.on(cx, |main, _, _| main.files.clone()),
        };
        let window: AnyWindowHandle = own.map_or(self.main.into(), Into::into);
        let (path, text) = (ask.root.join(&ask.path), text.to_owned());
        until(cx, "abrir y escribir", move |cx| {
            let write = |files: &mut FileView, window: &mut Window, cx: &mut Context<FileView>| {
                files.replace_text_in_range(None, &text, window, cx);
                files.is_unsaved(&path)
            };
            let written = window
                .update(cx, |_, window, cx| files.update(cx, |files, cx| write(files, window, cx)));
            written.unwrap()
        })
        .await;
    }

    async fn apart(&self, folder: &str, cx: &mut AsyncApp) -> Own {
        let root = self.root(folder);
        self.on(cx, |main, window, cx| {
            main.explorer.update(cx, |explorer, cx| explorer.go(&root, cx));
            main.open_window(&OpenWindow, window, cx);
        });
        let wanted = root.clone();
        until(cx, "abrir la ventana", move |cx| desk::own(&wanted, cx).is_some()).await;
        cx.update(|cx| desk::own(&root, cx)).unwrap()
    }

    fn unsaved(&self, cx: &mut AsyncApp) -> Vec<Vec<String>> {
        cx.update(|cx| desk::views(cx).map(|files| files.read(cx).unsaved()).collect())
    }

    fn leaves(&self, cx: &mut AsyncApp) -> bool {
        self.on(cx, |main, window, cx| main.may_leave(window, cx))
    }

    fn save_and_leave(&self, cx: &mut AsyncApp) {
        self.on(cx, |main, window, cx| {
            main.farewell.update(cx, |farewell, cx| farewell.save(window, cx));
        });
    }

    fn asks(&self, cx: &mut AsyncApp) -> bool {
        self.on(cx, |main, _, cx| {
            main.farewell.update(cx, |farewell, cx| farewell.asked(cx).is_some())
        })
    }
}

fn windows(cx: &mut AsyncApp) -> usize {
    cx.update(|cx| cx.windows().len())
}

#[test]
fn tabs_move_with_their_place_and_what_is_not_saved() {
    play(async |stage, cx| {
        stage.edit("uno", "b.txt", "B", cx).await;
        stage.edit("uno", "a.txt", "A", cx).await;
        stage.edit("dos", "d.txt", "D", cx).await;
        let own = stage.apart("uno", cx).await;
        assert_eq!(stage.unsaved(cx), [vec!["d.txt"], vec!["b.txt", "a.txt"]]);
        stage.edit("uno", "a.txt", "+", cx).await;
        assert_eq!(stage.unsaved(cx), [vec!["d.txt"], vec!["b.txt", "a.txt"]], "va a su ventana");
        let files = own.update(cx, |own, _, _| own.files().clone()).unwrap();
        own.update(cx, |_, window, cx| {
            files.update(cx, |files, cx| files.save_all(window, cx));
        })
        .unwrap();
        until(cx, "guardar", move |cx| files.read(cx).unsaved().is_empty()).await;
        assert_eq!(
            (stage.text("uno/a.txt"), stage.text("uno/b.txt")),
            ("A+a1\na2\na3\n".into(), "Bb\n".into())
        );
        assert_eq!(stage.text("dos/d.txt"), "d\n");
        let again = stage.apart("uno", cx).await;
        assert!(again == own && windows(cx) == 2, "una por carpeta");
    });
}

#[test]
fn cancelling_leaves_every_window_open() {
    play(async |stage, cx| {
        stage.edit("uno", "a.txt", "A", cx).await;
        stage.apart("uno", cx).await;
        stage.edit("dos", "d.txt", "D", cx).await;
        assert!(!stage.leaves(cx) && stage.asks(cx));
        stage.on(cx, |main, window, cx| main.dismiss(&Dismiss, window, cx));
        assert!(!stage.asks(cx) && windows(cx) == 2);
        assert_eq!(stage.unsaved(cx), [["d.txt"], ["a.txt"]]);
        assert_eq!(
            (stage.text("uno/a.txt"), stage.text("dos/d.txt")),
            ("a1\na2\na3\n".into(), "d\n".into())
        );
    });
}

#[test]
fn saving_everything_closes_every_window() {
    play(async |stage, cx| {
        stage.edit("uno", "a.txt", "A", cx).await;
        stage.apart("uno", cx).await;
        stage.edit("dos", "d.txt", "D", cx).await;
        assert!(!stage.leaves(cx));
        stage.save_and_leave(cx);
        until(cx, "cerrar", |cx| cx.windows().is_empty()).await;
        assert_eq!(
            (stage.text("uno/a.txt"), stage.text("dos/d.txt")),
            ("Aa1\na2\na3\n".into(), "Dd\n".into())
        );
    });
}

#[test]
fn leaving_anyway_writes_nothing() {
    play(async |stage, cx| {
        stage.edit("uno", "a.txt", "A", cx).await;
        stage.apart("uno", cx).await;
        assert!(!stage.leaves(cx), "también cuenta lo de la otra ventana");
        stage.on(cx, |main, window, cx| {
            main.farewell.update(cx, |farewell, cx| farewell.leave(window, cx));
        });
        until(cx, "cerrar", |cx| cx.windows().is_empty()).await;
        assert_eq!(stage.text("uno/a.txt"), "a1\na2\na3\n");
    });
}

#[test]
fn a_failed_save_closes_nothing() {
    play(async |stage, cx| {
        stage.edit("uno", "a.txt", "A", cx).await;
        stage.apart("uno", cx).await;
        stage.edit("dos", "d.txt", "D", cx).await;
        stage.write("uno/a.txt", "del agente\n");
        assert!(!stage.leaves(cx));
        stage.save_and_leave(cx);
        until(cx, "acabar de guardar", |cx| desk::views(cx).any(|f| f.read(cx).has_failed())).await;
        until(cx, "acabar", |cx| !desk::views(cx).any(|f| f.read(cx).is_saving())).await;
        assert!(windows(cx) == 2 && !stage.asks(cx));
        assert_eq!(stage.unsaved(cx), [vec![], vec!["a.txt"]]);
        assert_eq!(
            (stage.text("uno/a.txt"), stage.text("dos/d.txt")),
            ("del agente\n".into(), "Dd\n".into())
        );
    });
}

#[test]
fn a_files_window_asks_only_about_its_own() {
    play(async |stage, cx| {
        stage.edit("dos", "d.txt", "D", cx).await;
        let own = stage.apart("uno", cx).await;
        own.update(cx, |own, window, cx| own.close(window, cx)).unwrap();
        assert_eq!(windows(cx), 1, "no tenía nada sin guardar");
        let own = stage.apart("dos", cx).await;
        own.update(cx, |own, window, cx| own.close(window, cx)).unwrap();
        assert_eq!(windows(cx), 2);
        assert!(own.update(cx, |own, _, cx| own.stay(cx)).unwrap(), "preguntaba");
        assert_eq!(stage.unsaved(cx), [vec![], vec!["d.txt"]]);
    });
}

#[test]
fn the_same_file_in_two_windows_loses_nothing() {
    play(async |stage, cx| {
        stage.edit("uno/dentro", "c.txt", "1", cx).await;
        stage.apart("uno/dentro", cx).await;
        stage.edit("uno", "dentro/c.txt", "2", cx).await;
        assert!(!stage.leaves(cx));
        stage.save_and_leave(cx);
        until(cx, "acabar de guardar", |cx| {
            let saving = desk::views(cx).any(|files| files.read(cx).is_saving());
            !saving && desk::views(cx).any(|files| files.read(cx).has_failed())
        })
        .await;
        assert_eq!(windows(cx), 2);
        let (left, text) = (stage.unsaved(cx).concat(), stage.text("uno/dentro/c.txt"));
        assert_eq!(left, ["c.txt"], "una se guarda y la otra avisa");
        assert!(text == "1c\n" || text == "2c\n", "{text:?}");
    });
}

#[test]
fn renaming_and_deleting_reach_every_window() {
    play(async |stage, cx| {
        stage.edit("uno/dentro", "c.txt", "1", cx).await;
        let own = stage.apart("uno/dentro", cx).await;
        let order = |from: &str, to: &str| Order::Rename { from: from.into(), to: to.into() };
        let asked = order("dentro/c.txt", "dentro/otro.txt");
        stage.on(cx, |main, window, cx| {
            let root = files::Root::new(stage.dir.path().join("uno"));
            main.explorer.update(cx, |explorer, cx| {
                explorer.go(&root, cx);
                explorer.start(asked, window, cx);
            });
        });
        until(cx, "seguir al fichero", |cx| {
            desk::views(cx).any(|files| files.read(cx).unsaved() == ["otro.txt"])
        })
        .await;

        own.update(cx, |own, window, cx| {
            let explorer = own.explorer().clone();
            explorer.update(cx, |explorer, cx| {
                explorer.start(order("otro.txt", "fin.txt"), window, cx);
            });
            window.remove_window();
        })
        .unwrap();
        stage.edit("uno", "a.txt", "A", cx).await;
        let there = stage.dir.path().join("uno/dentro/fin.txt");
        until(cx, "acabar sin la ventana", move |_| there.exists()).await;

        stage.edit("uno", "dentro/fin.txt", "2", cx).await;
        let own = stage.apart("uno/dentro", cx).await;
        own.update(cx, |own, window, cx| {
            own.explorer().update(cx, |explorer, cx| {
                explorer.start(Order::Erase { path: "fin.txt".into() }, window, cx);
            });
        })
        .unwrap();
        until(cx, "cerrar la pestaña", |cx| {
            desk::views(cx).all(|files| !files.read(cx).unsaved().contains(&"fin.txt".into()))
        })
        .await;
        assert_eq!(stage.unsaved(cx), [vec!["a.txt"], vec![]]);
    });
}

#[test]
fn closing_a_window_halfway_through_a_rename_frees_the_other() {
    play(async |stage, cx| {
        stage.edit("uno", "dentro/c.txt", "1", cx).await;
        let own = stage.apart("uno/dentro", cx).await;
        own.update(cx, |own, window, cx| {
            own.explorer().update(cx, |explorer, cx| {
                let order = Order::Move {
                    from: "c.txt".into(),
                    into: "no-existe".into(),
                    clash: Clash::Ask,
                };
                explorer.start(order, window, cx);
            });
            window.remove_window();
        })
        .unwrap();
        let root = stage.root("uno");
        until(cx, "soltar el fichero", move |cx| {
            !desk::views(cx).any(|files| files.read(cx).is_busy(&root, Path::new("")))
        })
        .await;
        assert_eq!(stage.unsaved(cx), [["c.txt"]]);
        assert!(!stage.leaves(cx));
        stage.save_and_leave(cx);
        until(cx, "cerrar", |cx| cx.windows().is_empty()).await;
        assert_eq!(stage.text("uno/dentro/c.txt"), "1c\n");
    });
}

#[test]
fn without_the_main_window_nothing_is_lost() {
    play(async |stage, cx| {
        stage.edit("uno", "a.txt", "A", cx).await;
        let own = stage.apart("uno", cx).await;
        stage.apart("dos", cx).await;
        stage.on(cx, |_, window, _| window.remove_window());
        until(cx, "cerrar la que no tiene cambios", |cx| cx.windows().len() == 1).await;
        assert!(own.update(cx, |own, _, cx| own.stay(cx)).unwrap(), "pregunta antes de irse");
    });
}

#[test]
fn what_is_written_outlives_its_folder() {
    play(async |stage, cx| {
        stage.edit("uno", "a.txt", "A", cx).await;
        let own = stage.apart("uno", cx).await;
        std::fs::remove_dir_all(stage.dir.path().join("uno")).unwrap();
        own.update(cx, |own, window, cx| {
            own.files().update(cx, |files, cx| files.save_all(window, cx));
        })
        .unwrap();
        until(cx, "no poder guardar", |cx| {
            let saving = desk::views(cx).any(|files| files.read(cx).is_saving());
            !saving && desk::views(cx).any(|files| files.read(cx).has_failed())
        })
        .await;
        assert_eq!(stage.unsaved(cx), [vec![], vec!["a.txt"]]);
        own.update(cx, |own, window, cx| own.close(window, cx)).unwrap();
        assert!(own.update(cx, |own, _, cx| own.stay(cx)).unwrap(), "pregunta");
        assert!(!stage.leaves(cx) && windows(cx) == 2);
    });
}

#[test]
fn quitting_from_the_menu_asks_about_what_is_not_saved() {
    play(async |stage, cx| {
        stage.edit("uno", "a.txt", "A", cx).await;
        stage.apart("uno", cx).await;
        cx.update(|cx| cx.dispatch_action(&Quit));
        until(cx, "preguntar", |cx| {
            let main = desk::main(cx).unwrap();
            let asked = |main: &mut Root, _: &mut Window, cx: &mut Context<Root>| {
                main.farewell.update(cx, |farewell, cx| farewell.asked(cx).is_some())
            };
            main.update(cx, asked).unwrap()
        })
        .await;
        assert_eq!(windows(cx), 2);
        stage.save_and_leave(cx);
        until(cx, "cerrar", |cx| cx.windows().is_empty()).await;
        assert_eq!(stage.text("uno/a.txt"), "Aa1\na2\na3\n");
    });
}

#[test]
fn replacing_respects_what_is_open_and_can_be_undone() {
    play(async |stage, cx| {
        stage.write("uno/e.txt", "a9\r\n");
        stage.edit("uno", "a.txt", "+", cx).await;
        stage.apart("dos", cx).await;
        let root = stage.root("uno");
        let contents = stage.on(cx, |main, window, cx| {
            main.explorer.update(cx, |explorer, cx| {
                explorer.go(&root, cx);
                explorer.find_text(window, cx);
                explorer.contents()
            })
        });
        let ready = |cx: &mut AsyncApp, text: &'static str| {
            contents.update(cx, |contents, cx| contents.write(text, "z", cx));
            let contents = contents.clone();
            async move |cx: &mut AsyncApp| {
                until(cx, "buscar", move |cx| contents.read(cx).is_ready()).await;
            }
        };
        let done = contents.clone();
        let ended = async move |cx: &mut AsyncApp| {
            let seen = done.clone();
            until(cx, "acabar", move |cx| seen.read(cx).skipped().is_some()).await;
            done.read_with(cx, |contents, _| contents.skipped()).unwrap()
        };
        ready(cx, "a")(cx).await;
        contents.update(cx, |contents, cx| contents.replace_all(cx));
        let open = [("a.txt".into(), crate::replace::Why::Open)];
        assert_eq!(ended(cx).await, open);
        assert_eq!(
            (stage.text("uno/a.txt"), stage.text("uno/e.txt")),
            ("a1\na2\na3\n".into(), "z9\r\n".into())
        );
        assert_eq!(stage.unsaved(cx).concat(), ["a.txt"]);

        contents.update(cx, |contents, cx| contents.undo_last(cx));
        assert_eq!(ended(cx).await, []);
        assert_eq!(stage.text("uno/e.txt"), "a9\r\n");

        let files = stage.on(cx, |main, _, _| main.files.clone());
        stage.on(cx, |_, window, cx| {
            files.update(cx, |files, cx| files.save_all(window, cx));
        });
        let saved = files.clone();
        until(cx, "guardar", move |cx| {
            let files = saved.read(cx);
            files.unsaved().is_empty() && !files.is_saving()
        })
        .await;
        ready(cx, "a1")(cx).await;
        contents.update(cx, |contents, cx| contents.replace_all(cx));
        assert_eq!(ended(cx).await, []);
        assert_eq!(stage.text("uno/a.txt"), "+z\na2\na3\n");
        let whole = stage.root("uno").join("a.txt".as_ref());
        cx.update(|cx| assert!(!files.read(cx).is_open_and_busy(&whole), "vuelve a quedar libre"));
    });
}

#[test]
fn the_text_of_a_file_is_edited_with_the_keyboard() {
    play(async |stage, cx| {
        stage.write("uno/f.rs", "\nfn a() {\n    b();\n}\n");
        let page = |cx: &mut AsyncApp| {
            stage.on(cx, |main, _, cx| main.files.read(cx).seen()).unwrap_or_default()
        };
        stage.edit("uno", "f.rs", "(", cx).await;
        assert_eq!(page(cx), "(|)\nfn a() {\n    b();\n}\n");
        let press = |cx: &mut AsyncApp, keys: &str| {
            for keys in keys.split(' ') {
                let os = cx.update(|cx| cx.platform_info().os);
                let keys = Keystroke::parse_with_os(keys, os).unwrap();
                let press = |_, window: &mut Window, cx: &mut App| {
                    window.draw(cx).clear(cx);
                    window.dispatch_keystroke(keys, cx);
                };
                AnyWindowHandle::from(stage.main).update(cx, press).unwrap();
            }
        };
        press(cx, "backspace");
        assert_eq!(page(cx), "|\nfn a() {\n    b();\n}\n");
        press(cx, "down down");
        press(cx, "secondary-/");
        assert_eq!(page(cx), "\nfn a() {\n|    // b();\n}\n");
        press(cx, "secondary-z");
        press(cx, "alt-up");
        assert_eq!(page(cx), "\n|    b();\nfn a() {\n}\n");
        press(cx, "alt-down shift-alt-down");
        assert_eq!(page(cx), "\nfn a() {\n    b();\n|    b();\n}\n");
        press(cx, "shift-tab");
        assert_eq!(page(cx), "\nfn a() {\n    b();\n|b();\n}\n");
        let focused = |cx: &mut AsyncApp| {
            stage.on(cx, |main, window, cx| main.files.focus_handle(cx).is_focused(window))
        };
        press(cx, "shift-tab");
        assert!(focused(cx), "sin sangría que quitar no se escapa");
        press(cx, "f6");
        assert!(!focused(cx));
    });
}

#[test]
fn closed_files_open_again_from_the_last_one() {
    play(async |stage, cx| {
        for name in ["a.txt", "b.txt", "dentro/c.txt"] {
            stage.edit("uno", name, "x", cx).await;
        }
        let files = stage.on(cx, |main, _, _| main.files.clone());
        stage.on(cx, |_, window, cx| files.update(cx, |files, cx| files.save_all(window, cx)));
        let saved = files.clone();
        until(cx, "guardar", move |cx| saved.read(cx).unsaved().is_empty()).await;
        stage.on(cx, |_, window, cx| files.update(cx, |files, cx| files.shut(window, cx)));
        fs::remove_file(stage.dir.path().join("uno/b.txt")).unwrap();
        let reopen = |cx: &mut AsyncApp| {
            stage.on(cx, |main, window, cx| main.reopen(&ReopenFile, window, cx))
        };
        let seen = |text: &'static str| {
            let files = files.clone();
            async move |cx: &mut AsyncApp| {
                until(cx, text, move |cx| files.read(cx).seen().as_deref() == Some(text)).await
            }
        };
        let root = stage.root("uno");
        let open = |cx: &mut AsyncApp| files.read_with(cx, |files, _| files.open_in(&root));
        assert_eq!(open(cx), 0);
        reopen(cx);
        seen("x|c\n")(cx).await;
        reopen(cx);
        seen("x|a1\na2\na3\n")(cx).await;
        assert_eq!(open(cx), 2, "el borrado se salta");
        reopen(cx);
        assert_eq!(open(cx), 2);
        assert!(stage.on(cx, |main, _, cx| main.model.read(cx).notice.is_some()));
    });
}
