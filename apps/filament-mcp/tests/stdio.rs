//! Runs the real binary over stdio against a scratch cache, the way an MCP
//! client does.

use mail_core::mime::parse_rfc822;
use mail_core::{FolderRole, MailDb};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

const RAW: &str = "Message-ID: <e2e@example.test>\r\nFrom: Bo <bo@example.com>\r\n\
    To: me@example.com\r\nSubject: Broken newsletter\r\nDate: Wed, 4 Mar 2026 08:00:00 +0000\r\n\r\n\
    Body text\r\n";

#[test]
fn speaks_mcp_over_stdio() {
    let dir = std::env::temp_dir().join(format!("filament-mcp-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("mail.db");
    {
        let mut db = MailDb::open(&db_path).unwrap();
        let parsed = parse_rfc822(RAW.as_bytes(), "acc", FolderRole::Inbox, "INBOX", 5, false, false);
        db.upsert_parsed_email(&parsed).unwrap();
    }

    let mut child = Command::new(env!("CARGO_BIN_EXE_filament-mcp"))
        .arg("--db")
        .arg(&db_path)
        .arg("--config")
        .arg(dir.join("config.toml"))
        .arg("--reports-dir")
        .arg(dir.join("reports"))
        .arg("--offline")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut send = |message: Value| {
        writeln!(stdin, "{message}").unwrap();
        stdin.flush().unwrap();
    };
    let mut receive = || -> Value {
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };

    send(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {},
        "clientInfo": {"name": "test", "version": "0"}}}));
    assert_eq!(receive()["result"]["protocolVersion"], "2025-06-18");
    send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));

    send(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
        "name": "search_messages", "arguments": {"query": "newsletter"}}}));
    let reply = receive();
    assert_eq!(reply["id"], 2, "the notification got no reply");
    let found: Value =
        serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(found["messages"][0]["row_id"], "acc:INBOX:5");

    send(json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {
        "name": "export_message", "arguments": {"row_id": "acc:INBOX:5"}}}));
    let reply = receive();
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains(&dir.join("reports").display().to_string()), "{text}");

    drop(send);
    drop(stdin);
    assert!(child.wait().unwrap().success(), "exits cleanly at end of input");
    let _ = std::fs::remove_dir_all(&dir);
}
