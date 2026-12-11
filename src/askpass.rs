//! The dialog `ssh` opens, through `SSH_ASKPASS`, when it needs something from
//! the user. What is typed goes straight to `ssh` and is never stored.

use std::cell::Cell;
use std::io::Write;
use std::process::ExitCode;
use std::rc::Rc;

use libadwaita::prelude::*;
use libadwaita::{self as adw, gtk};

/// What `ssh` is asking for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Prompt {
    /// A password or passphrase.
    Secret(String),
    /// Whether to trust a host seen for the first time.
    TrustHost(String),
    /// Permission to do something; only the exit status matters.
    Confirm(String),
}

impl Prompt {
    /// `kind` is the value of `SSH_ASKPASS_PROMPT`.
    pub fn parse(message: &str, kind: Option<&str>) -> Self {
        let message = message.trim().to_owned();
        if kind == Some("confirm") {
            Self::Confirm(message)
        } else if message.contains("(yes/no") {
            Self::TrustHost(message)
        } else {
            Self::Secret(message)
        }
    }

    fn message(&self) -> &str {
        match self {
            Self::Secret(m) | Self::TrustHost(m) | Self::Confirm(m) => m,
        }
    }
}

/// Shows the dialog. Prints the answer and succeeds, or fails if cancelled.
pub fn run(prompt: Prompt) -> ExitCode {
    let accepted = Rc::new(Cell::new(false));
    let app = adw::Application::builder()
        .application_id("io.github.lanaudio.Askpass")
        .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    let outcome = Rc::clone(&accepted);
    app.connect_activate(move |app| show(app, &prompt, &outcome));
    // `ssh` passes the prompt as an argument, which GTK must not interpret.
    app.run_with_args::<&str>(&[]);
    if accepted.get() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn show(app: &adw::Application, prompt: &Prompt, accepted: &Rc<Cell<bool>>) {
    let content = gtk::Box::new(gtk::Orientation::Vertical, 16);
    content.set_margin_top(24);
    content.set_margin_bottom(24);
    content.set_margin_start(24);
    content.set_margin_end(24);

    let message = gtk::Label::new(Some(prompt.message()));
    message.set_wrap(true);
    message.set_max_width_chars(60);
    message.set_selectable(true);
    content.append(&message);

    let entry = matches!(prompt, Prompt::Secret(_)).then(|| {
        let entry = gtk::PasswordEntry::new();
        entry.set_show_peek_icon(true);
        content.append(&entry);
        entry
    });

    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    let cancel = gtk::Button::with_label("Cancel");
    let ok = gtk::Button::with_label(match prompt {
        Prompt::Secret(_) => "Unlock",
        Prompt::TrustHost(_) => "Trust this host",
        Prompt::Confirm(_) => "Allow",
    });
    ok.add_css_class("suggested-action");
    buttons.append(&cancel);
    buttons.append(&ok);
    content.append(&buttons);

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("lanaudio: SSH")
        .resizable(false)
        .content(&content)
        .build();

    let closing = window.clone();
    cancel.connect_clicked(move |_| closing.close());

    let closing = window.clone();
    let accepted = Rc::clone(accepted);
    let trust = matches!(prompt, Prompt::TrustHost(_));
    let answer = entry.clone();
    ok.connect_clicked(move |_| {
        let reply = match &answer {
            Some(entry) => entry.text().to_string(),
            None if trust => "yes".to_owned(),
            None => String::new(),
        };
        // If stdout is closed, ssh has given up and there is nothing to do.
        accepted.set(writeln!(std::io::stdout(), "{reply}").is_ok());
        closing.close();
    });
    if let Some(entry) = &entry {
        let ok = ok.clone();
        entry.connect_activate(move |_| ok.emit_clicked());
    }

    window.present();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_and_passphrases_are_secrets() {
        for message in ["me@laptop's password: ", "Enter passphrase for key '/k': "] {
            assert!(matches!(Prompt::parse(message, None), Prompt::Secret(_)));
        }
    }

    #[test]
    fn unknown_host_question_is_recognised() {
        let message = "Are you sure you want to continue connecting (yes/no/[fingerprint])? ";
        assert!(matches!(Prompt::parse(message, None), Prompt::TrustHost(_)));
    }

    #[test]
    fn ssh_can_ask_for_plain_confirmation() {
        assert_eq!(
            Prompt::parse("Allow use of key?", Some("confirm")),
            Prompt::Confirm("Allow use of key?".into())
        );
    }
}
