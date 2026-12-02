//! The Filament apps Filament MCP serves.
//!
//! Each app is its own MCP server (`filament-mcp serve <id>`), so a client
//! lists its tools under the app's name and the user connects only the apps
//! they want. To add an app:
//!
//! 1. Add a variant here and fill in each match below.
//! 2. Write a module with its tools that implements [`Provider`] (`edit.rs`
//!    is a small example). Keep the tools read-only unless the user turns
//!    writing on, and say in the instructions what the agent may and may
//!    not do.
//! 3. Give it a settings section with an `enabled` switch in `config.rs`.
//! 4. Give it a page in the settings window (`ui.rs`).
//! 5. If it runs as a Flatpak, grant read access to its data in
//!    `packaging/flatpak/dev.lorendb.FilamentMCP.yml`.

use crate::config::McpConfig;
use crate::edit::{self, EditProvider};
use crate::locate::Env;
use crate::mail::{self, MailOptions, MailProvider};
use crate::server::Provider;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppKind {
    Mail,
    Edit,
}

/// Command-line overrides for `filament-mcp serve`.
#[derive(Debug, Clone, Default)]
pub struct Options {
    pub mail: MailOptions,
}

impl AppKind {
    pub const ALL: [Self; 2] = [Self::Mail, Self::Edit];

    /// The name `filament-mcp serve` takes.
    pub fn id(self) -> &'static str {
        match self {
            Self::Mail => "mail",
            Self::Edit => "edit",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|app| app.id() == id)
    }

    /// The MCP server's name, which clients show and register it under.
    pub fn server_name(self) -> &'static str {
        match self {
            Self::Mail => "filament-mail",
            Self::Edit => "filament-edit",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Mail => "Filament Mail",
            Self::Edit => "Filament Edit",
        }
    }

    /// What agents get, in a sentence, for the settings window.
    pub fn summary(self) -> &'static str {
        match self {
            Self::Mail => {
                "Read-only access to the mail Filament Mail keeps on this computer, for \
                 debugging how the app shows a message. Agents may only open the emails you \
                 point them to, and nothing can send, move, delete or flag mail."
            }
            Self::Edit => {
                "Read-only access to the Markdown documents you share: their text, outline, \
                 front matter and spelling, as Filament Edit understands them. Nothing can \
                 change a file."
            }
        }
    }

    /// Sent to the agent when it connects.
    pub fn instructions(self) -> &'static str {
        match self {
            Self::Mail => mail::INSTRUCTIONS,
            Self::Edit => edit::INSTRUCTIONS,
        }
    }

    pub fn enabled(self, config: &McpConfig) -> bool {
        match self {
            Self::Mail => config.mail.enabled,
            Self::Edit => config.edit.enabled,
        }
    }

    pub fn set_enabled(self, config: &mut McpConfig, on: bool) {
        match self {
            Self::Mail => config.mail.enabled = on,
            Self::Edit => config.edit.enabled = on,
        }
    }

    /// The app's tools under `config`, finding its data from the environment.
    pub fn provider(self, config: &McpConfig, options: &Options) -> Box<dyn Provider> {
        let env = Env::current();
        match self {
            Self::Mail => Box::new(MailProvider::new(&config.mail, &options.mail, &env)),
            Self::Edit => Box::new(EditProvider::new(&config.edit, &env)),
        }
    }
}
