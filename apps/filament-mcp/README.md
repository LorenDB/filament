# Filament MCP

Filament MCP lets AI agents such as Claude Code use the Filament apps through the [Model Context Protocol](https://modelcontextprotocol.io). Each app is its own MCP server with its own switch, and a small settings window decides what agents get. Every tool only reads: an agent cannot send, move, delete or flag mail, or change a document.

| App | Server | Tools |
|---|---|---|
| Filament Mail | `filament-mail` | `list_accounts`, `list_mailboxes`, `search_messages`, `get_message`, `get_thread`, `get_message_source`, `export_message` |
| Filament Edit | `filament-edit` | `list_documents`, `read_document`, `document_info`, `search_documents`, `check_spelling` |

## Settings window

Run `filament-mcp` with no arguments (or open **Filament MCP** from the app menu). Each app's page has:

- an **On/Off** switch. Turning an app off withdraws its tools at once, even from agents already connected: running servers re-read the settings before every request and tell their clients the tool list changed.
- its status: whether the app's data was found, and how much is shared.
- its settings:
  - **Mail** — *Fetch from the mail server*: lets `get_message_source` and `export_message` log in to IMAP, read-only (`EXAMINE` + `BODY.PEEK[]`, so the message stays unread), using the account's password or token from the keyring. Off keeps agents to the local cache.
  - **Edit** — *Recent files* shares the documents Filament Edit lists as recently opened; *Shared folders* shares every Markdown document under the folders you add. Hidden folders, build folders (`node_modules`, `target`, …) and symlinked folders are skipped, as in Edit's sidebar.
- the tools agents get, and the command and JSON to connect a client.

Below the apps, **Activity** lists what agents asked for, and **Appearance** sets the window's theme: System (the desktop's light or dark style), Light or Dark.

| Key | Action |
|---|---|
| `↑`/`↓` (`k`/`j`) | Choose an app |
| `Space` | Turn the chosen app on or off |
| `Ctrl+C` | Copy the Claude Code command for the chosen app |
| `Ctrl+Shift+C` | Copy the JSON client config for the chosen app |
| `Ctrl+O` | Share a folder (Edit) |
| `Ctrl+R`, `F5` | Re-read the settings and check the apps again |
| `Ctrl+Shift+T` | Switch between light and dark (Appearance also offers System) |
| `Ctrl+Q`, `Ctrl+W` | Close |

Apps are on by default. Edit shares only its recent files until you add a folder.

The settings live in `$XDG_CONFIG_HOME/filamentmcp/config.toml` (`~/.var/app/dev.lorendb.FilamentMCP/config/filamentmcp/config.toml` for the Flatpak):

```toml
theme = "system"

[mail]
enabled = true
fetch_from_server = true

[edit]
enabled = true
recent_files = true
folders = ["/home/me/notes"]
```

If the file cannot be parsed, every server refuses its tools until it is fixed.

## Connecting a client

The settings window shows the exact command for the way Filament MCP is installed; copy it from there. For a build from source:

```bash
cargo build --release -p filament-mcp
claude mcp add --scope user filament-mail -- "$PWD/target/release/filament-mcp" serve mail
claude mcp add --scope user filament-edit -- "$PWD/target/release/filament-mcp" serve edit
```

For the Flatpak, the command is `flatpak run dev.lorendb.FilamentMCP serve <app>`. Other clients take the same command in their `mcpServers` JSON.

`serve mail` also takes `--db`, `--config` and `--reports-dir` to read other files, and `--offline` to never contact a mail server whatever the settings say. `filament-mcp --help` lists them.

## Where it finds the apps' data

Filament MCP reads the data of the Filament Mail and Filament Edit installed on the host (`~/.local/share/filamentmail`, `~/.config/filamentedit`, …) or as Flatpaks (`~/.var/app/<app ID>/…`). When both exist, it uses the one used last. Mail's cache is opened read-only and never migrated, so after an update that changes the cache's schema, open Filament Mail once before using its server.

The Flatpak can read those folders and your home folder, read-only; it can write only its own settings and the bundles `export_message` writes under its state folder.
