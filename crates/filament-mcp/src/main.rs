//! `filament-mcp`: a read-only Model Context Protocol server over Filament
//! Mail's local cache, so an agent can look at the messages a bug report is
//! about.
//!
//! It speaks MCP over stdio (one JSON-RPC 2.0 message per line) and offers
//! tools only. It opens the database read-only for each call: it never runs
//! migrations, and SQLite refuses every write. Nothing here sends, moves,
//! deletes or flags mail. `get_message_source` and `export_message` log in
//! to IMAP with the account's keyring secret, open the mailbox with EXAMINE
//! and fetch with `BODY.PEEK[]`, so the message stays unread. `--offline`
//! turns that off.

mod server;

use server::Server;
use std::io::{BufRead, Write};
use std::path::PathBuf;

const HELP: &str = "\
filament-mcp: read-only MCP server (stdio) over Filament Mail's local cache

Usage: filament-mcp [options]

Options:
  --db PATH           Mail cache to read (default: $XDG_DATA_HOME/filamentmail/mail.db)
  --config PATH       Account config (default: $XDG_CONFIG_HOME/filamentmail/config.toml)
  --reports-dir PATH  Where export_message writes bundles
                      (default: $XDG_STATE_HOME/filamentmail/reports)
  --offline           Never contact a mail server: no get_message_source, and
                      export_message writes the cached data only
  -h, --help          Show this help
  -V, --version       Show the version

Register it with Claude Code:
  claude mcp add filament-mail -- /path/to/filament-mcp
";

fn main() -> anyhow::Result<()> {
    let mut server = Server::from_env();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut path = |name: &str| -> anyhow::Result<PathBuf> {
            args.next()
                .map(PathBuf::from)
                .ok_or_else(|| anyhow::anyhow!("{name} needs a path"))
        };
        match arg.as_str() {
            "--db" => server.db_path = path("--db")?,
            "--config" => server.config_path = path("--config")?,
            "--reports-dir" => server.reports_dir = path("--reports-dir")?,
            "--offline" => server.network = false,
            "-h" | "--help" => {
                print!("{HELP}");
                return Ok(());
            }
            "-V" | "--version" => {
                println!("filament-mcp {}", mail_core::report::APP_VERSION);
                return Ok(());
            }
            other => anyhow::bail!("unknown option {other:?}; see --help"),
        }
    }

    let stdin = std::io::stdin().lock();
    let mut stdout = std::io::stdout().lock();
    for line in stdin.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        if let Some(reply) = server.handle_line(&line) {
            serde_json::to_writer(&mut stdout, &reply)?;
            stdout.write_all(b"\n")?;
            stdout.flush()?;
        }
    }
    Ok(())
}
