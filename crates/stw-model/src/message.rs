//! Agent correspondence in this clone. Read marks remain facts of the message.
use super::*;

record!(Message {
    repo: Repo,
    id: MessageId,
    from: String,
    to: String,
    at: Time,
    text: String,
    change: Option<ChangeId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    task: Option<String>,
    reply_to: Option<MessageId>,
    read_by: Vec<String>
});
record!(MessageWrite {
    repo: Repo,
    dry_run: bool,
    changes: Vec<WrittenChange>,
    messages: Vec<Message>
});
record!(MessageWrites { items: Vec<MessageWrite> });

record!(Wake {
    repo: Repo, dry_run: bool, changes: Vec<WrittenChange>, recipient: String,
    action: String, unread: u64, first: u64, again: u64
});
record!(Wakes {items: Vec<Wake>});
