use crate::model::{
    Account, AccountStatus, Address, Attachment, BodyBlock, FolderRole, MailStore, MailboxInfo,
    Message, ProviderKind, Thread,
};

pub fn seed_store() -> MailStore {
    let accounts = vec![
        Account {
            id: "mail".to_string(),
            label: "Mail".to_string(),
            email: "jordan@northwind.example".to_string(),
            provider: ProviderKind::Imap,
            status: AccountStatus::Connected,
        },
        Account {
            id: "gmail".to_string(),
            label: "Gmail".to_string(),
            email: "jordan@mailbox.example".to_string(),
            provider: ProviderKind::Gmail,
            status: AccountStatus::Connected,
        },
        Account {
            id: "outlook".to_string(),
            label: "Outlook".to_string(),
            email: "jordan@outlook.example".to_string(),
            provider: ProviderKind::Outlook,
            status: AccountStatus::NeedsAuth(
                "OAuth2 token request failed: AADSTS700082: The refresh token has expired due to \
                 inactivity. Add the account again and approve access in the browser."
                    .to_string(),
            ),
        },
    ];

    let threads = vec![
        Thread {
            id: "thr-1".to_string(),
            account_id: "mail".to_string(),
            folder: FolderRole::Inbox,
            imap_mailbox: None,
            subject: "Re: Q4 planning notes".to_string(),
            snippet: "Draft looks good. I moved the review to Friday at 10:30.".to_string(),
            last_timestamp: "18:42".to_string(),
            unread: true,
            flagged: true,
            messages: vec![
                Message {
                    id: "msg-101".to_string(),
                    from: Address::new("Priya Shah", "priya@northwind.example"),
                    to: vec![Address::new("Jordan Hale", "jordan@northwind.example")],
                    cc: vec![],
                    timestamp: "17:19".to_string(),
                    body_blocks: vec![
                        BodyBlock::Paragraph(
                            "I read through the planning draft. The timeline is clear, and the budget section matches what finance asked for last month."
                                .to_string(),
                        ),
                        BodyBlock::Quote(
                            "Please keep the visitor-guide rewrite in this quarter if design can spare a week."
                                .to_string(),
                        ),
                        BodyBlock::Code(
                            "Friday 10:30  review draft\nMonday       send to finance"
                                .to_string(),
                        ),
                    ],
                    raw_html: None,
                    has_remote_images: false,
                    attachments: vec![Attachment {
                        filename: "q4-planning.pdf".to_string(),
                        mime_type: "application/pdf".to_string(),
                        size_bytes: 86_400,
                        ..Default::default()
                    }],
                    imap_uid: None,
                    imap_mailbox: None,
                    message_id: None,
                    sort_epoch: 10,
                    ..Default::default()
                },
                Message {
                    id: "msg-102".to_string(),
                    from: Address::new("Priya Shah", "priya@northwind.example"),
                    to: vec![Address::new("Jordan Hale", "jordan@northwind.example")],
                    cc: vec![Address::new("Sam Ortiz", "sam@northwind.example")],
                    timestamp: "18:42".to_string(),
                    body_blocks: vec![
                        BodyBlock::Paragraph(
                            "Draft looks good. I moved the review to Friday at 10:30 so Sam can join."
                                .to_string(),
                        ),
                        BodyBlock::BulletList(vec![
                            "Budget table is ready for finance.".to_string(),
                            "Visitor guide still needs a final pass on the map page.".to_string(),
                        ]),
                        // Quoted history, hidden behind "Show quoted text".
                        BodyBlock::Paragraph(
                            "On Tue, Nov 25, 2025 at 17:19, Priya Shah <priya@northwind.example> wrote:"
                                .to_string(),
                        ),
                        BodyBlock::Quote(
                            "I read through the planning draft. The timeline is clear, and the budget section matches what finance asked for last month.\n\nFriday 10:30  review draft\nMonday       send to finance"
                                .to_string(),
                        ),
                    ],
                    raw_html: None,
                    has_remote_images: false,
                    attachments: vec![],
                    imap_uid: None,
                    imap_mailbox: None,
                    message_id: None,
                    sort_epoch: 20,
                    ..Default::default()
                },
            ],
        },
        Thread {
            id: "thr-2".to_string(),
            account_id: "gmail".to_string(),
            folder: FolderRole::Inbox,
            imap_mailbox: None,
            subject: "Northwind Supply — Order NS-18422 has shipped".to_string(),
            snippet: "Your desk lamp and notebook set left the warehouse this morning.".to_string(),
            last_timestamp: "16:05".to_string(),
            unread: true,
            flagged: false,
            messages: vec![Message {
                id: "msg-103".to_string(),
                from: Address::new("Northwind Supply", "orders@northwind-supply.example"),
                to: vec![Address::new("Jordan Hale", "jordan@mailbox.example")],
                cc: vec![],
                timestamp: "16:05".to_string(),
                body_blocks: vec![
                    BodyBlock::Heading("Order NS-18422 is on the way".to_string()),
                    BodyBlock::Paragraph(
                        "Your desk lamp and notebook set left the warehouse this morning. Estimated delivery is Monday before 18:00."
                            .to_string(),
                    ),
                    BodyBlock::BulletList(vec![
                        "1x Desk lamp, matte black".to_string(),
                        "2x Notebook, ruled".to_string(),
                        "1x Shipping".to_string(),
                    ]),
                    BodyBlock::Paragraph(
                        "A copy of the receipt is attached. Tracking updates will arrive at this address."
                            .to_string(),
                    ),
                ],
                raw_html: Some(
                    r#"<h2>Order NS-18422 is on the way</h2>
<p>Your desk lamp and notebook set left the warehouse this morning.</p>
<table border="1" cellpadding="8" cellspacing="0" style="border-collapse:collapse;width:100%">
  <tr><th align="left">Item</th><th align="right">Qty</th></tr>
  <tr><td>Desk lamp, matte black</td><td align="right">1</td></tr>
  <tr><td>Notebook, ruled</td><td align="right">2</td></tr>
  <tr><td>Shipping</td><td align="right">1</td></tr>
</table>
<img src="https://example.com/pixel.png" width="1" height="1" alt="" />
<script>alert('xss')</script>"#
                        .to_string(),
                ),
                has_remote_images: true,
                attachments: vec![Attachment {
                    filename: "invoice-NS-18422.pdf".to_string(),
                    mime_type: "application/pdf".to_string(),
                    size_bytes: 92_160,
                    ..Default::default()
                }],
                imap_uid: None,
                imap_mailbox: None,
                message_id: None,
                sort_epoch: 19,
                ..Default::default()
            }],
        },
        Thread {
            id: "thr-9".to_string(),
            account_id: "gmail".to_string(),
            folder: FolderRole::Inbox,
            imap_mailbox: None,
            subject: "Re: Stall at the Pier 4 night market".to_string(),
            snippet: "Stall 12 is yours, next to the info booth.".to_string(),
            last_timestamp: "15:40".to_string(),
            unread: false,
            flagged: false,
            messages: vec![
                Message {
                    id: "msg-110".to_string(),
                    from: Address::new("Jordan Hale", "jordan@mailbox.example"),
                    to: vec![Address::new("Maya Chen", "maya@harbor.example")],
                    timestamp: "09:12".to_string(),
                    body_blocks: vec![
                        BodyBlock::Paragraph("Hi Maya,".to_string()),
                        BodyBlock::Paragraph(
                            "Is a stall still free at the Pier 4 night market on Saturday? We'd bring the visitor guides and a table."
                                .to_string(),
                        ),
                        BodyBlock::Paragraph("Jordan".to_string()),
                    ],
                    raw_html: Some(
                        r#"<div dir="ltr">Hi Maya,<div><br></div><div>Is a stall still free at the Pier 4 night market on Saturday? We'd bring the visitor guides and a table.</div><div><br></div><div>Jordan</div></div>"#
                            .to_string(),
                    ),
                    sort_epoch: 11,
                    ..Default::default()
                },
                // A Gmail reply: the quoted history is hidden behind "Show quoted text".
                Message {
                    id: "msg-111".to_string(),
                    from: Address::new("Maya Chen", "maya@harbor.example"),
                    to: vec![Address::new("Jordan Hale", "jordan@mailbox.example")],
                    timestamp: "15:40".to_string(),
                    body_blocks: vec![
                        BodyBlock::Paragraph("Hi Jordan,".to_string()),
                        BodyBlock::Paragraph(
                            "Stall 12 is yours, next to the info booth. Setup starts at 16:00; bring your own table cover."
                                .to_string(),
                        ),
                        BodyBlock::Paragraph("Maya".to_string()),
                        BodyBlock::Paragraph(
                            "On Mon, Nov 24, 2025 at 9:12 AM Jordan Hale <jordan@mailbox.example> wrote:"
                                .to_string(),
                        ),
                        BodyBlock::Quote(
                            "Hi Maya,\n\nIs a stall still free at the Pier 4 night market on Saturday? We'd bring the visitor guides and a table.\n\nJordan"
                                .to_string(),
                        ),
                    ],
                    raw_html: Some(
                        r#"<div dir="ltr">Hi Jordan,<div><br></div><div>Stall 12 is yours, next to the info booth. Setup starts at 16:00; bring your own table cover.</div><div><br></div><div>Maya</div></div><br><div class="gmail_quote gmail_quote_container"><div dir="ltr" class="gmail_attr">On Mon, Nov 24, 2025 at 9:12 AM Jordan Hale &lt;<a href="mailto:jordan@mailbox.example">jordan@mailbox.example</a>&gt; wrote:<br></div><blockquote class="gmail_quote" style="margin:0px 0px 0px 0.8ex;border-left:1px solid rgb(204,204,204);padding-left:1ex"><div dir="ltr">Hi Maya,<div><br></div><div>Is a stall still free at the Pier 4 night market on Saturday? We'd bring the visitor guides and a table.</div><div><br></div><div>Jordan</div></div></blockquote></div>"#
                            .to_string(),
                    ),
                    sort_epoch: 18,
                    ..Default::default()
                },
            ],
        },
        Thread {
            id: "thr-3".to_string(),
            account_id: "outlook".to_string(),
            folder: FolderRole::Inbox,
            imap_mailbox: None,
            subject: "Kickoff notes for the Maple Street renovation".to_string(),
            snippet: "Site walk is Thursday. Please skim the brief before then.".to_string(),
            last_timestamp: "14:18".to_string(),
            unread: true,
            flagged: false,
            messages: vec![Message {
                id: "msg-104".to_string(),
                from: Address::new("Sam Ortiz", "sam@northwind.example"),
                to: vec![Address::new("Jordan Hale", "jordan@outlook.example")],
                cc: vec![],
                timestamp: "14:18".to_string(),
                body_blocks: vec![
                    BodyBlock::Paragraph(
                        "Site walk for the Maple Street renovation is Thursday at 09:00. Please skim the brief before then."
                            .to_string(),
                    ),
                    BodyBlock::BulletList(vec![
                        "Meet the contractor at the front entrance.".to_string(),
                        "Confirm which rooms stay open during the first week.".to_string(),
                        "Send any access questions to the building manager by Wednesday.".to_string(),
                    ]),
                ],
                raw_html: None,
                has_remote_images: false,
                attachments: vec![],
                imap_uid: None,
                imap_mailbox: None,
                message_id: None,
                sort_epoch: 18,
                ..Default::default()
            }],
        },
        Thread {
            id: "thr-4".to_string(),
            account_id: "mail".to_string(),
            folder: FolderRole::Inbox,
            imap_mailbox: None,
            subject: "New sign-in to your mailbox".to_string(),
            snippet: "A browser in Portland signed in to jordan@northwind.example.".to_string(),
            last_timestamp: "Yesterday".to_string(),
            unread: false,
            flagged: false,
            messages: vec![Message {
                id: "msg-105".to_string(),
                from: Address::new("Northwind Mail", "security@northwind.example"),
                to: vec![Address::new("Jordan Hale", "jordan@northwind.example")],
                cc: vec![],
                timestamp: "Yesterday 21:11".to_string(),
                body_blocks: vec![
                    BodyBlock::Paragraph(
                        "A browser in Portland signed in to jordan@northwind.example. If this was you, no action is needed."
                            .to_string(),
                    ),
                    BodyBlock::Code(
                        "When: yesterday, 21:04\nWhere: Portland\nApp: webmail"
                            .to_string(),
                    ),
                ],
                raw_html: None,
                has_remote_images: false,
                attachments: vec![],
                imap_uid: None,
                imap_mailbox: None,
                message_id: None,
                sort_epoch: 17,
                ..Default::default()
            }],
        },
        Thread {
            id: "thr-5".to_string(),
            account_id: "gmail".to_string(),
            folder: FolderRole::Inbox,
            imap_mailbox: None,
            subject: "Harbor Weekly — events for late November".to_string(),
            snippet: "Night market on Saturday, plus two talks at the library.".to_string(),
            last_timestamp: "Nov 25".to_string(),
            unread: false,
            flagged: true,
            messages: vec![Message {
                id: "msg-106".to_string(),
                from: Address::new("Harbor Weekly", "news@harbor.example"),
                to: vec![Address::new("Jordan Hale", "jordan@mailbox.example")],
                cc: vec![],
                timestamp: "Nov 25 09:00".to_string(),
                body_blocks: vec![
                    BodyBlock::Heading("This week".to_string()),
                    BodyBlock::BulletList(vec![
                        "Saturday night market on Pier 4, 17:00 to 21:00.".to_string(),
                        "Library talk: city archives, Sunday at 14:00.".to_string(),
                        "Volunteer shift for the food pantry still has two open slots.".to_string(),
                    ]),
                ],
                // A fixed 600 px newsletter layout, as most are.
                raw_html: Some(
                    r#"<table role="presentation" width="600" align="center" cellpadding="0" cellspacing="0" style="width:600px;background:#ffffff;color:#1f2933">
  <tr><td style="background:#0b3d5c;color:#ffffff;padding:24px 32px;font-size:28px;font-weight:bold">Harbor Weekly</td></tr>
  <tr><td style="padding:24px 32px">
    <h2 style="margin:0 0 12px">This week</h2>
    <ul style="margin:0;padding-left:20px">
      <li>Saturday night market on Pier 4, 17:00 to 21:00.</li>
      <li>Library talk: city archives, Sunday at 14:00.</li>
      <li>Volunteer shift for the food pantry still has two open slots.</li>
    </ul>
  </td></tr>
  <tr><td style="padding:16px 32px;background:#eef2f5;color:#52606d;font-size:12px">Events for late November. You get Harbor Weekly because you signed up at the library.</td></tr>
</table>"#
                        .to_string(),
                ),
                has_remote_images: false,
                attachments: vec![],
                imap_uid: None,
                imap_mailbox: None,
                message_id: None,
                sort_epoch: 16,
                // The newsletter's List-Unsubscribe headers, with one-click.
                unsubscribe: Some(crate::unsubscribe::ListUnsubscribe {
                    uris: vec!["https://harbor.example/unsubscribe/7f3a".to_string()],
                    one_click: true,
                    list_name: Some("Harbor Weekly".to_string()),
                }),
                ..Default::default()
            }],
        },
        Thread {
            id: "thr-6".to_string(),
            account_id: "outlook".to_string(),
            folder: FolderRole::Inbox,
            imap_mailbox: None,
            subject: "Design review — Tuesday at 10:30".to_string(),
            snippet: "Conference room B. The latest pages are attached.".to_string(),
            last_timestamp: "Nov 24".to_string(),
            unread: false,
            flagged: false,
            messages: vec![Message {
                id: "msg-107".to_string(),
                from: Address::new("Alex Rivera", "alex@studio.example"),
                to: vec![Address::new("Jordan Hale", "jordan@outlook.example")],
                cc: vec![],
                timestamp: "Nov 24 11:30".to_string(),
                body_blocks: vec![BodyBlock::Paragraph(
                    "Design review is Tuesday at 10:30 in conference room B. The latest pages are attached. Reply if you need to move it."
                        .to_string(),
                )],
                raw_html: None,
                has_remote_images: false,
                attachments: vec![Attachment {
                    filename: "review.ics".to_string(),
                    mime_type: "text/calendar".to_string(),
                    size_bytes: 1_240,
                    ..Default::default()
                }],
                imap_uid: None,
                imap_mailbox: None,
                message_id: None,
                sort_epoch: 15,
                ..Default::default()
            }],
        },
        Thread {
            id: "thr-7".to_string(),
            account_id: "mail".to_string(),
            folder: FolderRole::Sent,
            imap_mailbox: None,
            subject: "Visitor guide draft".to_string(),
            snippet: "Attached the latest pages. The map still needs a caption.".to_string(),
            last_timestamp: "Nov 23".to_string(),
            unread: false,
            flagged: false,
            messages: vec![Message {
                id: "msg-108".to_string(),
                from: Address::new("Jordan Hale", "jordan@northwind.example"),
                to: vec![Address::new("Alex Rivera", "alex@studio.example")],
                cc: vec![],
                timestamp: "Nov 23 19:50".to_string(),
                body_blocks: vec![BodyBlock::Paragraph(
                    "Attached the latest pages of the visitor guide. The map still needs a caption, and I left a note on the hours section."
                        .to_string(),
                )],
                raw_html: None,
                has_remote_images: false,
                attachments: vec![],
                imap_uid: None,
                imap_mailbox: None,
                message_id: None,
                sort_epoch: 14,
                ..Default::default()
            }],
        },
        Thread {
            id: "thr-8".to_string(),
            account_id: "gmail".to_string(),
            folder: FolderRole::Archive,
            imap_mailbox: None,
            subject: "October office invoice is paid".to_string(),
            snippet: "Invoice 4418 was paid on November 2. A receipt is on file.".to_string(),
            last_timestamp: "Nov 20".to_string(),
            unread: false,
            flagged: false,
            messages: vec![Message {
                id: "msg-109".to_string(),
                from: Address::new("Northwind Billing", "billing@northwind.example"),
                to: vec![Address::new("Jordan Hale", "jordan@mailbox.example")],
                cc: vec![],
                timestamp: "Nov 20 07:12".to_string(),
                body_blocks: vec![BodyBlock::Paragraph(
                    "Invoice 4418 for the October office supplies was paid on November 2. A receipt is on file if you need it later."
                        .to_string(),
                )],
                raw_html: None,
                has_remote_images: false,
                attachments: vec![],
                imap_uid: None,
                imap_mailbox: None,
                message_id: None,
                sort_epoch: 13,
                ..Default::default()
            }],
        },
    ];

    let threads = threads
        .into_iter()
        .map(|mut thread| {
            // Per-message state mirrors the thread: the latest message carries
            // the unread mark, every message lives in the thread's folder.
            let last = thread.messages.len().saturating_sub(1);
            for (idx, msg) in thread.messages.iter_mut().enumerate() {
                msg.folder = thread.folder;
                msg.flagged = thread.flagged;
                msg.unread = thread.unread && idx == last;
                if msg.subject.is_empty() {
                    msg.subject = thread.subject.clone();
                }
            }
            thread
        })
        .collect();

    let mut store = MailStore::new(accounts, threads);
    // Folders of the accounts' own, for the folder rail and the phone's drawer.
    store.mailboxes = [
        ("mail", "Projects"),
        ("mail", "Projects/Harbor"),
        ("mail", "Projects/Maple Street"),
        ("mail", "Receipts"),
        ("gmail", "Travel"),
    ]
    .into_iter()
    .map(|(account, name)| MailboxInfo {
        account_id: account.to_string(),
        name: name.to_string(),
        delimiter: Some("/".to_string()),
        role: None,
        unread_count: 0,
    })
    .collect();
    store
}
