//! Explicit Excel-based compatibility actions. These DO NOT execute inside GridCraft.
//! VBA can call arbitrary code. Only the person at the Mac may initiate these actions.
use std::process::Command;

#[derive(Clone, Copy)]
pub enum ExcelAction {
    RunMacro,
    RefreshExternalLinks,
}

// Paths are passed as AppleScript argv, never interpolated into source code.
const RUN_MACRO: &str = r#"
on run argv
    set workbookPath to item 1 of argv
    tell application "Microsoft Excel"
        activate
        open workbook workbook file name workbookPath
    end tell
    set macroName to text returned of (display dialog "Run VBA with Microsoft's Excel engine. The macro can modify files and execute code. Only run macros you trust." default answer "" with title "GridCraft - Run VBA Macro")
    if macroName is "" then return "No macro name entered."
    tell application "Microsoft Excel"
        run VB macro macroName
    end tell
    return "Excel finished running macro: " & macroName & ". Review the workbook in Excel before saving. Reopen it in GridCraft to import changes."
end run
"#;

const REFRESH_EXTERNAL: &str = r#"
on run argv
    set workbookPath to item 1 of argv
    tell application "Microsoft Excel"
        activate
        open workbook workbook file name workbookPath update links update external links only
    end tell
    return "Microsoft Excel opened the workbook with external link updates requested. Check link status and calculated values in Excel before saving and reopening in GridCraft."
end run
"#;

/// Run AppleScript in a separate worker thread to avoid reentering winit's event loop.
/// The caller must require a saved, clean workbook and a user-initiated action.
pub fn invoke(path: &str, action: ExcelAction) -> Result<String, String> {
    let script = match action {
        ExcelAction::RunMacro => RUN_MACRO,
        ExcelAction::RefreshExternalLinks => REFRESH_EXTERNAL,
    };
    let result = Command::new("/usr/bin/osascript")
        .arg("-e").arg(script).arg(path)
        .output()
        .map_err(|error| format!("Could not start Microsoft Excel automation: {error}"))?;
    if result.status.success() {
        Ok(String::from_utf8_lossy(&result.stdout).trim().to_string())
    } else {
        let stderr = String::from_utf8_lossy(&result.stderr);
        let reason = stderr.trim();
        Err(format!(
            "Microsoft Excel did not complete the operation. Verify Excel is installed and authorize macOS Automation access when prompted. {}",
            if reason.is_empty() { "No details were returned." } else { reason }
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn automation_does_not_embed_paths_or_execute_without_explicit_choice() {
        assert!(RUN_MACRO.contains("item 1 of argv"));
        assert!(RUN_MACRO.contains("run VB macro macroName"));
        assert!(REFRESH_EXTERNAL.contains("update external links only"));
        assert!(!RUN_MACRO.contains("do shell script"));
    }
}
