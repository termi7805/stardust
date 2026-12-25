use stardust_core::ToolKind;

pub fn tool_kind(name: &str) -> ToolKind {
    let name = name.replace(['_', '-'], "").to_lowercase();
    match &name[..] {
        "read" | "readfile" | "viewfile" | "notebookread" => ToolKind::Read,
        "edit"
        | "multiedit"
        | "notebookedit"
        | "patch"
        | "applypatch"
        | "replacefilecontent"
        | "multireplacefilecontent" => ToolKind::Edit,
        "write" | "writefile" | "writetofile" => ToolKind::Write,
        "bash" | "shell" | "powershell" | "runcommand" => ToolKind::Run,
        "grep" | "glob" | "grepsearch" | "findbyname" | "codebasesearch" => ToolKind::Search,
        "webfetch" | "websearch" | "searchweb" | "readurlcontent" => ToolKind::Fetch,
        "agent" | "task" | "subagent" | "invokesubagent" => ToolKind::Subagent,
        _ => ToolKind::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_step_is_recognized_in_every_agent() {
        for (names, kind) in [
            (&["Read", "read", "read_file", "view_file"][..], ToolKind::Read),
            (&["Edit", "MultiEdit", "edit", "replace_file_content"], ToolKind::Edit),
            (&["Write", "write", "write_file"], ToolKind::Write),
            (&["Bash", "shell", "run_command"], ToolKind::Run),
            (&["Grep", "Glob", "grep", "grep_search"], ToolKind::Search),
            (&["WebFetch", "WebSearch", "webfetch", "search_web"], ToolKind::Fetch),
            (&["Agent", "Task", "task", "subagent", "invoke_subagent"], ToolKind::Subagent),
            (&["MCP", "ask_question", "compact", ""], ToolKind::Other),
        ] {
            for name in names {
                assert_eq!(tool_kind(name), kind, "{name}");
            }
        }
    }
}
