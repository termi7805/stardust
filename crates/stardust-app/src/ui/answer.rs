//! Preguntas de un agente, con un campo para contestar cada una.

use std::{cell::RefCell, collections::HashMap, rc::Rc};

use gpui::{App, Context, Entity, FontWeight, Window, div, prelude::*};

use super::{Confirm, act, input::TextInput, watch, widgets::*};
use crate::{
    model::{Changes, Model, NodeKey},
    theme::*,
};

pub struct AnswerForm {
    model: Entity<Model>,
    node: NodeKey,
    fields: Vec<(String, Entity<TextInput>)>,
    /// Se ha intentado enviar con algo sin contestar.
    incomplete: bool,
}

/// Formularios a medio escribir. Trabajo y el detalle del job enseñan el mismo.
#[derive(Clone, Default)]
pub struct Answers(Rc<RefCell<Forms>>);

/// Por nodo e intento.
type Forms = HashMap<(NodeKey, u32), Entity<AnswerForm>>;

impl Answers {
    /// El formulario del intento actual del nodo, si está preguntando algo.
    pub fn form(
        &self,
        node: &NodeKey,
        model: &Entity<Model>,
        cx: &mut App,
    ) -> Option<Entity<AnswerForm>> {
        let state = model.read(cx);
        let mut forms = self.0.borrow_mut();
        // Lo ya contestado no vuelve: cada intento trae sus preguntas.
        forms.retain(|(key, attempt), _| {
            state.node(key).is_some_and(|n| n.attempt == *attempt && !n.questions.is_empty())
        });
        let asking = state.node(node).filter(|n| !n.questions.is_empty())?;
        let (questions, key) = (asking.questions.clone(), (node.clone(), asking.attempt));
        let form = forms.entry(key).or_insert_with(|| {
            cx.new(|cx| AnswerForm::new(model.clone(), node.clone(), questions, cx))
        });
        Some(form.clone())
    }
}

impl AnswerForm {
    fn new(
        model: Entity<Model>,
        node: NodeKey,
        questions: Vec<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        watch(&model, Changes::WORKFLOWS | Changes::STATUS, cx);
        let field = |q| (q, cx.new(|cx| TextInput::new("Tu respuesta…", 2, cx)));
        Self { model, node, fields: questions.into_iter().map(field).collect(), incomplete: false }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let mut text = String::new();
        for (question, input) in &self.fields {
            let answer = input.read(cx).text().trim();
            self.incomplete = answer.is_empty();
            if self.incomplete {
                return cx.notify();
            }
            text.push_str(&format!("Pregunta: {question}\nRespuesta: {answer}\n\n"));
        }
        let node = self.node.clone();
        act(&self.model, cx, |m| m.answer(node, text.trim_end().to_owned()));
        cx.notify();
    }
}

impl Render for AnswerForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let sending = model.answering(&self.node);
        let enabled = model.online() && !sending;
        let label = if sending { "Enviando…" } else { "Responder y continuar" };
        div()
            .key_context("Form")
            .on_action(cx.listener(|this, _: &Confirm, _, cx| this.submit(cx)))
            .flex()
            .flex_col()
            .gap_3()
            .children(self.fields.iter().map(|(question, input)| {
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(question.clone()))
                    .child(input.clone())
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        button("answer", label, Look::Solid(COLOR_ACCENT_CERENKOV), enabled)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if enabled {
                                    this.submit(cx)
                                }
                            })),
                    )
                    .when(self.incomplete, |d| {
                        d.child(
                            div().text_color(COLOR_SEMANTIC_FAULT).child("Falta alguna respuesta."),
                        )
                    }),
            )
    }
}
