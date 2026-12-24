//! Iconos incluidos en el ejecutable.

use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        let icon: &'static [u8] = match path {
            "planner" => include_bytes!("../icons/planner.svg"),
            "backend" => include_bytes!("../icons/backend.svg"),
            "frontend" => include_bytes!("../icons/frontend.svg"),
            "schema" => include_bytes!("../icons/schema.svg"),
            "verifier" => include_bytes!("../icons/verifier.svg"),
            "star" => include_bytes!("../icons/star.svg"),
            "gate" => include_bytes!("../icons/gate.svg"),
            _ => return Ok(None),
        };
        Ok(Some(Cow::Borrowed(icon)))
    }

    fn list(&self, _: &str) -> Result<Vec<SharedString>> {
        Ok(vec![])
    }
}
