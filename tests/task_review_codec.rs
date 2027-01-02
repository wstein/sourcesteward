#[path = "common/isolate.rs"]
mod isolate;

use stw::task_storage::{Actor, Document, Entry, Id, Oid, ReviewEvent, ReviewPayload, RevisionRef};

fn start() -> ReviewEvent {
    ReviewEvent {
        id: Id([6; 13]),
        session: Id([6; 13]),
        repository: Id([2; 13]),
        task: Id([1; 13]),
        occurrence: Id([3; 13]),
        revision: RevisionRef {
            task: Id([1; 13]),
            digest: [4; 32],
        },
        actor: Actor::Declared("R".into()),
        recorded_at: 42,
        number: 1,
        payload: ReviewPayload::Start {
            head: Oid::Sha1([5; 20]),
            checkout: None,
            delta: None,
        },
    }
}

#[test]
fn start_has_an_independent_profile_one_vector() {
    let event = Entry::ReviewEvent(start());
    let bytes = event.bytes().unwrap();
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        hex,
        concat!(
            "ad000101140201034d06060606060606060606060606044d06060606060606060606060606",
            "054d02020202020202020202020202064d01010101010101010101010101074d0303030303",
            "030303030303030308a3004d01010101010101010101010101010202582004040404040404",
            "0404040404040404040404040404040404040404040404040409a200010161520a182a",
            "0ba2000101a20001015405050505050505050505050505050505050505050c01",
        )
    );
    assert_eq!(Document::read(&bytes).unwrap(), Document::Known(event));
}

#[test]
fn start_rejects_mismatched_subject_session_and_unknown_actor() {
    let mut event = start();
    event.revision.task = Id([9; 13]);
    assert!(Entry::ReviewEvent(event).bytes().is_err());
    let mut event = start();
    event.session = Id([9; 13]);
    assert!(Entry::ReviewEvent(event).bytes().is_err());
    let mut event = start();
    event.actor = Actor::Unknown;
    assert!(Entry::ReviewEvent(event).bytes().is_err());
}

#[test]
fn review_event_rejects_duplicate_and_unordered_keys() {
    let mut bytes = Entry::ReviewEvent(start()).bytes().unwrap();
    bytes[0] += 1;
    bytes.extend([0, 1]);
    assert!(Document::read(&bytes).is_err());
}

#[test]
fn finding_has_an_independent_profile_one_vector() {
    let mut event = start();
    event.id = Id([7; 13]);
    event.payload = ReviewPayload::Finding {
        classification: 2,
        text: "check".into(),
        file: Some("README.md".into()),
        line: Some(1),
    };
    let entry = Entry::ReviewEvent(event);
    let bytes = entry.bytes().unwrap();
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        hex,
        concat!(
            "ad000101140201034d07070707070707070707070707044d06060606060606060606060606",
            "054d02020202020202020202020202064d01010101010101010101010101074d0303030303",
            "030303030303030308a3004d01010101010101010101010101010202582004040404040404",
            "0404040404040404040404040404040404040404040404040409a200010161520a182a",
            "0ba5000201020265636865636b0369524541444d452e6d6404010c01"
        )
    );
    assert_eq!(Document::read(&bytes).unwrap(), Document::Known(entry));
}

#[test]
fn reply_has_an_independent_profile_one_vector() {
    let mut event = start();
    event.id = Id([8; 13]);
    event.payload = ReviewPayload::Reply {
        finding: Id([7; 13]),
        text: "noted".into(),
    };
    let entry = Entry::ReviewEvent(event);
    let bytes = entry.bytes().unwrap();
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        hex,
        concat!(
            "ad000101140201034d08080808080808080808080808044d06060606060606060606060606",
            "054d02020202020202020202020202064d01010101010101010101010101074d0303030303",
            "030303030303030308a3004d01010101010101010101010101010202582004040404040404",
            "0404040404040404040404040404040404040404040404040409a200010161520a182a",
            "0ba30003014d0707070707070707070707070702656e6f7465640c01"
        )
    );
    assert_eq!(Document::read(&bytes).unwrap(), Document::Known(entry));
}

