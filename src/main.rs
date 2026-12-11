use std::process::ExitCode;

use lanaudio::askpass::{self, Prompt};
use lanaudio::ssh::ASKPASS_MARKER;

fn main() -> ExitCode {
    if std::env::var_os(ASKPASS_MARKER).is_some() {
        let message = std::env::args().nth(1).unwrap_or_default();
        let kind = std::env::var("SSH_ASKPASS_PROMPT").ok();
        return askpass::run(Prompt::parse(&message, kind.as_deref()));
    }
    lanaudio::ui::run()
}
