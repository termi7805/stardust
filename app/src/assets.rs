use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};
use image::RgbaImage;

pub fn app_icon() -> Option<RgbaImage> {
    let png = include_bytes!("../icons/app.png");
    image::load_from_memory(png).ok().map(|icon| icon.into_rgba8())
}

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
            "usage" => include_bytes!("../icons/usage.svg"),
            "replace" => include_bytes!("../icons/replace.svg"),
            "refresh" => include_bytes!("../icons/refresh.svg"),
            "dust" => include_bytes!("../icons/dust.svg"),
            "dust-mini" => include_bytes!("../icons/dust-mini.svg"),
            "stardome" => include_bytes!("../icons/stardome.svg"),
            "dome" => include_bytes!("../icons/dome.svg"),
            "finding-high" => include_bytes!("../icons/finding-high.svg"),
            "finding-medium" => include_bytes!("../icons/finding-medium.svg"),
            "finding-low" => include_bytes!("../icons/finding-low.svg"),
            "finding-low-large" => include_bytes!("../icons/finding-low-large.svg"),
            "alert" => include_bytes!("../icons/alert.svg"),
            "check" => include_bytes!("../icons/check.svg"),
            "chevron" => include_bytes!("../icons/chevron.svg"),
            "chevron-right" => include_bytes!("../icons/chevron-right.svg"),
            "chevron-up" => include_bytes!("../icons/chevron-up.svg"),
            "close" => include_bytes!("../icons/close.svg"),
            "minimize" => include_bytes!("../icons/minimize.svg"),
            "maximize" => include_bytes!("../icons/maximize.svg"),
            "restore" => include_bytes!("../icons/restore.svg"),
            "branch" => include_bytes!("../icons/branch.svg"),
            "folder" => include_bytes!("../icons/folder.svg"),
            "home" => include_bytes!("../icons/home.svg"),
            "work" => include_bytes!("../icons/work.svg"),
            "settings" => include_bytes!("../icons/settings.svg"),
            "monitor" => include_bytes!("../icons/monitor.svg"),
            "more" => include_bytes!("../icons/more.svg"),
            "archive" => include_bytes!("../icons/archive.svg"),
            "trash" => include_bytes!("../icons/trash.svg"),
            "plus" => include_bytes!("../icons/plus.svg"),
            "minus" => include_bytes!("../icons/minus.svg"),
            "text" => include_bytes!("../icons/text.svg"),
            "code" => include_bytes!("../icons/code.svg"),
            "search" => include_bytes!("../icons/search.svg"),
            "graph" => include_bytes!("../icons/graph.svg"),
            "back" => include_bytes!("../icons/back.svg"),
            "send" => include_bytes!("../icons/send.svg"),
            "stop" => include_bytes!("../icons/stop.svg"),
            "play" => include_bytes!("../icons/play.svg"),
            "activity" => include_bytes!("../icons/activity.svg"),
            "file" => include_bytes!("../icons/file.svg"),
            "edit" => include_bytes!("../icons/edit.svg"),
            "terminal" => include_bytes!("../icons/terminal.svg"),
            "globe" => include_bytes!("../icons/globe.svg"),
            "tool" => include_bytes!("../icons/tool.svg"),
            "queued" => include_bytes!("../icons/queued.svg"),
            "running" => include_bytes!("../icons/running.svg"),
            "question" => include_bytes!("../icons/question.svg"),
            "wait" => include_bytes!("../icons/wait.svg"),
            "link" => include_bytes!("../icons/link.svg"),
            "window" => include_bytes!("../icons/window.svg"),
            "copy" => include_bytes!("../icons/copy.svg"),
            "cut" => include_bytes!("../icons/cut.svg"),
            "paste" => include_bytes!("../icons/paste.svg"),
            "duplicate" => include_bytes!("../icons/duplicate.svg"),
            "panel" => include_bytes!("../icons/panel.svg"),
            "changes" => include_bytes!("../icons/changes.svg"),
            "dock" => include_bytes!("../icons/dock.svg"),
            "files" => include_bytes!("../icons/files.svg"),
            "info" => include_bytes!("../icons/info.svg"),
            "bulb" => include_bytes!("../icons/bulb.svg"),
            "report" => include_bytes!("../icons/report.svg"),
            "caution" => include_bytes!("../icons/caution.svg"),
            "lock" => include_bytes!("../icons/lock.svg"),
            "unlock" => include_bytes!("../icons/unlock.svg"),
            "gate" => include_bytes!("../icons/gate.svg"),
            "logo-claude" => include_bytes!("../icons/logo-claude.svg"),
            "logo-codex" => include_bytes!("../icons/logo-codex.svg"),
            "logo-github" => include_bytes!("../icons/logo-github.svg"),
            "logo-opencode" => include_bytes!("../icons/logo-opencode.svg"),
            "logo-antigravity" => include_bytes!("../icons/logo-antigravity.svg"),
            _ => return Ok(crate::file_icon::svg(path).map(Cow::Borrowed)),
        };
        Ok(Some(Cow::Borrowed(icon)))
    }

    fn list(&self, _: &str) -> Result<Vec<SharedString>> {
        Ok(vec![])
    }
}

#[cfg(test)]
mod tests {
    use gpui::AssetSource;

    #[test]
    fn every_agent_has_its_logo() {
        for backend in stardust_core::Backend::ALL {
            let logo = crate::agent::agent(backend).logo;
            assert!(super::Assets.load(logo).unwrap().is_some(), "{logo}");
        }
    }

    #[test]
    fn the_app_icon_decodes() {
        assert_eq!(super::app_icon().unwrap().dimensions(), (256, 256));
    }
}