#[test]
fn withdrawal_has_an_independent_profile_one_vector() {
    let mut event = start();
    event.id = Id([8; 13]);
    event.payload = ReviewPayload::WithdrawFinding {
        finding: Id([7; 13]),
        reason: "noted".into(),
    };
    let entry = Entry::ReviewEvent(event);
    let bytes = entry.bytes().unwrap();
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        hex,
        concat!(
            "ad000101140201034d08080808080808080808080808044d06060606060606060606060606",
            "054d02020202020202020202020202064d01010101010101010101010101074d0303030303",
            "030303030303030308a3004d01010101010101010101010101010202582004040404040404",
            "0404040404040404040404040404040404040404040404040409a200010161520a182a",
            "0ba30004014d0707070707070707070707070702656e6f7465640c01"
        )
    );
    assert_eq!(Document::read(&bytes).unwrap(), Document::Known(entry));
}

#[test]
fn vote_has_an_independent_profile_one_vector() {
    let mut event = start();
    event.id = Id([8; 13]);
    event.payload = ReviewPayload::Vote {
        value: -1,
        reason: "noted".into(),
        independent: Some(false),
        foreign_origins: Vec::new(),
    };
    let entry = Entry::ReviewEvent(event);
    let bytes = entry.bytes().unwrap();
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        hex,
        concat!(
            "ad000101140201034d08080808080808080808080808044d06060606060606060606060606",
            "054d02020202020202020202020202064d01010101010101010101010101074d0303030303",
            "030303030303030308a3004d01010101010101010101010101010202582004040404040404",
            "0404040404040404040404040404040404040404040404040409a200010161520a182a",
            "0ba40005012002656e6f74656403f40c01"
        )
    );
    assert_eq!(Document::read(&bytes).unwrap(), Document::Known(entry));
}

