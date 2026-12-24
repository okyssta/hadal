//! Browser sign-in, shared by `hadal auth` and the TUI.

use std::process::{Command, Stdio};

use hadal_core::oauth::{self, Account, Signed};

/// The sign-in a provider offers, if any.
pub fn account_for(provider: &str) -> Option<Account> {
    match provider {
        "chatgpt" => Some(Account::ChatGpt),
        "openrouter" => Some(Account::OpenRouter),
        _ => None,
    }
}

/// Best effort; the URL is shown as well.
pub fn open_browser(url: &str) {
    // Not `cmd /c start`: cmd would split the URL at every `&`.
    let mut command = if cfg!(windows) {
        let mut c = Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler");
        c
    } else if cfg!(target_os = "macos") {
        Command::new("open")
    } else {
        Command::new("xdg-open")
    };
    let _ = command
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

/// Wait for the browser and store what came back.
pub async fn complete(login: oauth::Login) -> Result<(), String> {
    match oauth::finish(login).await.map_err(|e| e.to_string())? {
        Signed::ChatGpt => Ok(()),
        Signed::Key(key) => {
            crate::creds::add_account("openrouter", "Browser sign-in", &key).map(|_| ())
        }
    }
}
