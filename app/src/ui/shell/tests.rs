use std::{
    cell::{Cell, RefCell},
    fs,
    rc::Rc,
};

use gpui::{AnyWindowHandle, AsyncApp, EntityInputHandler, Focusable, Keystroke, QuitMode};
use stardust_core::protocol::ServerMessage;
use tempfile::TempDir;

use super::*;
use crate::{
    client::{Incoming, Link},
    diff::DiffText,
    files::{Clash, Order},
    model::{
        Tab,
        tests::{session, worktree},
    },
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
            main.open_apart(root.clone(), window, cx);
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
fn a_new_text_size_reaches_every_window() {
    use crate::scale::{self, Part, Sizes, Step};
    play(async |stage, cx| {
        stage.edit("uno", "a.txt", "A", cx).await;
        let own = stage.apart("uno", cx).await;
        let all: [AnyWindowHandle; 2] = [stage.main.into(), own.into()];
        let rems = move |cx: &mut App| {
            all.map(|window| {
                let seen = window.update(cx, |_, window, cx| {
                    window.draw(cx).clear(cx);
                    window.rem_size()
                });
                seen.unwrap()
            })
        };
        assert_eq!(cx.update(rems), [gpui::px(16.); 2]);
        let larger = Sizes::default().after(&[Part::Interface], Step::Larger);
        cx.update(|cx| scale::init(larger, cx));
        assert_eq!(cx.update(rems), [px(16.); 2]);
        assert_eq!((px(10.), code_px(10.)), (gpui::px(11.), gpui::px(10.)));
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

mod attaching {
    use std::path::PathBuf;

    use stardust_core::{
        DiffStat, Origin, Project, ProjectDefaults, ProjectId, SessionId, ToolCall, Worktree,
        WorktreeId,
        protocol::{Reply, ServerMessage, System},
        run::{Abilities, Content, Entry, Report, Transcript},
    };

    use super::*;
    use crate::{
        client::{Incoming, SUBSCRIBE_ID, Status},
        talk::{Session, SessionStatus},
    };

    impl Stage {
        pub(super) fn with_sessions(&self, sessions: &[(u32, &str, &str)], cx: &mut AsyncApp) {
            let project = |id, name: &str| Project {
                id: ProjectId(id),
                name: name.into(),
                repo: self.dir.path().join(name),
                created_at: 0,
                defaults: ProjectDefaults::default(),
            };
            let run = |(id, title, _): &(u32, &str, &str)| {
                let mut run = Session {
                    id: SessionId(*id),
                    title: (*title).into(),
                    worktree: WorktreeId(*id),
                    engine: Default::default(),
                    status: SessionStatus::Done,
                    turn: crate::talk::Turn { number: 1, started_at: 0 },
                    archived: *title == "archivada",
                    model: None,
                    created_at: u64::from(*id),
                    subagents: vec![],
                }
                .run();
                let can = Abilities { say: *title != "muda", ..Abilities::default() };
                run.apply(Report::Connected { can }).unwrap();
                run.into()
            };
            let worktree = |(id, _, folder): &(u32, &str, &str)| {
                let origin = Origin {
                    repo: self.dir.path().join(folder),
                    path: self.dir.path().join(format!("copia-{id}")),
                    branch: format!("rama-{id}"),
                    base_branch: "main".into(),
                    base: "c0".into(),
                };
                let mut worktree = Worktree::new(WorktreeId(*id), origin, 0);
                worktree.enter(SessionId(*id)).unwrap();
                worktree.created();
                worktree.leave(SessionId(*id));
                worktree.saved(Some(("c0".into(), DiffStat::default())));
                worktree
            };
            let state = Reply::State {
                events: vec![],
                system: System { running_nodes: 0, max_running: 2, available_mb: 1, total_mb: 2 },
                runs: sessions.iter().map(run).collect(),
                projects: vec![project(1, "uno"), project(2, "dos")],
                worktrees: sessions.iter().map(worktree).collect(),
                commands: vec![],
                tasks: vec![],
                security: Default::default(),
                permission_mode: Default::default(),
                watched: vec![],
            };
            self.on(cx, |main, _, cx| {
                act(&main.model, cx, |m| {
                    m.receive(Incoming::Status(Status::Online));
                    let reply = ServerMessage::Reply { id: SUBSCRIBE_ID, result: Ok(state) };
                    m.receive(Incoming::Message(reply));
                });
            });
        }

        pub(super) fn go(&self, view: View, cx: &mut AsyncApp) {
            self.on(cx, |main, _, cx| act(&main.model, cx, |m| m.show(view)));
        }

        fn ask(&self, folder: &str, path: &str, cx: &mut AsyncApp) {
            let root = self.root(folder);
            self.on(cx, |main, window, cx| {
                main.explorer.update(cx, |explorer, cx| {
                    if !explorer.arrive(&root, window, cx) {
                        explorer.go(&root, cx);
                    }
                    explorer.attach(path.as_ref(), Default::default(), window, cx);
                });
            });
        }

        pub(super) fn press(
            &self,
            window: impl Into<AnyWindowHandle>,
            keys: &str,
            cx: &mut AsyncApp,
        ) {
            let window = window.into();
            for keys in keys.split(' ') {
                let os = cx.update(|cx| cx.platform_info().os);
                let keys = Keystroke::parse_with_os(keys, os).unwrap();
                let press = |_, window: &mut Window, cx: &mut App| {
                    window.draw(cx).clear(cx);
                    window.dispatch_keystroke(keys, cx);
                };
                window.update(cx, press).unwrap();
            }
        }

        fn offered(&self, cx: &mut AsyncApp) -> Option<Vec<String>> {
            self.on(cx, |main, _, cx| main.explorer.read(cx).offered(cx))
        }

        fn draft(&self, cx: &mut AsyncApp) -> (View, String, Vec<PathBuf>, bool) {
            self.on(cx, |main, window, cx| {
                let view = main.model.read(cx).view;
                let ((text, files), focus) = match view {
                    View::Session(_) => main.run.read(cx).draft(cx),
                    _ => main.start.read(cx).draft(cx),
                };
                (view, text, files, focus.is_focused(window) && !main.model.read(cx).viewing)
            })
        }
    }

    const THREE: [(u32, &str, &str); 6] = [
        (1, "primera", "uno"),
        (2, "segunda", "uno"),
        (3, "de otro", "dos"),
        (4, "archivada", "uno"),
        (5, "muda", "uno"),
        (6, "tercera", "uno"),
    ];

    #[test]
    fn a_file_goes_to_the_chosen_session_and_keeps_what_was_written() {
        play(async |stage, cx| {
            stage.with_sessions(&THREE, cx);
            stage.go(View::Session(SessionId(1)), cx);
            stage.on(cx, |main, window, cx| {
                main.run.update(cx, |run, cx| run.write("ya escrito", window, cx));
            });
            stage.ask("uno", "a.txt", cx);
            assert_eq!(stage.offered(cx).unwrap(), ["primera", "tercera", "segunda"]);

            stage.press(stage.main, "down down enter", cx);
            let file = |path: &str| stage.dir.path().join(path);
            let (view, text, files, focused) = stage.draft(cx);
            assert_eq!((view, &text[..]), (View::Session(SessionId(6)), ""));
            assert_eq!((files, focused), (vec![file("uno/a.txt")], true));
            assert_eq!(stage.offered(cx), None);

            stage.ask("uno", "dentro", cx);
            assert_eq!(stage.offered(cx).unwrap(), ["tercera", "segunda", "primera"]);
            stage.press(stage.main, "up enter", cx);
            let (view, text, files, focused) = stage.draft(cx);
            assert_eq!((view, files), (View::Session(SessionId(1)), vec![]));
            assert!(text.starts_with("ya escrito") && text.contains("dentro/`") && focused);

            stage.ask("uno", "b.txt", cx);
            stage.press(stage.main, "down enter", cx);
            let (view, again, files, focused) = stage.draft(cx);
            assert_eq!((view, again), (View::Session(SessionId(1)), text));
            assert!(files == [file("uno/b.txt")] && focused, "en la que ya se veía");
        });
    }

    fn enter(stage: &Stage, id: u32, cx: &mut AsyncApp) {
        stage.on(cx, |main, _, cx| act(&main.model, cx, |m| m.open_session(SessionId(id))));
    }

    fn heard(stage: &Stage, all: &[Content], cx: &mut AsyncApp) {
        let entries = all.iter().enumerate();
        let entries = entries
            .map(|(ix, content)| Entry { id: (ix as u64 + 1).into(), content: content.clone() });
        let said = Transcript { entries: entries.collect(), ..Transcript::default() };
        stage.on(cx, |main, _, cx| {
            main.model.update(cx, |m, cx| {
                m.open.as_mut().unwrap().conversation = Some(said.into());
                cx.emit(Changes::TALK);
            });
        });
    }

    fn person(text: &str) -> Content {
        Content::Person { text: text.into(), files: vec![] }
    }

    fn agent(text: &str) -> Content {
        Content::Agent { text: text.into() }
    }

    #[test]
    fn earlier_messages_come_back_without_losing_or_sending_anything() {
        play(async |stage, cx| {
            stage.with_sessions(&THREE, cx);
            enter(stage, 1, cx);
            let said = [person("uno"), agent("hecho"), person("dos\nlíneas"), agent("hecho")];
            heard(stage, &said, cx);
            let text = |cx: &mut AsyncApp| stage.draft(cx).1;
            stage.press(stage.main, "down", cx);
            assert_eq!(text(cx), "");
            stage.press(stage.main, "up", cx);
            assert_eq!(text(cx), "dos\nlíneas");
            stage.press(stage.main, "up", cx);
            assert_eq!(text(cx), "uno");
            stage.press(stage.main, "up", cx);
            assert_eq!(text(cx), "uno", "no hay ninguno antes");
            stage.press(stage.main, "down", cx);
            assert_eq!(text(cx), "dos\nlíneas");
            stage.press(stage.main, "left up", cx);
            assert_eq!(text(cx), "dos\nlíneas", "al moverse por él, las flechas son del texto");
            stage.press(stage.main, "ctrl-end down", cx);
            assert_eq!(text(cx), "", "vuelve a quedar vacío");

            stage.press(stage.main, "up backspace up", cx);
            assert_eq!(text(cx), "dos\nlínea", "lo cambiado no se pierde");
            enter(stage, 2, cx);
            stage.press(stage.main, "up", cx);
            assert_eq!(text(cx), "");
            enter(stage, 1, cx);
            assert_eq!(text(cx), "dos\nlínea");
        });
    }

    #[test]
    fn a_conversation_is_searched_with_the_keyboard() {
        play(async |stage, cx| {
            stage.with_sessions(&THREE, cx);
            enter(stage, 1, cx);
            stage.press(stage.main, "ctrl-f", cx);
            let state = |main: &mut Root, _: &mut Window, cx: &mut Context<Root>| {
                main.run.read(cx).found(cx)
            };
            assert_eq!(stage.on(cx, state), None, "todavía no hay nada");
            let long = "relleno\n\n".repeat(200);
            let run = ToolCall { detail: "cargo test token".into(), ..ToolCall::default() };
            let mut said =
                vec![person("el token"), Content::Tool(run), agent(&long), agent("Otro TOKEN")];
            heard(stage, &said, cx);
            stage.press(stage.main, "a ctrl-f t o k e n", cx);
            assert!(!stage.draft(cx).3);
            let main = stage.main;
            let wait = async |wanted: (usize, Option<usize>), cx: &mut AsyncApp| {
                until(cx, "encontrar", move |cx| main.update(cx, state).unwrap() == Some(wanted))
                    .await;
            };
            wait((3, Some(2)), cx).await;
            stage.press(stage.main, "enter", cx);
            assert_eq!(stage.on(cx, state), Some((3, Some(0))));
            stage.press(stage.main, "f3", cx);
            assert_eq!(stage.on(cx, state), Some((3, Some(1))));
            said.push(agent("y un token más"));
            heard(stage, &said, cx);
            wait((4, Some(1)), cx).await;
            stage.press(stage.main, "shift-enter shift-f3", cx);
            assert_eq!(stage.on(cx, state), Some((4, Some(3))));
            stage.press(stage.main, "escape", cx);
            assert_eq!(stage.on(cx, state), None);
            let (view, text, _, focused) = stage.draft(cx);
            assert_eq!((view, &text[..], focused), (View::Session(SessionId(1)), "a", true));
        });
    }

    #[test]
    fn a_new_session_starts_in_the_project_of_the_file() {
        play(async |stage, cx| {
            stage.with_sessions(&THREE, cx);
            for (folder, path) in [("dos", "d.txt"), ("uno", "a.txt")] {
                stage.ask(folder, path, cx);
                stage.press(stage.main, "enter", cx);
                let (view, _, files, focused) = stage.draft(cx);
                assert!(view == View::NewSession && focused);
                assert_eq!(files.last(), Some(&stage.dir.path().join(folder).join(path)));
                let repo = stage.on(cx, |main, _, cx| main.start.read(cx).place_name(cx));
                assert_eq!(repo.as_deref(), Some(folder));
            }
        });
    }

    #[test]
    fn many_sessions_are_searched_and_escape_gives_the_focus_back() {
        play(async |stage, cx| {
            let names: Vec<_> = (1..=30).map(|n| format!("tarea {n}")).collect();
            let all: Vec<_> = (1..).zip(&names).map(|(id, name)| (id, &name[..], "uno")).collect();
            stage.with_sessions(&all, cx);
            stage.ask("uno", "a.txt", cx);
            assert_eq!(stage.offered(cx).unwrap().len(), 30);
            stage.press(stage.main, "escape", cx);
            assert_eq!(stage.offered(cx), None);
            stage.on(cx, |main, window, cx| {
                assert!(main.explorer.read(cx).in_tree_focus(window));
            });
            stage.ask("uno", "a.txt", cx);
            stage.press(stage.main, "z z enter", cx);
            assert_eq!(stage.offered(cx), Some(vec![]), "sin resultados no elige nada");
            stage.press(stage.main, "backspace backspace 1 7", cx);
            assert_eq!(stage.offered(cx).unwrap(), ["tarea 17"]);
            stage.press(stage.main, "enter", cx);
            assert_eq!(stage.draft(cx).0, View::Session(SessionId(17)));
        });
    }

    #[test]
    fn the_files_window_attaches_in_the_main_one() {
        play(async |stage, cx| {
            stage.with_sessions(&THREE, cx);
            let own = stage.apart("uno", cx).await;
            own.update(cx, |own, window, cx| {
                own.explorer().update(cx, |explorer, cx| {
                    explorer.attach("a.txt".as_ref(), Default::default(), window, cx);
                });
            })
            .unwrap();
            stage.press(own, "down enter", cx);
            let (view, _, files, focused) = stage.draft(cx);
            assert_eq!(view, View::Session(SessionId(6)));
            assert!(files == [stage.dir.path().join("uno/a.txt")] && focused);
        });
    }
}

#[cfg(unix)]
#[test]
fn the_changes_of_a_session_show_expand_and_give_the_keyboard_back() {
    play(async |stage, cx| {
        stage.on(cx, |main, window, cx| {
            act(&main.model, cx, |m| {
                let run = ServerMessage::Run(session().run().into());
                m.receive(Incoming::Message(run));
                m.open_session(session().id);
            });
            let run = main.run.clone();
            assert!(!run.update(cx, |run, cx| run.switch_changes(window, cx)), "no hay cambios");
            act(&main.model, cx, |m| {
                let worktree = worktree(8, "/r", Some("aaa1"));
                m.receive(Incoming::Message(ServerMessage::Worktree { worktree }));
                let text = Rc::new(RefCell::new(DiffText::parse("")));
                m.open.as_mut().unwrap().diff = Some(("aaa1".into(), text, false));
            });
        });
        let shows = |main: &mut Root, window: &mut Window, cx: &mut Context<Root>| {
            main.run.read(cx).shows_changes(window, cx)
        };
        let switch = |main: &mut Root, window: &mut Window, cx: &mut Context<Root>| {
            main.run.update(cx, |run, cx| run.switch_changes(window, cx));
        };
        let expanded = |main: &mut Root, _: &mut Window, cx: &mut Context<Root>| {
            main.model.read(cx).expanded()
        };
        if stage.on(cx, shows) {
            stage.on(cx, switch);
        }
        stage.on(cx, switch);
        assert!(stage.on(cx, shows) && !stage.on(cx, expanded));

        stage.on(cx, |main, _, cx| act(&main.model, cx, |m| m.show_tab(Tab::Changes)));
        let before = stage.on(cx, |_, window, cx| window.focused(cx).unwrap());
        assert!(stage.on(cx, expanded) && stage.on(cx, shows));
        stage.on(cx, |main, window, cx| main.dismiss(&Dismiss, window, cx));
        assert!(!stage.on(cx, expanded) && stage.on(cx, shows));
        assert!(stage.on(cx, move |_, window, _| !before.is_focused(window)), "vuelve al mensaje");

        stage.on(cx, |main, _, cx| act(&main.model, cx, |m| m.show_tab(Tab::Changes)));
        stage.on(cx, switch);
        assert!(!stage.on(cx, expanded) && !stage.on(cx, shows));
    });
}

mod terminals {
    use std::{path::Path, sync::Mutex};

    use stardust_core::{
        Project, ProjectDefaults, ProjectId,
        protocol::{Reply, ServerMessage, System},
    };
    use stardust_system::shell::Launch;

    use super::*;
    use crate::{
        client::{Incoming, SUBSCRIBE_ID, Status},
        model::DockTab,
    };

    const HERE: ProjectId = ProjectId(1);

    impl Stage {
        fn in_project(&self, cx: &mut AsyncApp) {
            let project = Project {
                id: HERE,
                name: "uno".into(),
                repo: self.dir.path().join("uno"),
                created_at: 0,
                defaults: ProjectDefaults::default(),
            };
            let state = Reply::State {
                events: vec![],
                system: System { running_nodes: 0, max_running: 2, available_mb: 1, total_mb: 2 },
                runs: vec![],
                projects: vec![project],
                worktrees: vec![],
                commands: vec![],
                tasks: vec![],
                security: Default::default(),
                permission_mode: Default::default(),
                watched: vec![],
            };
            self.on(cx, |main, _, cx| {
                main.terminals.update(cx, |all, _| {
                    all.launch = |folder: &Path| Launch {
                        shell: Some(("/bin/sh".into(), vec![])),
                        folder: folder.into(),
                        apart: None,
                    };
                });
                act(&main.model, cx, |m| {
                    m.receive(Incoming::Status(Status::Online));
                    let result = Ok(state);
                    let reply = ServerMessage::Reply { id: SUBSCRIBE_ID, result };
                    m.receive(Incoming::Message(reply));
                    m.show(View::Project(HERE));
                });
            });
        }

        fn toggle(&self, cx: &mut AsyncApp) {
            self.on(cx, |main, window, cx| {
                main.terminals.update(cx, |all, cx| all.toggle(window, cx));
            });
        }

        fn open(&self, cx: &mut AsyncApp) -> usize {
            self.on(cx, |main, _, cx| main.model.read(cx).terminals().len())
        }

        fn type_in(&self, text: &str, cx: &mut AsyncApp) {
            let text = text.to_owned();
            self.on(cx, |main, window, cx| {
                let shown = main.terminals.read(cx).shown(cx).unwrap();
                shown.update(cx, |view, cx| {
                    view.replace_text_in_range(None, &text, window, cx);
                    view.send(vec![b'\r'], cx);
                });
            });
        }

        async fn busy(&self, cx: &mut AsyncApp) {
            self.type_in("sleep 300 & echo $! > pid; wait", cx);
            let main = self.main;
            until(cx, "que trabaje", move |cx| {
                let names = |main: &mut Root, _: &mut Window, cx: &mut Context<Root>| {
                    main.terminals.read(cx).all_running(cx)
                };
                main.update(cx, names).unwrap() == ["sleep"]
            })
            .await;
        }

        fn close(&self, cx: &mut AsyncApp) -> bool {
            self.on(cx, |main, _, cx| {
                let all = main.terminals.clone();
                all.update(cx, |all, cx| all.close_shown(cx));
                all.read(cx).question().is_some()
            })
        }

        fn shown(&self, cx: &mut AsyncApp) -> Option<DockTab> {
            self.on(cx, |main, _, cx| main.model.read(cx).dock())
        }
    }

    #[test]
    fn a_terminal_opens_in_the_project_hides_and_goes_on() {
        play(async |stage, cx| {
            stage.in_project(cx);
            stage.toggle(cx);
            assert_eq!(stage.open(cx), 1);
            stage.type_in("pwd > donde; read x; echo \"$x\" > leido", cx);
            let place = stage.dir.path().join("uno");
            let read = place.join("donde");
            until(cx, "la carpeta", move |_| fs::metadata(&read).is_ok_and(|m| m.len() > 0)).await;
            let folder = place.canonicalize().unwrap();
            assert_eq!(stage.text("uno/donde").trim_end(), folder.to_str().unwrap());
            stage.on(cx, |main, window, cx| {
                let shown = main.terminals.read(cx).shown(cx).unwrap();
                assert!(shown.focus_handle(cx).is_focused(window));
            });
            stage.toggle(cx);
            assert_eq!((stage.open(cx), stage.shown(cx)), (1, None));
            stage.on(cx, |main, _, cx| act(&main.model, cx, |m| m.show(View::Home)));
            assert_eq!(stage.open(cx), 1, "cambiar de sitio no la cierra");
            stage.on(cx, |main, _, cx| act(&main.model, cx, |m| m.show(View::Project(HERE))));
            stage.toggle(cx);
            stage.type_in("sigue", cx);
            let read = place.join("leido");
            until(cx, "que siga", move |_| fs::read_to_string(&read).is_ok_and(|t| t == "sigue\n"))
                .await;
        });
    }

    #[test]
    fn the_status_bar_switches_and_gives_the_keyboard_back() {
        play(async |stage, cx| {
            stage.in_project(cx);
            let switch = |main: &mut Root, window: &mut Window, cx: &mut Context<Root>| {
                main.terminals.update(cx, |all, cx| all.switch(window, cx));
            };
            let focused = |main: &mut Root, window: &mut Window, cx: &mut Context<Root>| {
                let shown = main.terminals.read(cx).shown(cx);
                shown.is_some_and(|view| view.focus_handle(cx).is_focused(window))
            };
            let before = stage.on(cx, |main, window, cx| {
                window.focus(&main.focus, cx);
                main.focus.clone()
            });
            stage.on(cx, switch);
            assert!(stage.on(cx, focused));
            stage.on(cx, |_, window, cx| window.blur(cx));
            stage.on(cx, switch);
            assert_eq!((stage.open(cx), stage.shown(cx)), (1, None), "se oculta sin tener el foco");

            stage.on(cx, |main, window, cx| window.focus(&main.focus, cx));
            stage.on(cx, switch);
            assert!(stage.on(cx, focused) && stage.open(cx) == 1);
            stage.on(cx, |main, _, cx| {
                act(&main.model, cx, |m| m.toggle_dock(DockTab::Events));
            });
            assert_eq!(stage.shown(cx), Some(DockTab::Events));
            assert!(stage.on(cx, move |_, window, _| before.is_focused(window)));
        });
    }

    #[test]
    fn closing_asks_only_if_something_runs() {
        play(async |stage, cx| {
            stage.in_project(cx);
            stage.toggle(cx);
            assert!(!stage.close(cx));
            assert_eq!(stage.open(cx), 0);
            stage.toggle(cx);
            stage.busy(cx).await;
            assert!(stage.close(cx));
            assert_eq!(stage.open(cx), 1);
            stage.on(cx, |main, _, cx| {
                main.terminals.update(cx, |all, _| all.withdraw());
            });
            assert_eq!(stage.open(cx), 1);
            assert!(stage.close(cx));
            stage.on(cx, |main, _, cx| main.terminals.update(cx, |all, cx| all.accept(cx)));
            assert_eq!(stage.open(cx), 0);
        });
    }

    #[test]
    fn the_shell_that_ends_closes_its_tab() {
        play(async |stage, cx| {
            stage.in_project(cx);
            stage.toggle(cx);
            stage.type_in("exit", cx);
            let main = stage.main;
            until(cx, "cerrarse", move |cx| {
                let left = |main: &mut Root, _: &mut Window, cx: &mut Context<Root>| {
                    main.model.read(cx).terminals().len()
                };
                main.update(cx, left).unwrap() == 0
            })
            .await;
        });
    }

    static PID: Mutex<Option<String>> = Mutex::new(None);

    #[test]
    fn leaving_the_app_asks_and_leaves_nothing_running() {
        play(async |stage, cx| {
            stage.in_project(cx);
            stage.toggle(cx);
            assert!(!stage.asks(cx));
            stage.busy(cx).await;
            assert!(!stage.leaves(cx));
            assert!(stage.asks(cx));
            stage.on(cx, |main, _, cx| {
                main.farewell.update(cx, |farewell, cx| farewell.stay(cx));
            });
            assert_eq!(stage.open(cx), 1);
            *PID.lock().unwrap() = Some(stage.text("uno/pid").trim().to_owned());
        });
        crate::terminal::wait();
        let pid = PID.lock().unwrap().take().unwrap();
        let ask = format!("kill -0 {pid}");
        let alive = std::process::Command::new("/bin/sh").args(["-c", &ask]).output();
        assert!(!alive.unwrap().status.success());
    }

    #[test]
    fn a_paste_with_several_lines_waits_for_the_person() {
        play(async |stage, cx| {
            stage.in_project(cx);
            stage.toggle(cx);
            stage.on(cx, |main, _, cx| {
                let shown = main.terminals.read(cx).shown(cx).unwrap();
                shown.update(cx, |view, cx| view.paste_text("touch uno\ntouch dos\n", cx));
            });
            let main = stage.main;
            until(cx, "preguntar", move |cx| {
                let asks = |main: &mut Root, _: &mut Window, cx: &mut Context<Root>| {
                    main.terminals.read(cx).question().is_some()
                };
                main.update(cx, asks).unwrap()
            })
            .await;
            let file = stage.dir.path().join("uno/dos");
            assert!(!file.exists());
            stage.on(cx, |main, _, cx| main.terminals.update(cx, |all, cx| all.accept(cx)));
            until(cx, "pegar", move |_| file.exists()).await;
        });
    }
}

mod choosing {
    use std::path::Path;

    use stardust_core::{
        Project, ProjectDefaults, ProjectId, SessionId,
        protocol::{Reply, ServerMessage, System},
    };

    use super::*;
    use crate::client::{Incoming, SUBSCRIBE_ID, Status};
    use crate::ui::project_list::{READERS, Seen};

    #[derive(Debug, PartialEq)]
    enum At {
        List,
        Files(String),
        Out(View),
    }

    fn files(folder: &str) -> At {
        At::Files(folder.into())
    }

    impl Stage {
        fn at(&self, cx: &mut AsyncApp) -> At {
            self.on(cx, |main, _, cx| {
                let model = main.model.read(cx);
                match (model.viewing, model.is_choosing()) {
                    (true, true) => At::List,
                    (true, false) => {
                        let root = main.explorer.read(cx).here(cx).unwrap();
                        At::Files(root.path().file_name().unwrap().to_string_lossy().into())
                    }
                    _ => At::Out(model.view),
                }
            })
        }

        fn act(&self, action: impl Action, cx: &mut AsyncApp) {
            self.act_on(Box::new(action), cx);
        }

        fn act_on(&self, action: Box<dyn Action>, cx: &mut AsyncApp) {
            let window = AnyWindowHandle::from(self.main);
            let act = |_, window: &mut Window, cx: &mut App| {
                window.draw(cx).clear(cx);
                window.dispatch_action(action, cx);
            };
            window.update(cx, act).unwrap();
            self.draw(cx);
        }

        fn escape(&self, cx: &mut AsyncApp) {
            self.on(cx, |main, _, cx| act(&main.model, cx, Model::dismiss_notice));
            self.press(self.main, "escape", cx);
            self.draw(cx);
        }

        fn draw(&self, cx: &mut AsyncApp) {
            let window = AnyWindowHandle::from(self.main);
            window.update(cx, |_, window, cx| window.draw(cx).clear(cx)).unwrap();
        }

        fn listed(&self, cx: &mut AsyncApp) -> (Vec<String>, usize) {
            self.on(cx, |main, _, cx| main.projects.read(cx).listed(cx))
        }

        fn seeks(&self, cx: &mut AsyncApp) -> bool {
            self.on(cx, |main, window, cx| main.projects.focus_handle(cx).is_focused(window))
        }

        fn seen(&self, folder: &str, cx: &mut AsyncApp) -> Option<Seen> {
            let path = self.dir.path().join(folder);
            self.on(cx, |main, _, cx| main.projects.read(cx).seen(&path))
        }

        fn search(&self, text: &str, cx: &mut AsyncApp) {
            text.chars().for_each(|c| self.press(self.main, &c.to_string(), cx));
        }

        fn with_projects(&self, count: u32, cx: &mut AsyncApp) {
            let project = |id| Project {
                id: ProjectId(id),
                name: format!("proyecto {id}"),
                repo: self.dir.path().join(format!("p{id}")),
                created_at: 0,
                defaults: ProjectDefaults::default(),
            };
            let state = Reply::State {
                events: vec![],
                system: System { running_nodes: 0, max_running: 2, available_mb: 1, total_mb: 2 },
                runs: vec![],
                projects: (0..count).map(project).collect(),
                worktrees: vec![],
                commands: vec![],
                tasks: vec![],
                security: Default::default(),
                permission_mode: Default::default(),
                watched: vec![],
            };
            self.on(cx, |main, _, cx| {
                act(&main.model, cx, |m| {
                    m.receive(Incoming::Status(Status::Online));
                    let reply = ServerMessage::Reply { id: SUBSCRIBE_ID, result: Ok(state) };
                    m.receive(Incoming::Message(reply));
                });
            });
        }
    }

    const ONE: [(u32, &str, &str); 1] = [(1, "primera", "uno")];

    #[test]
    fn without_a_project_at_hand_the_list_asks_which_one() {
        play(async |stage, cx| {
            stage.with_sessions(&ONE, cx);
            for view in [View::Home, View::Work, View::Settings, View::NewSession] {
                stage.go(view, cx);
                stage.act(ShowFiles, cx);
                assert_eq!((stage.at(cx), stage.seeks(cx)), (At::List, true), "{view:?}");
                stage.escape(cx);
                assert_eq!(stage.at(cx), At::Out(view));
            }
            stage.go(View::Home, cx);
            stage.act(ShowFiles, cx);
            assert_eq!(stage.listed(cx), (vec!["uno".into(), "dos".into()], 0));
            stage.press(stage.main, "down down", cx);
            assert_eq!(stage.listed(cx).1, 1, "no pasa del último");
            stage.press(stage.main, "enter", cx);
            assert_eq!(stage.at(cx), files("dos"));

            stage.escape(cx);
            assert_eq!((stage.at(cx), stage.seeks(cx)), (At::List, true));
            assert_eq!(stage.listed(cx).1, 1, "sigue en el que se eligió");
            stage.escape(cx);
            assert_eq!(stage.at(cx), At::Out(View::Home));

            stage.act(ShowFiles, cx);
            assert_eq!(
                (stage.at(cx), stage.listed(cx).1),
                (At::List, 0),
                "haber visto uno no basta"
            );
        });
    }

    #[test]
    fn a_session_or_a_project_opens_its_own_files() {
        play(async |stage, cx| {
            stage.with_sessions(&ONE, cx);
            for (view, folder) in
                [(View::Session(SessionId(1)), "copia-1"), (View::Project(ProjectId(2)), "dos")]
            {
                stage.go(view, cx);
                stage.act(ShowFiles, cx);
                assert_eq!(stage.at(cx), files(folder));
                stage.escape(cx);
                assert_eq!(stage.at(cx), At::Out(view));
            }
            stage.go(View::Home, cx);
            stage.act(ShowFiles, cx);
            stage.press(stage.main, "enter", cx);
            stage.go(View::Project(ProjectId(2)), cx);
            stage.act(ShowFiles, cx);
            stage.escape(cx);
            assert_eq!(stage.at(cx), At::Out(View::Project(ProjectId(2))), "la lista no se queda");
        });
    }

    #[test]
    fn a_project_is_found_by_its_name_or_its_folder() {
        play(async |stage, cx| {
            stage.with_sessions(&[], cx);
            stage.go(View::Home, cx);
            stage.act(ShowFiles, cx);
            stage.press(stage.main, "down", cx);
            stage.search("un", cx);
            assert_eq!(stage.listed(cx), (vec!["uno".into()], 0));
            stage.escape(cx);
            assert_eq!((stage.at(cx), stage.listed(cx).0.len()), (At::List, 2));
            stage.search("/dos", cx);
            assert_eq!(stage.listed(cx).0, ["dos"]);
            stage.search("zzz", cx);
            stage.press(stage.main, "enter", cx);
            assert_eq!((stage.at(cx), stage.listed(cx).0.len()), (At::List, 0));
            stage.escape(cx);
            stage.search("dos", cx);
            stage.press(stage.main, "enter", cx);
            assert_eq!(stage.at(cx), files("dos"));
            stage.escape(cx);
            assert_eq!((stage.listed(cx).0.len(), stage.listed(cx).1), (2, 1));
        });
    }

    #[test]
    fn what_was_wanted_goes_on_in_the_chosen_project() {
        play(async |stage, cx| {
            stage.with_sessions(&[], cx);
            stage.go(View::Home, cx);
            let typing = |main: &mut Root, window: &mut Window, cx: &mut Context<Root>| {
                main.explorer.read(cx).seeking(window, cx)
            };
            let wanted: [(Box<dyn Action>, _); 3] = [
                (Box::new(FindFile), (true, false)),
                (Box::new(FindText), (false, true)),
                (Box::new(ReplaceText), (false, true)),
            ];
            for (action, sought) in wanted {
                stage.act_on(action, cx);
                assert_eq!(stage.at(cx), At::List);
                stage.press(stage.main, "down enter", cx);
                assert_eq!(stage.at(cx), files("dos"));
                stage.draw(cx);
                assert_eq!(stage.on(cx, typing), sought);
                stage.go(View::Home, cx);
            }
            stage.act(OpenWindow, cx);
            assert_eq!((stage.at(cx), windows(cx)), (At::List, 1));
            stage.press(stage.main, "enter", cx);
            assert_eq!(stage.at(cx), At::Out(View::Home));
            let root = stage.root("uno");
            until(cx, "abrir la ventana", move |cx| desk::own(&root, cx).is_some()).await;
            assert_eq!(stage.at(cx), At::Out(View::Home));
        });
    }

    #[test]
    fn going_through_the_list_keeps_tabs_and_what_is_not_saved() {
        play(async |stage, cx| {
            stage.with_sessions(&[], cx);
            stage.go(View::Home, cx);
            stage.act(ShowFiles, cx);
            stage.press(stage.main, "enter", cx);
            stage.edit("uno", "a.txt", "A", cx).await;
            assert_eq!(stage.at(cx), files("uno"));
            stage.escape(cx);
            assert_eq!(stage.at(cx), At::List);
            stage.press(stage.main, "down enter", cx);
            assert_eq!(
                (stage.at(cx), stage.unsaved(cx)),
                (files("dos"), vec![vec!["a.txt".into()]])
            );
            stage.escape(cx);
            stage.escape(cx);
            assert_eq!(stage.at(cx), At::Out(View::Home));
            assert!(!stage.leaves(cx), "al cerrar se pregunta");
            stage.on(cx, |main, _, cx| main.farewell.update(cx, |farewell, cx| farewell.stay(cx)));
            stage.act(ShowFiles, cx);
            stage.press(stage.main, "enter", cx);
            let open = stage.on(cx, |main, _, cx| !main.files.read(cx).is_empty());
            assert!(open && stage.unsaved(cx) == [["a.txt"]]);
            assert_eq!(stage.text("uno/a.txt"), "a1\na2\na3\n");
        });
    }

    #[test]
    fn each_row_says_its_branch_its_changes_or_what_is_wrong() {
        fn git(folder: &Path, args: &[&str]) {
            let who = ["-c", "user.name=a", "-c", "user.email=a@a"];
            stardust_review::git::git(folder, None, &[&who[..], args].concat()).unwrap();
        }
        play(async |stage, cx| {
            let uno = stage.dir.path().join("uno");
            git(&uno, &["init", "-q", "-b", "main"]);
            git(&uno, &["add", "a.txt", "dentro"]);
            git(&uno, &["commit", "-q", "-m", "x"]);
            stage.write("uno/a.txt", "otro\n");
            stage.with_sessions(&[], cx);
            stage.go(View::Home, cx);
            stage.act(ShowFiles, cx);
            assert_eq!(stage.listed(cx).0.len(), 2, "salen sin esperar");
            let main = stage.main;
            let known = |folder: &'static str, wanted: Seen| {
                let path = stage.dir.path().join(folder);
                move |cx: &mut App| {
                    let seen = |main: &mut Root, _: &mut Window, cx: &mut Context<Root>| {
                        main.projects.read(cx).seen(&path)
                    };
                    main.update(cx, seen).unwrap() == Some(wanted.clone())
                }
            };
            until(
                cx,
                "leer uno",
                known("uno", Seen::Here { branch: Some("main".into()), changed: 2 }),
            )
            .await;
            until(cx, "leer dos", known("dos", Seen::NoGit)).await;

            fs::remove_dir_all(stage.dir.path().join("dos")).unwrap();
            stage.press(stage.main, "f5", cx);
            stage.draw(cx);
            until(cx, "ver que falta", known("dos", Seen::Missing)).await;
        });
    }

    #[test]
    fn many_projects_are_read_a_few_at_a_time_and_only_if_they_show() {
        play(async |stage, cx| {
            stage.with_projects(500, cx);
            stage.go(View::Home, cx);
            stage.act(ShowFiles, cx);
            let work = |main: &mut Root, _: &mut Window, cx: &mut Context<Root>| {
                main.projects.read(cx).work()
            };
            let (reading, waiting) = stage.on(cx, work);
            assert_eq!(reading, READERS);
            assert!(waiting > 0 && waiting < 50, "{waiting}");
            stage.escape(cx);
            assert_eq!(stage.on(cx, work).1, 0, "al salir no se sigue");
            stage.act(ShowFiles, cx);
            let main = stage.main;
            until(cx, "leer las que se ven", move |cx| {
                let work = main.update(cx, work).unwrap();
                assert!(work.0 <= READERS);
                work == (0, 0)
            })
            .await;
            assert_eq!(stage.seen("p0", cx), Some(Seen::Missing));
            assert_eq!(stage.seen("p499", cx), None);
            stage.press(stage.main, "up", cx);
            for _ in 0..70 {
                stage.press(stage.main, "pagedown", cx);
            }
            assert_eq!(stage.listed(cx).1, 499);
        });
    }

    #[test]
    fn without_projects_the_page_offers_to_add_one() {
        play(async |stage, cx| {
            stage.with_projects(0, cx);
            stage.go(View::Home, cx);
            stage.act(ShowFiles, cx);
            assert_eq!((stage.at(cx), stage.seeks(cx)), (At::List, true));
            stage.press(stage.main, "enter", cx);
            assert_eq!(stage.at(cx), At::Out(View::NewProject));
        });
    }
}

mod modes {
    use stardust_core::{
        Backend, ModeSupport, PermissionMode, Problem, SessionId,
        protocol::BackendInfo,
        run::{Abilities, Ask, Id, Need, Report},
    };

    use super::*;
    use crate::ui::permits::ARM_AFTER;

    const ONE: [(u32, &str, &str); 1] = [(1, "primera", "uno")];

    fn ask(stage: &Stage, id: &str, cx: &mut AsyncApp) {
        let ask = Ask::Permission {
            tool: "Bash".into(),
            detail: "npm ci\nnpm test".into(),
            allow_session: true,
        };
        let need =
            Need { id: id.try_into().unwrap(), at: crate::text::now_ms(), ask, settled: false };
        change(stage, cx, |run| {
            let can = Abilities { say: true, decide: true, ..Abilities::default() };
            run.apply(Report::Connected { can }).unwrap();
            run.apply(Report::Need { step: Id::chat(), attempt: 1, need }).unwrap();
        });
    }

    fn change(stage: &Stage, cx: &mut AsyncApp, edit: impl FnOnce(&mut stardust_core::run::Run)) {
        stage.on(cx, |main, _, cx| {
            act(&main.model, cx, |m| {
                let mut run = m.session(SessionId(1)).unwrap().run();
                edit(&mut run);
                m.receive(Incoming::Message(ServerMessage::Run(run.into())));
            });
        });
    }

    fn armed(stage: &Stage, cx: &mut AsyncApp) -> bool {
        stage.on(cx, |main, _, cx| main.run.read(cx).permits().read(cx).is_armed())
    }

    fn picker(stage: &Stage, cx: &mut AsyncApp) -> Entity<ModePicker> {
        stage.on(cx, |main, _, cx| main.modes(cx).unwrap())
    }

    fn stays(stage: &Stage, cx: &mut AsyncApp) -> Option<bool> {
        stage.on(cx, |main, window, cx| main.warner.read(cx).stays(window))
    }

    #[test]
    fn a_request_waits_before_it_can_be_allowed_and_takes_no_focus() {
        play(async |stage, cx| {
            stage.with_sessions(&ONE, cx);
            stage.go(View::Session(SessionId(1)), cx);
            stage.on(cx, |main, window, cx| {
                main.run.update(cx, |run, cx| run.write("a medias", window, cx));
            });
            let before = stage.on(cx, |_, window, cx| window.focused(cx));
            ask(stage, "uno", cx);
            assert!(!armed(stage, cx), "acaba de salir");
            assert!(stage.on(cx, |_, window, cx| window.focused(cx)) == before);
            cx.background_executor().timer(ARM_AFTER * 2).await;
            assert!(armed(stage, cx));
            stage.go(View::Work, cx);
            stage.go(View::Session(SessionId(1)), cx);
            assert!(!armed(stage, cx), "volver a la sesión la pone otra vez bajo el ratón");
            stage.press(stage.main, "enter space", cx);
            let left = stage.on(cx, |main, _, cx| {
                let model = main.model.read(cx);
                (model.permits().len(), model.permit_sent(&model.permits()[0]))
            });
            assert_eq!(left, (1, false), "el teclado no contesta");
        });
    }

    #[test]
    fn leaving_the_sandbox_asks_with_the_focus_on_staying() {
        play(async |stage, cx| {
            stage.with_sessions(&ONE, cx);
            stage.go(View::NewSession, cx);
            let picker = picker(stage, cx);
            let choose = |mode, cx: &mut AsyncApp| {
                stage.on(cx, |_, window, cx| {
                    picker.update(cx, |picker, cx| picker.switch(Some(mode), window, cx));
                });
            };
            let own = |cx: &mut AsyncApp| picker.read_with(cx, |picker, _| picker.own());
            choose(PermissionMode::FullAccess, cx);
            assert_eq!(stays(stage, cx), Some(true));
            stage.press(stage.main, "enter", cx);
            assert_eq!((stays(stage, cx), own(cx)), (None, None), "aceptar sin mirar se queda");
            choose(PermissionMode::FullAccess, cx);
            stage.press(stage.main, "escape", cx);
            assert_eq!((stays(stage, cx), own(cx)), (None, None));
            choose(PermissionMode::Sandbox, cx);
            until(cx, "elegir la jaula", |cx| {
                picker.read(cx).own() == Some(PermissionMode::Sandbox)
            })
            .await;
            assert_eq!(stays(stage, cx), None);
        });
    }

    #[test]
    fn what_an_agent_does_not_offer_cannot_be_chosen() {
        play(async |stage, cx| {
            stage.with_sessions(&ONE, cx);
            stage.go(View::NewSession, cx);
            let picker = picker(stage, cx);
            stage.on(cx, |main, window, cx| {
                let modes = PermissionMode::ALL.map(|mode| match mode {
                    PermissionMode::Automatic => {
                        ModeSupport::unsupported(mode, Problem::OpencodeNoAutomatic)
                    }
                    _ => ModeSupport::supported(mode),
                });
                let backends = Backend::ALL.map(|backend| BackendInfo {
                    backend,
                    problem: None,
                    session_problem: None,
                    modes: modes.clone().into(),
                    shared_session: false,
                });
                act(&main.model, cx, |m| m.backends = Some(backends.into()));
                picker.update(cx, |picker, cx| {
                    let offers = picker.offers(cx);
                    let offers = offers.into_iter().map(|(_, _, mode)| mode).collect::<Vec<_>>();
                    let ready =
                        [PermissionMode::Sandbox, PermissionMode::Ask, PermissionMode::FullAccess];
                    assert_eq!(offers, ready.map(Some));
                    picker.switch(Some(PermissionMode::Automatic), window, cx);
                    assert_eq!(picker.own(), None);
                });
            });
            assert_eq!(stays(stage, cx), None);
            assert!(stage.on(cx, |main, _, cx| main.model.read(cx).notice.is_some()));
        });
    }

    #[test]
    fn a_session_shows_the_mode_it_inherits_and_the_one_it_chose() {
        play(async |stage, cx| {
            stage.with_sessions(&ONE, cx);
            stage.go(View::Session(SessionId(1)), cx);
            let modes = picker(stage, cx);
            let now = modes.read_with(cx, |modes, cx| modes.now(cx));
            assert_eq!(now, PermissionMode::Sandbox);
            change(stage, cx, |run| {
                run.apply(Report::Mode { mode: PermissionMode::Ask, own: true }).unwrap();
            });
            let picker = picker(stage, cx);
            let (now, offers) =
                picker.read_with(cx, |picker, cx| (picker.now(cx), picker.offers(cx)));
            assert_eq!(now, PermissionMode::Ask);
            assert!(offers.iter().any(|(_, _, mode)| mode.is_none()), "se puede volver");
        });
    }
}