#[test]
fn vote_withdrawal_has_an_independent_profile_one_vector() {
    let mut event = start();
    event.id = Id([8; 13]);
    event.payload = ReviewPayload::WithdrawVote {
        vote: Id([7; 13]),
        reason: "noted".into(),
    };
    let entry = Entry::ReviewEvent(event);
    let bytes = entry.bytes().unwrap();
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        hex,
        concat!(
            "ad000101140201034d08080808080808080808080808044d06060606060606060606060606",
            "054d02020202020202020202020202064d01010101010101010101010101074d0303030303",
            "030303030303030308a3004d01010101010101010101010101010202582004040404040404",
            "0404040404040404040404040404040404040404040404040409a200010161520a182a",
            "0ba30006014d0707070707070707070707070702656e6f7465640c01"
        )
    );
    assert_eq!(Document::read(&bytes).unwrap(), Document::Known(entry));
}
fn review_transition_vector(payload: &str) -> Vec<u8> {
    let prefix = concat!(
        "ad000101140201034d08080808080808080808080808044d06060606060606060606060606",
        "054d02020202020202020202020202064d01010101010101010101010101074d0303030303",
        "030303030303030308a3004d01010101010101010101010101010202582004040404040404",
        "0404040404040404040404040404040404040404040404040409a200010161520a182a0b"
    );
    let hex = format!("{prefix}{payload}0c01");
    hex.as_bytes()
        .chunks_exact(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

#[test]
fn address_has_an_independent_profile_one_vector() {
    let bytes = review_transition_vector(concat!(
        "a40007014d07070707070707070707070707024d01010101010101010101010101",
        "03a2000101540909090909090909090909090909090909090909"
    ));
    let Document::Known(entry) = Document::read(&bytes).unwrap() else {
        panic!("expected known address")
    };
    assert!(
        matches!(&entry, Entry::ReviewEvent(event) if event.payload == ReviewPayload::Address {
        finding: Id([7; 13]), fix_task: Id([1; 13]), record: Oid::Sha1([9; 20]), state: None,
        })
    );
    assert_eq!(entry.bytes().unwrap(), bytes);
}

#[test]
fn confirmation_has_an_independent_profile_one_vector() {
    let bytes = review_transition_vector(concat!(
        "a40008014d07070707070707070707070707024d08080808080808080808080808",
        "03a2000101540909090909090909090909090909090909090909"
    ));
    let Document::Known(entry) = Document::read(&bytes).unwrap() else {
        panic!("expected known confirmation")
    };
    assert!(
        matches!(&entry, Entry::ReviewEvent(event) if event.payload == ReviewPayload::Confirmation {
            finding: Id([7; 13]), address: Id([8; 13]), record: Oid::Sha1([9; 20]),
        foreign_origins: Vec::new(), reason: None,
        })
    );
    assert_eq!(entry.bytes().unwrap(), bytes);
    let mut extended = entry.clone();
    let Entry::ReviewEvent(event) = &mut extended else {
        unreachable!()
    };
    let ReviewPayload::Confirmation {
        foreign_origins,
        reason,
        ..
    } = &mut event.payload
    else {
        unreachable!()
    };
    foreign_origins.push(Oid::Sha1([10; 20]));
    *reason = Some("Checked source and fix".into());
    let encoded = extended.bytes().unwrap();
    let Document::Known(decoded) = Document::read(&encoded).unwrap() else {
        panic!("expected known extended confirmation")
    };
    assert_eq!(decoded, extended);
    for bad in [
        None,
        Some(String::new()),
        Some(" ".into()),
        Some("x".repeat(2001)),
    ] {
        let mut invalid = extended.clone();
        let Entry::ReviewEvent(event) = &mut invalid else {
            unreachable!()
        };
        let ReviewPayload::Confirmation { reason, .. } = &mut event.payload else {
            unreachable!()
        };
        *reason = bad;
        assert!(invalid.bytes().is_err());
    }
    let Entry::ReviewEvent(event) = &mut extended else {
        unreachable!()
    };
    let ReviewPayload::Confirmation {
        foreign_origins, ..
    } = &mut event.payload
    else {
        unreachable!()
    };
    foreign_origins.push(Oid::Sha1([10; 20]));
    assert!(extended.bytes().is_err());
}

#[test]
fn address_can_name_a_pinned_state_in_profile_one() {
    let bytes = review_transition_vector(concat!(
        "a50007014d07070707070707070707070707024d01010101010101010101010101",
        "03a2000101540909090909090909090909090909090909090909",
        "04a2000101540a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a"
    ));
    let Document::Known(entry) = Document::read(&bytes).unwrap() else {
        panic!("expected known address")
    };
    assert!(
        matches!(&entry, Entry::ReviewEvent(event) if event.payload == ReviewPayload::Address {
            finding: Id([7; 13]), fix_task: Id([1; 13]), record: Oid::Sha1([9; 20]), state: Some(Oid::Sha1([10; 20])),
        })
    );
    assert_eq!(entry.bytes().unwrap(), bytes);
}

#[test]
fn foreign_origin_vote_extends_the_payload_and_round_trips() {
    let mut event = start();
    event.id = Id([8; 13]);
    event.payload = ReviewPayload::Vote {
        value: 2,
        reason: "upstream inspected".into(),
        independent: None,
        foreign_origins: vec![Oid::Sha1([9; 20]), Oid::Sha256([10; 32])],
    };
    let entry = Entry::ReviewEvent(event);
    let bytes = entry.bytes().unwrap();
    assert_eq!(Document::read(&bytes).unwrap(), Document::Known(entry));
    // Payload key 4 is an array of typed OIDs, not a string or Boolean waiver.
    let suffix: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    assert!(
        suffix.contains("0482a2000101540909090909090909090909090909090909090909a200020158200a0a"),
        "{suffix}"
    );
}

#[test]
fn foreign_origin_vote_rejects_nonpositive_or_duplicate_declarations() {
    for value in [-2, -1, 0, 1, 2] {
        let mut event = start();
        event.payload = ReviewPayload::Vote {
            value,
            reason: "checked".into(),
            independent: None,
            foreign_origins: vec![Oid::Sha1([9; 20])],
        };
        assert_eq!(Entry::ReviewEvent(event.clone()).bytes().is_ok(), value > 0);
        if let ReviewPayload::Vote {
            foreign_origins, ..
        } = &mut event.payload
        {
            foreign_origins.push(Oid::Sha1([9; 20]));
        }
        assert!(Entry::ReviewEvent(event).bytes().is_err());
    }
}
