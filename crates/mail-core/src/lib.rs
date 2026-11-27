pub mod config;
pub mod html_preview;
pub mod imap_smtp;
pub mod imap_worker;
pub mod inbox_watch;
pub mod mime;
pub mod mock;
pub mod model;
pub mod oauth;
pub mod provider;
pub mod secrets;
pub mod storage;
pub mod sync_state;

pub use config::{AccountConfig, AppConfig, AuthConfig};
pub use html_preview::{open_sanitized_html_preview, sanitize_html_for_preview};
pub use mime::{is_synthetic_plain_html, markdown_to_simple_html};
pub use model::{
    Account, AccountStatus, Address, Attachment, BodyBlock, FilterMode, Folder, FolderRole,
    FolderSelection, MailStore, MailboxInfo, Message, MessageCopy, ProviderKind, Thread,
    format_list_timestamp, format_message_timestamp,
};
pub use imap_worker::{EventSink, ImapCommand, ImapWorker, WorkerEvent};
pub use inbox_watch::InboxWatcher;
pub use provider::{MailProvider, SendDraft, SyncEvent};
pub use storage::MailDb;
pub use sync_state::{MailboxSyncState, ServerFlags, UidValidityCheck};
