use crate::identity::Identity;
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
            // Jordan also answers the shop's support address.
            identities: vec![Identity {
                email: "support@northwind.example".to_string(),
                name: Some("Northwind Support".to_string()),
                signature: Some("Northwind Supply · Customer support\nhelp.northwind.example".to_string()),
                reply_to: None,
            }],
        },
        Account {
            id: "gmail".to_string(),
            label: "Gmail".to_string(),
            email: "jordan@mailbox.example".to_string(),
            provider: ProviderKind::Gmail,
            status: AccountStatus::Connected,
            identities: Vec::new(),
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
            identities: Vec::new(),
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
                    BodyBlock::Paragraph(
                        "The brief is attached, with photos from Tuesday's visit and the floor plan."
                            .to_string(),
                    ),
                ],
                raw_html: None,
                has_remote_images: false,
                attachments: std::iter::once(Attachment {
                    filename: "maple-street-brief.pdf".to_string(),
                    mime_type: "application/pdf".to_string(),
                    size_bytes: 148_480,
                    ..Default::default()
                })
                .chain(demo_image_attachments("msg-104"))
                .collect(),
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
        // Sent to the Mail account's support@ alias: a reply goes out from it.
        Thread {
            id: "thr-10".to_string(),
            account_id: "mail".to_string(),
            folder: FolderRole::Inbox,
            imap_mailbox: None,
            subject: "Lamp from order NS-18390 arrived with a cracked shade".to_string(),
            snippet: "The shade was cracked when I opened the box. Could you send a replacement?"
                .to_string(),
            last_timestamp: "Yesterday".to_string(),
            unread: true,
            flagged: false,
            messages: vec![Message {
                id: "msg-112".to_string(),
                from: Address::new("Mara Okafor", "mara.okafor@fastmail.example"),
                to: vec![Address::new("Northwind Support", "support@northwind.example")],
                cc: vec![],
                timestamp: "Yesterday 17:48".to_string(),
                body_blocks: vec![
                    BodyBlock::Paragraph("Hello,".to_string()),
                    BodyBlock::Paragraph(
                        "The table lamp from order NS-18390 came today, and the shade was cracked when I opened the box. The base is fine. Could you send a replacement shade?"
                            .to_string(),
                    ),
                    BodyBlock::Paragraph("Thanks, Mara".to_string()),
                ],
                raw_html: None,
                has_remote_images: false,
                attachments: vec![],
                imap_uid: None,
                imap_mailbox: None,
                message_id: Some("ns-18390-shade@fastmail.example".to_string()),
                sort_epoch: 17,
                ..Default::default()
            }],
        },
        // An answer to an invitation Jordan sent.
        Thread {
            id: "thr-11".to_string(),
            account_id: "mail".to_string(),
            folder: FolderRole::Inbox,
            imap_mailbox: None,
            subject: "Accepted: Q4 planning review".to_string(),
            snippet: "Priya Shah has accepted this invitation.".to_string(),
            last_timestamp: "Yesterday".to_string(),
            unread: false,
            flagged: false,
            messages: vec![Message {
                id: "msg-113".to_string(),
                from: Address::new("Priya Shah", "priya@northwind.example"),
                to: vec![Address::new("Jordan Hale", "jordan@northwind.example")],
                cc: vec![],
                timestamp: "Yesterday 16:20".to_string(),
                body_blocks: vec![BodyBlock::Paragraph(
                    "Priya Shah has accepted this invitation.".to_string(),
                )],
                raw_html: None,
                has_remote_images: false,
                attachments: vec![Attachment {
                    filename: "invite.ics".to_string(),
                    mime_type: "text/calendar".to_string(),
                    size_bytes: demo_calendar("msg-113").map_or(0, |ics| ics.len() as u64),
                    ..Default::default()
                }],
                imap_uid: None,
                imap_mailbox: None,
                message_id: Some("q4-review-accepted@northwind.example".to_string()),
                sort_epoch: 16,
                ..Default::default()
            }],
        },
        // Bcc'd to the support@ alias, which forwards to Jordan's mailbox: To names
        // none of Jordan's addresses, and the reply goes out from the address it
        // was delivered to.
        Thread {
            id: "thr-12".to_string(),
            account_id: "mail".to_string(),
            folder: FolderRole::Inbox,
            imap_mailbox: None,
            subject: "December pickups around the holidays".to_string(),
            snippet: "Our depot is closed Dec 24–26. Pickups booked for those days move to Dec 23 or Dec 29."
                .to_string(),
            last_timestamp: "Yesterday".to_string(),
            unread: true,
            flagged: false,
            messages: vec![Message {
                id: "msg-114".to_string(),
                from: Address::new("Halden Freight", "dispatch@haldenfreight.example"),
                to: vec![Address::new("Halden Freight", "dispatch@haldenfreight.example")],
                cc: vec![],
                timestamp: "Yesterday 09:12".to_string(),
                body_blocks: vec![
                    BodyBlock::Paragraph("Hello,".to_string()),
                    BodyBlock::Paragraph(
                        "Our depot is closed Dec 24–26. Pickups booked for those days move to Dec 23 or Dec 29. Reply to this message with the day that suits you, and we'll confirm the time window."
                            .to_string(),
                    ),
                    BodyBlock::Paragraph("Halden Freight dispatch".to_string()),
                ],
                message_id: Some("december-pickups@haldenfreight.example".to_string()),
                delivered_to: vec![
                    "jordan@northwind.example".to_string(),
                    "support@northwind.example".to_string(),
                ],
                sort_epoch: 9,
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
        // A meeting invitation: Alex asks Jordan's Outlook address to a weekly review.
        Thread {
            id: "thr-6".to_string(),
            account_id: "outlook".to_string(),
            folder: FolderRole::Inbox,
            imap_mailbox: None,
            subject: "Invitation: Design review".to_string(),
            snippet: "Let's walk through the visitor guide pages before they go to print."
                .to_string(),
            last_timestamp: "Nov 24".to_string(),
            unread: false,
            flagged: false,
            messages: vec![Message {
                id: "msg-107".to_string(),
                from: Address::new("Alex Rivera", "alex@studio.example"),
                to: vec![Address::new("Jordan Hale", "jordan@outlook.example")],
                cc: vec![Address::new("Priya Shah", "priya@northwind.example")],
                timestamp: "Nov 24 11:30".to_string(),
                body_blocks: vec![
                    BodyBlock::Paragraph(
                        "Let's walk through the visitor guide pages before they go to print. Join from the Meet link, or come by conference room B if you are at the studio."
                            .to_string(),
                    ),
                    BodyBlock::Paragraph("Alex".to_string()),
                ],
                raw_html: None,
                has_remote_images: false,
                attachments: vec![Attachment {
                    filename: "invite.ics".to_string(),
                    mime_type: "text/calendar".to_string(),
                    size_bytes: demo_calendar("msg-107").map_or(0, |ics| ics.len() as u64),
                    ..Default::default()
                }],
                imap_uid: None,
                imap_mailbox: None,
                message_id: Some("design-review-invite@studio.example".to_string()),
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
                // Real times, so the sample inbox shows the user's clock and its
                // labels move with the day like a real one's.
                if let Some(epoch) = demo_epoch(&msg.timestamp) {
                    msg.sort_epoch = epoch;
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

/// The time a sample message's label ("17:19", "Yesterday 21:11", "Nov 25 09:00")
/// stands for, counting from today. The dated labels are written against Nov 26.
fn demo_epoch(label: &str) -> Option<i64> {
    let (days_ago, time) = if let Some(time) = label.strip_prefix("Yesterday ") {
        (1, time)
    } else if label.len() == 5 && label.as_bytes()[2] == b':' {
        (0, label)
    } else {
        let mut words = label.split(' ');
        let _month = words.next()?;
        let day: i64 = words.next()?.parse().ok()?;
        (26 - day, words.next()?)
    };
    let (hour, minute) = time.split_once(':')?;
    let now = jiff::Zoned::now();
    now.date()
        .checked_sub(jiff::Span::new().days(days_ago))
        .ok()?
        .at(hour.parse().ok()?, minute.parse().ok()?, 0, 0)
        .to_zoned(now.time_zone().clone())
        .ok()
        .map(|t| t.timestamp().as_second())
}

/// A picture attached to a sample message. It is drawn in code when asked for,
/// so the repository carries no image files and the sample inbox no bytes.
struct DemoImage {
    message_id: &'static str,
    /// Where it sits in the message's `attachments` (its `part_index`).
    part_index: usize,
    filename: &'static str,
    width: u32,
    height: u32,
    draw: fn(&mut Canvas),
}

const DEMO_IMAGES: [DemoImage; 3] = [
    DemoImage {
        message_id: "msg-104",
        part_index: 1,
        filename: "front-entrance.png",
        width: 640,
        height: 426,
        draw: draw_front_entrance,
    },
    DemoImage {
        message_id: "msg-104",
        part_index: 2,
        filename: "kitchen.png",
        width: 480,
        height: 640,
        draw: draw_kitchen,
    },
    DemoImage {
        message_id: "msg-104",
        part_index: 3,
        filename: "floor-plan.png",
        width: 600,
        height: 600,
        draw: draw_floor_plan,
    },
];

/// The image attachments of a sample message, in `part_index` order.
fn demo_image_attachments(message_id: &str) -> Vec<Attachment> {
    DEMO_IMAGES
        .iter()
        .filter(|img| img.message_id == message_id)
        .map(|img| Attachment {
            filename: img.filename.to_string(),
            mime_type: "image/png".to_string(),
            size_bytes: stored_png_len(img.width, img.height) as u64,
            ..Default::default()
        })
        .collect()
}

/// The bytes of a sample message's attachment, as
/// [`crate::MailDb::load_attachment_by_index`] gives a cached one's: its media
/// type and contents. Only the sample pictures and invitations have bytes; the
/// other sample attachments (the PDFs) are names only.
pub fn attachment_bytes(message_id: &str, part_index: usize) -> Option<(String, Vec<u8>)> {
    if part_index == 0
        && let Some(ics) = demo_calendar(message_id)
    {
        return Some(("text/calendar".to_string(), ics.into_bytes()));
    }
    let img = DEMO_IMAGES
        .iter()
        .find(|img| img.message_id == message_id && img.part_index == part_index)?;
    let mut canvas = Canvas::new(img.width, img.height, 0xffffff);
    (img.draw)(&mut canvas);
    Some(("image/png".to_string(), canvas.png()))
}

/// The calendar part of a sample invitation (`msg-107`) or answer (`msg-113`),
/// dated a few days ahead so the reader always shows a meeting still to come.
fn demo_calendar(message_id: &str) -> Option<String> {
    use jiff::civil::Weekday;
    let today = jiff::Zoned::now().date();
    // The first `weekday` at least `min_days` after today.
    let next = |min_days: i64, weekday: Weekday| {
        today
            .checked_add(jiff::Span::new().days(min_days - 1))
            .and_then(|day| day.nth_weekday(1, weekday))
            .ok()
    };
    let stamp = jiff::Timestamp::now()
        .strftime("%Y%m%dT%H%M%SZ")
        .to_string();
    let lines: Vec<String> = match message_id {
        "msg-107" => {
            let day = next(2, Weekday::Tuesday)?.strftime("%Y%m%d").to_string();
            [
                "BEGIN:VCALENDAR",
                "PRODID:-//Google Inc//Google Calendar 70.9054//EN",
                "VERSION:2.0",
                "CALSCALE:GREGORIAN",
                "METHOD:REQUEST",
                "BEGIN:VTIMEZONE",
                "TZID:America/Los_Angeles",
                "X-LIC-LOCATION:America/Los_Angeles",
                "BEGIN:DAYLIGHT",
                "TZOFFSETFROM:-0800",
                "TZOFFSETTO:-0700",
                "TZNAME:PDT",
                "DTSTART:19700308T020000",
                "RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=2SU",
                "END:DAYLIGHT",
                "BEGIN:STANDARD",
                "TZOFFSETFROM:-0700",
                "TZOFFSETTO:-0800",
                "TZNAME:PST",
                "DTSTART:19701101T020000",
                "RRULE:FREQ=YEARLY;BYMONTH=11;BYDAY=1SU",
                "END:STANDARD",
                "END:VTIMEZONE",
                "BEGIN:VEVENT",
                format!("DTSTART;TZID=America/Los_Angeles:{day}T103000").as_str(),
                format!("DTEND;TZID=America/Los_Angeles:{day}T113000").as_str(),
                "RRULE:FREQ=WEEKLY;BYDAY=TU;COUNT=4",
                format!("DTSTAMP:{stamp}").as_str(),
                "ORGANIZER;CN=Alex Rivera:mailto:alex@studio.example",
                "UID:design-review-4f1c@studio.example",
                "ATTENDEE;ROLE=CHAIR;PARTSTAT=ACCEPTED;CN=Alex Rivera:mailto:alex@studio.example",
                "ATTENDEE;ROLE=REQ-PARTICIPANT;PARTSTAT=NEEDS-ACTION;RSVP=TRUE;CN=Jordan Hale:",
                " mailto:jordan@outlook.example",
                "ATTENDEE;ROLE=REQ-PARTICIPANT;PARTSTAT=ACCEPTED;CN=Priya Shah:mailto:priya@",
                " northwind.example",
                "ATTENDEE;ROLE=OPT-PARTICIPANT;PARTSTAT=TENTATIVE;CN=Sam Okafor:mailto:sam@st",
                " udio.example",
                "ATTENDEE;CUTYPE=ROOM;ROLE=NON-PARTICIPANT;PARTSTAT=ACCEPTED;CN=Conference r",
                " oom B:mailto:room-b@studio.example",
                "X-GOOGLE-CONFERENCE:https://meet.google.com/xvf-qpzr-kdm",
                "DESCRIPTION:Walk through the visitor guide pages before they go to print.\\n",
                " \\nJoin with Google Meet: https://meet.google.com/xvf-qpzr-kdm",
                "LOCATION:Conference room B\\, https://meet.google.com/xvf-qpzr-kdm",
                "SEQUENCE:0",
                "STATUS:CONFIRMED",
                "SUMMARY:Design review",
                "TRANSP:OPAQUE",
                "END:VEVENT",
                "END:VCALENDAR",
            ]
            .map(str::to_string)
            .to_vec()
        }
        "msg-113" => {
            let start = next(1, Weekday::Friday)?
                .at(10, 30, 0, 0)
                .to_zoned(jiff::tz::TimeZone::system())
                .ok()?
                .timestamp();
            let end = start.checked_add(jiff::Span::new().hours(1)).ok()?;
            let utc = |t: jiff::Timestamp| t.strftime("%Y%m%dT%H%M%SZ").to_string();
            [
                "BEGIN:VCALENDAR",
                "PRODID:-//Apple Inc.//macOS 15.1//EN",
                "VERSION:2.0",
                "METHOD:REPLY",
                "BEGIN:VEVENT",
                format!("DTSTART:{}", utc(start)).as_str(),
                format!("DTEND:{}", utc(end)).as_str(),
                format!("DTSTAMP:{stamp}").as_str(),
                "UID:q4-review-91d2@northwind.example",
                "SEQUENCE:1",
                "SUMMARY:Q4 planning review",
                "ORGANIZER;CN=Jordan Hale:mailto:jordan@northwind.example",
                "ATTENDEE;PARTSTAT=ACCEPTED;CN=Priya Shah:mailto:priya@northwind.example",
                "END:VEVENT",
                "END:VCALENDAR",
            ]
            .map(str::to_string)
            .to_vec()
        }
        _ => return None,
    };
    Some(lines.join("\r\n") + "\r\n")
}

/// An RGB picture drawn from rectangles and gradients.
struct Canvas {
    width: u32,
    height: u32,
    rgb: Vec<u8>,
}

impl Canvas {
    fn new(width: u32, height: u32, color: u32) -> Self {
        let mut canvas = Self {
            width,
            height,
            rgb: vec![0; width as usize * height as usize * 3],
        };
        canvas.rect(0, 0, width, height, color);
        canvas
    }

    fn put(&mut self, x: u32, y: u32, color: u32) {
        let i = (y as usize * self.width as usize + x as usize) * 3;
        self.rgb[i..i + 3].copy_from_slice(&color.to_be_bytes()[1..]);
    }

    /// Fills `x0..x1` × `y0..y1`, clipped to the canvas.
    fn rect(&mut self, x0: u32, y0: u32, x1: u32, y1: u32, color: u32) {
        for y in y0..y1.min(self.height) {
            for x in x0..x1.min(self.width) {
                self.put(x, y, color);
            }
        }
    }

    /// Fills `x0..x1` × `y0..y1` with a vertical blend from `top` to `bottom`.
    fn gradient(&mut self, (x0, y0, x1, y1): (u32, u32, u32, u32), top: u32, bottom: u32) {
        let span = y1.saturating_sub(y0).max(2) - 1;
        for y in y0..y1.min(self.height) {
            let t = (y - y0) as f32 / span as f32;
            let mix = |shift: u32| {
                let (a, b) = ((top >> shift) & 0xff, (bottom >> shift) & 0xff);
                ((a as f32 + (b as f32 - a as f32) * t).round() as u32) << shift
            };
            let color = mix(16) | mix(8) | mix(0);
            for x in x0..x1.min(self.width) {
                self.put(x, y, color);
            }
        }
    }

    /// The canvas as a PNG, its image data stored without compression.
    fn png(&self) -> Vec<u8> {
        let row = self.width as usize * 3;
        let mut raw = Vec::with_capacity((row + 1) * self.height as usize);
        for line in self.rgb.chunks(row.max(1)).take(self.height as usize) {
            raw.push(0); // no filter
            raw.extend_from_slice(line);
        }
        let mut zlib = vec![0x78, 0x01];
        let blocks = raw.len().div_ceil(STORED_BLOCK).max(1);
        for (i, block) in raw.chunks(STORED_BLOCK).enumerate() {
            zlib.push(u8::from(i + 1 == blocks));
            let len = block.len() as u16;
            zlib.extend_from_slice(&len.to_le_bytes());
            zlib.extend_from_slice(&(!len).to_le_bytes());
            zlib.extend_from_slice(block);
        }
        zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&self.width.to_be_bytes());
        ihdr.extend_from_slice(&self.height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit RGB
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        png_chunk(&mut out, b"IHDR", &ihdr);
        png_chunk(&mut out, b"IDAT", &zlib);
        png_chunk(&mut out, b"IEND", &[]);
        out
    }
}

/// The most a stored (uncompressed) deflate block holds.
const STORED_BLOCK: usize = 65_535;

/// The length of [`Canvas::png`] for a `width` × `height` canvas.
fn stored_png_len(width: u32, height: u32) -> usize {
    let raw = (width as usize * 3 + 1) * height as usize;
    let zlib = 2 + raw + 5 * raw.div_ceil(STORED_BLOCK).max(1) + 4;
    8 + (12 + 13) + (12 + zlib) + 12
}

fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (n, entry) in table.iter_mut().enumerate() {
        let mut c = n as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xedb8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
        *entry = c;
    }
    !bytes.iter().fold(!0u32, |c, &b| {
        table[((c ^ b as u32) & 0xff) as usize] ^ (c >> 8)
    })
}

fn adler32(bytes: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for chunk in bytes.chunks(5552) {
        for &byte in chunk {
            a += byte as u32;
            b += a;
        }
        a %= 65_521;
        b %= 65_521;
    }
    (b << 16) | a
}

/// A brick front with two rows of windows and a door, on a pavement.
fn draw_front_entrance(c: &mut Canvas) {
    c.gradient((0, 0, 640, 380), 0x8fbbe0, 0xe6edf1);
    c.rect(50, 58, 590, 76, 0x6b3a2e);
    c.rect(60, 76, 580, 380, 0xa0533f);
    for y in (88..380).step_by(12) {
        c.rect(60, y, 580, y + 1, 0x8a4535);
    }
    for row in 0..2 {
        for col in 0..4 {
            let (x, y) = (95 + col * 125, 104 + row * 110);
            c.rect(x, y, x + 70, y + 84, 0xebe6dc);
            c.gradient((x + 6, y + 6, x + 64, y + 78), 0x5a7890, 0x2e4253);
            c.rect(x + 33, y + 6, x + 37, y + 78, 0xebe6dc);
            c.rect(x + 6, y + 40, x + 64, y + 44, 0xebe6dc);
            c.rect(x - 4, y + 84, x + 74, y + 90, 0xd8d2c6);
        }
    }
    c.rect(246, 300, 394, 314, 0x22303a);
    c.rect(272, 314, 368, 380, 0xebe6dc);
    c.rect(280, 320, 360, 380, 0x3b2a20);
    c.rect(318, 320, 322, 380, 0x2a1d16);
    c.rect(348, 350, 352, 358, 0xd9b45a);
    c.rect(0, 380, 640, 426, 0xb9b6ae);
    c.rect(256, 380, 384, 390, 0x96938c);
    for x in (0..640).step_by(80) {
        c.rect(x, 380, x + 2, 426, 0xa3a098);
    }
    c.rect(0, 412, 640, 415, 0x85827b);
}

/// Cabinets around a window, a counter, and a tiled floor.
fn draw_kitchen(c: &mut Canvas) {
    c.rect(0, 0, 480, 520, 0xe8dcc6);
    c.rect(150, 70, 330, 250, 0xfbfaf7);
    c.gradient((160, 80, 320, 240), 0x9cc6e8, 0xdcebf4);
    c.rect(238, 80, 242, 240, 0xfbfaf7);
    for x0 in [20, 340] {
        c.rect(x0, 50, x0 + 120, 232, 0xf4f1ea);
        c.rect(x0 + 59, 50, x0 + 61, 232, 0xcfc8bb);
        c.rect(x0 + 48, 200, x0 + 52, 220, 0x8c8f93);
        c.rect(x0 + 68, 200, x0 + 72, 220, 0x8c8f93);
    }
    c.rect(0, 250, 480, 330, 0xf7f5f0);
    for y in (250..330).step_by(20) {
        c.rect(0, y, 480, y + 1, 0xd9d2c4);
    }
    for x in (0..480).step_by(30) {
        c.rect(x, 250, x + 1, 330, 0xd9d2c4);
    }
    c.rect(0, 330, 480, 348, 0x2f3437);
    c.rect(0, 348, 480, 520, 0x7a5a3f);
    for x in (0..480).step_by(96) {
        c.rect(x, 348, x + 3, 520, 0x5e4430);
        c.rect(x + 40, 366, x + 56, 370, 0xc9ccd0);
    }
    c.rect(0, 506, 480, 520, 0x3a2b1f);
    for ty in 0..3 {
        for tx in 0..12 {
            let color = if (tx + ty) % 2 == 0 {
                0xd8d3c8
            } else {
                0x9b968c
            };
            c.rect(tx * 40, 520 + ty * 40, tx * 40 + 40, 560 + ty * 40, color);
        }
    }
}

/// Four rooms on squared paper, with doors and windows.
fn draw_floor_plan(c: &mut Canvas) {
    c.rect(0, 0, 600, 600, 0xf3f1ea);
    for i in (0..600).step_by(20) {
        let color = if i % 100 == 0 { 0xc6d0dc } else { 0xdde3ea };
        c.rect(i, 0, i + 1, 600, color);
        c.rect(0, i, 600, i + 1, color);
    }
    c.rect(68, 68, 326, 326, 0xe3ecf4);
    c.rect(334, 68, 532, 246, 0xf6e7cf);
    c.rect(68, 334, 326, 532, 0xe2f0e6);
    c.rect(334, 254, 532, 532, 0xefe3f0);
    let wall = 0x23344a;
    c.rect(60, 60, 540, 68, wall);
    c.rect(60, 532, 400, 540, wall);
    c.rect(460, 532, 540, 540, wall);
    c.rect(60, 60, 68, 540, wall);
    c.rect(532, 60, 540, 540, wall);
    c.rect(326, 60, 334, 300, wall);
    c.rect(326, 360, 334, 540, wall);
    c.rect(60, 326, 150, 334, wall);
    c.rect(210, 326, 326, 334, wall);
    c.rect(334, 246, 420, 254, wall);
    c.rect(480, 246, 540, 254, wall);
    let glass = 0x8fb8de;
    c.rect(130, 61, 250, 67, glass);
    c.rect(380, 61, 490, 67, glass);
    c.rect(61, 400, 67, 480, glass);
    c.rect(533, 330, 539, 450, glass);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mail_written_in_the_sample_inbox_takes_new_ids() {
        let mut store = seed_store();
        let taken: std::collections::HashSet<String> = store
            .threads
            .iter()
            .flat_map(|t| {
                std::iter::once(t.id.clone()).chain(t.messages.iter().map(|m| m.id.clone()))
            })
            .collect();
        let thread = store
            .create_sent_thread("mail", "ann@x.org", "Hello", "First")
            .unwrap();
        let reply = store.append_reply("thr-1", "Sounds good").unwrap();
        let sent = store.threads.iter().find(|t| t.id == thread).unwrap();
        for id in [&thread, &sent.messages[0].id, &reply] {
            assert!(!taken.contains(id), "{id} is a sample's");
        }
        assert_ne!(sent.messages[0].id, reply);
        // With nothing numbered, mail starts at 1.
        let mut empty = MailStore::new(store.accounts.clone(), Vec::new());
        assert_eq!(
            empty
                .create_sent_thread("mail", "ann@x.org", "Hi", "Text")
                .as_deref(),
            Some("thr-1")
        );
    }

    #[test]
    fn a_sample_bccd_to_an_alias_is_answered_from_it() {
        let store = seed_store();
        let thread = store.threads.iter().find(|t| t.id == "thr-12").unwrap();
        let msg = &thread.messages[0];
        let own = store.self_emails("mail");
        assert!(
            msg.to
                .iter()
                .chain(&msg.cc)
                .all(|a| !own.iter().any(|o| o.eq_ignore_ascii_case(&a.email))),
            "To and Cc name none of the account's addresses"
        );
        let account = store.account_by_id("mail").unwrap();
        let mine: Vec<Identity> = std::iter::once(Identity::new(account.email.clone()))
            .chain(account.identities.iter().cloned())
            .collect();
        let picked = crate::identity::reply_identity(msg, &mine).map(|i| i.email.as_str());
        assert_eq!(picked, Some("support@northwind.example"));
    }

    #[test]
    fn sample_pictures_match_their_attachments() {
        let store = seed_store();
        let msg = store
            .threads
            .iter()
            .flat_map(|t| &t.messages)
            .find(|m| m.id == "msg-104")
            .unwrap();
        assert_eq!(msg.attachments.len(), 4);
        assert!(
            attachment_bytes("msg-104", 0).is_none(),
            "the PDF has no bytes"
        );
        for (part_index, att) in msg.attachments.iter().enumerate().skip(1) {
            let (mime, bytes) = attachment_bytes("msg-104", part_index).unwrap();
            assert_eq!(mime, att.mime_type);
            assert_eq!(bytes.len() as u64, att.size_bytes, "{}", att.filename);
            assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
            assert!(bytes.ends_with(&[0xae, 0x42, 0x60, 0x82]), "IEND's CRC");
        }
        assert!(attachment_bytes("msg-101", 0).is_none());
    }

    #[test]
    fn sample_invitations_read_as_calendar_parts() {
        use crate::invite::{self, Method, PartStat};
        let store = seed_store();
        let attached = |id: &str| {
            let msg = store
                .threads
                .iter()
                .flat_map(|t| &t.messages)
                .find(|m| m.id == id)
                .unwrap();
            let att = &msg.attachments[0];
            assert!(invite::is_calendar_attachment(
                &att.mime_type,
                &att.filename
            ));
            let (mime, bytes) = attachment_bytes(id, 0).unwrap();
            assert_eq!(mime, "text/calendar");
            assert_eq!(bytes.len() as u64, att.size_bytes);
            invite::parse(&bytes).unwrap()
        };

        let request = attached("msg-107");
        assert_eq!(request.method, Method::Request);
        let mine = ["jordan@outlook.example".to_string()];
        assert!(request.asks(&mine));
        assert_eq!(
            request.join_url().as_deref(),
            Some("https://meet.google.com/xvf-qpzr-kdm")
        );
        assert!(matches!(request.start, Some(invite::EventTime::At { .. })));
        let reply = invite::build_reply(&request, "jordan@outlook.example", PartStat::Accepted);
        assert_eq!(reply.unwrap().subject, "Accepted: Design review");

        let answer = attached("msg-113");
        assert_eq!(answer.method, Method::Reply);
        assert_eq!(
            answer
                .reply_line(&["jordan@northwind.example".to_string()])
                .as_deref(),
            Some("Priya Shah accepted")
        );
    }

    #[test]
    fn checksums_match_known_values() {
        assert_eq!(crc32(b"IEND"), 0xae42_6082);
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
        assert_eq!(adler32(b"Wikipedia"), 0x11e6_0398);
        assert_eq!(stored_png_len(1, 1), Canvas::new(1, 1, 0).png().len());
        assert_eq!(
            stored_png_len(300, 300),
            Canvas::new(300, 300, 0).png().len()
        );
    }
}
