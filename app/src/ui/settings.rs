//! Ajustes: las cuentas de los agentes y el servicio que trabaja en segundo plano.

use gpui::{AnyElement, Context, Div, Entity, FontWeight, Window, div, prelude::*, px};
use stardust_core::Backend;

use super::{
    accounts::{self, Change},
    act, watch,
    widgets::*,
};
use crate::{
    client::Status,
    model::{Changes, Model},
    theme::*,
};

const WIDTH: f32 = 640.;

pub struct SettingsView {
    model: Entity<Model>,
    /// Se ha pedido reiniciar con agentes trabajando: falta confirmarlo.
    confirming: bool,
}

/// Una línea de ajustes: qué es, cómo está y qué se puede hacer.
fn line(icon: AnyElement, name: &str, detail: String) -> Div {
    div()
        .px_4()
        .py_3()
        .flex()
        .items_center()
        .gap_3()
        .child(div().flex_none().w(px(20.)).flex().justify_center().child(icon))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(div().font_weight(FontWeight::MEDIUM).child(name.to_owned()))
                .child(muted().text_size(SMALL).child(detail)),
        )
}

/// Separa las líneas de una tarjeta.
fn lines(all: Vec<Div>) -> Div {
    card().flex().flex_col().children(
        all.into_iter().enumerate().map(|(ix, line)| {
            line.when(ix > 0, |d| d.border_t_1().border_color(COLOR_BORDER_SUBTLE))
        }),
    )
}

impl SettingsView {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        let mask = Changes::SESSIONS | Changes::STATUS | Changes::SYSTEM | Changes::WORKFLOWS;
        watch(&model, mask, cx);
        Self { model, confirming: false }
    }

    /// Al entrar en la página: nada a medias y las cuentas al día.
    pub fn enter(&mut self, cx: &mut Context<Self>) {
        self.confirming = false;
        act(&self.model, cx, Model::read_backends);
        cx.notify();
    }

    fn account(&self, backend: Backend, cx: &mut Context<Self>) -> Div {
        let model = self.model.read(cx);
        let known = model.online() && model.backends.is_some();
        let problem = model.problem(backend);
        let login = problem.as_ref().is_some_and(|p| p.contains(" login ")) && known;
        let detail = match &problem {
            _ if !known => "Comprobando…".to_owned(),
            None if backend == Backend::Opencode => "Lista, con clave de API".to_owned(),
            None => "Lista".to_owned(),
            Some(_) if accounts::tool(backend).is_some() && login => "Sin iniciar sesión".into(),
            Some(problem) => problem.replace('`', ""),
        };
        let icon = if known && problem.is_none() {
            logo(backend, 18.)
        } else {
            faded_logo(backend, 18.).into_any_element()
        };
        let action = match accounts::tool(backend) {
            Some(_) if login => {
                Some(("Iniciar sesión", Look::Solid(COLOR_ACCENT_CERENKOV), Change::Login))
            }
            Some(_) if known && problem.is_none() => {
                Some(("Cerrar sesión", Look::Soft, Change::Logout))
            }
            _ => None,
        };
        line(icon, backend.label(), detail).children(action.map(|(label, look, change)| {
            let target = self.model.clone();
            button(("account", backend as usize), label, look, true)
                .flex_none()
                .on_click(move |_, _, cx| accounts::change(&target, backend, change, cx, |_| {}))
        }))
    }

    fn service(&self, cx: &mut Context<Self>) -> Div {
        let model = self.model.read(cx);
        let working = model.agents_working();
        let (color, detail) = match &model.status {
            Status::Online => (
                COLOR_SEMANTIC_VERIFIED,
                match working {
                    0 => "En marcha, sin agentes trabajando".to_owned(),
                    1 => "En marcha, con 1 agente trabajando".to_owned(),
                    n => format!("En marcha, con {n} agentes trabajando"),
                },
            ),
            Status::Connecting => (COLOR_SEMANTIC_CHECKPOINT, "Conectando…".to_owned()),
            Status::Outdated => (
                COLOR_SEMANTIC_CHECKPOINT,
                "Es de una versión anterior a la app. Al reiniciarlo se detienen los agentes que \
                 estén trabajando"
                    .to_owned(),
            ),
            Status::Offline(reason) => (COLOR_SEMANTIC_FAULT, format!("Sin conexión: {reason}")),
        };
        let can = matches!(model.status, Status::Online | Status::Outdated);
        let ask = working > 0 && model.online();
        let base = line(dot(color).into_any_element(), "Servicio", detail);
        if self.confirming && ask {
            return base
                .child(button("keep", "Cancelar", Look::Ghost, true).flex_none().on_click(
                    cx.listener(|this, _, _, cx| {
                        this.confirming = false;
                        cx.notify();
                    }),
                ))
                .child(
                    button(
                        "restart",
                        "Detener y reiniciar",
                        Look::Solid(COLOR_SEMANTIC_FAULT),
                        true,
                    )
                    .flex_none()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.confirming = false;
                        act(&this.model, cx, Model::restart_service);
                    })),
                );
        }
        base.child(button("restart", "Reiniciar servicio", Look::Soft, can).flex_none().on_click(
            cx.listener(move |this, _, _, cx| {
                if ask {
                    this.confirming = true;
                    cx.notify();
                } else {
                    act(&this.model, cx, Model::restart_service);
                }
            }),
        ))
    }
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let accounts = Backend::ALL.map(|b| self.account(b, cx)).into();
        let service = self.service(cx);
        let section = |name: &'static str, note: &'static str, body: Div| {
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(heading(name))
                .child(body)
                .child(muted().text_size(SMALL).child(note))
        };
        div().id("settings").size_full().overflow_y_scroll().child(
            div()
                .mx_auto()
                .w(px(WIDTH))
                .max_w_full()
                .px_4()
                .py_8()
                .flex()
                .flex_col()
                .gap_8()
                .child(
                    div()
                        .text_size(px(22.))
                        .line_height(px(30.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Ajustes"),
                )
                .child(section(
                    "Cuentas de los agentes",
                    "Se abre en una terminal el programa oficial de cada agente, que guarda la \
                     sesión: Stardust no la lee. Para usar una clave de API, ejecuta stardust \
                     login claude --api-key (o codex, o agy).",
                    lines(accounts),
                ))
                .child(section(
                    "Servicio en segundo plano",
                    "Mantiene las sesiones y los agentes en marcha aunque cierres la ventana. Al \
                     reiniciarlo, las conversaciones se conservan.",
                    lines(vec![service]),
                )),
        )
    }
}
