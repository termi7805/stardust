//! Lo que gasta un agente de la cuenta de la persona. Solo se afirma lo que dice su herramienta.

use serde::{Deserialize, Serialize};

/// Si la cuenta puede usar un modelo, y a costa de qué.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    /// La herramienta no lo dice.
    #[default]
    Unknown,
    /// Entra en la suscripción.
    Included,
    /// Se paga aparte: créditos, uso extra o clave de API.
    Paid,
    /// La cuenta no puede usarlo.
    Blocked,
}

/// De dónde sale lo que se gasta ahora mismo.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Billing {
    #[default]
    Unknown,
    Subscription,
    /// Hay suscripción, pero se está pagando aparte: créditos o uso extra.
    Credits,
    /// Cada uso se cobra.
    ApiKey,
}

/// Un límite que se renueva cada cierto tiempo.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageWindow {
    /// «5 horas», «Semana», «Semana · Opus»…
    pub label: String,
    /// Porcentaje gastado, si se sabe. Puede pasar de 100.
    pub used: Option<u16>,
    /// Segundos desde 1970.
    pub resets_at: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// «Max», «Plus»…
    pub plan: Option<String>,
    pub billing: Billing,
    pub windows: Vec<UsageWindow>,
    /// Algo que la persona deba saber, en una frase: que se ha agotado un límite, por ejemplo.
    pub notice: Option<String>,
}
