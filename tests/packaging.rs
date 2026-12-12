//! What the Linux packages install has to agree with the program.

use std::path::Path;

#[test]
fn desktop_file_is_named_after_the_application_id() -> std::io::Result<()> {
    // Desktops match a window to its launcher entry by this name.
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("packaging")
        .join(format!("{}.desktop", patchbay::ui::APP_ID));
    let entry = std::fs::read_to_string(path)?;
    let exec = format!("Exec={}", env!("CARGO_PKG_NAME"));
    assert!(entry.lines().any(|line| line == exec));
    Ok(())
}
