use super::*;
use crate::remote::{self, codec::MAX_FRAME_BYTES};
use serde_json::json;

fn offer() -> Offer {
    Offer {
        totals: Totals {
            entries: 2,
            bytes: 1,
        },
        omitted: Omissions {
            secrets: 1,
            regenerable: 2,
            links: 3,
        },
        archive_bytes: 3,
        sha256: crate::sha256_hex(b"zip"),
    }
}

fn request(command: Command) -> Request {
    Request {
        id: "transfer-1".into(),
        command,
    }
}

fn part(offset: u64, bytes: &[u8]) -> Request {
    request(Command::Part {
        offset,
        data_base64: STANDARD.encode(bytes),
        sha256: crate::sha256_hex(bytes),
    })
}

#[test]
fn a_replacement_link_has_to_negotiate_again() {
    let current = remote::next_id();
    let (mut handle, _queue) = remote::link::channel();
    handle.attachment_manifest = advertised(&json!({"attachmentManifestV1":true}));
    remote::state().links.insert(current, handle);
    assert!(Request::begin(current, "transfer-1".into(), offer(), false).is_ok());
    assert!(Request::begin(current, "transfer-1".into(), offer(), true).is_ok());
    remote::test_link_end(current);
    assert_eq!(require_contract(current), Err(Refusal::Disconnected));

    let older = remote::next_id();
    let (legacy, _queue) = remote::link::channel();
    remote::state().links.insert(older, legacy);
    let error = Request::begin(older, "transfer-1".into(), offer(), true).unwrap_err();
    remote::test_link_end(older);
    assert_eq!(error, Refusal::UpdateRequired);
    assert!(error.update_notice().unwrap().contains("Update Momo"));
    assert!(!advertised(&json!({"attachmentManifestV1":1})));
    assert_eq!(Refusal::from_peer_code("unsupported"), error);
    assert!(
        Refusal::from_peer_code("remote_offline")
            .update_notice()
            .is_none()
    );
}

#[test]
fn one_budget_for_every_root_and_empty_directory() {
    let mut totals = Totals::default();
    let empty = Entry::Directory {
        path: "한글/빈 폴더".into(),
    };
    let file = |bytes| Entry::File {
        path: "other/file".into(),
        bytes,
        sha256: crate::sha256_hex(b""),
    };
    totals.add(&empty).unwrap();
    totals.add(&file(0)).unwrap();
    totals.add(&file(MAX_BYTES - 1)).unwrap();
    totals.add(&file(1)).unwrap();
    assert_eq!(
        totals,
        Totals {
            entries: 4,
            bytes: 10_737_418_240
        }
    );
    let over = Totals {
        entries: 5,
        bytes: MAX_BYTES + 1,
    };
    assert_eq!(
        totals.add(&file(1)),
        Err(Refusal::LimitExceeded { totals: over })
    );
    assert!(totals.add(&file(u64::MAX)).is_err());
    totals.entries = 99_999;
    totals.add(&empty).unwrap();
    assert_eq!(totals.entries, MAX_ENTRIES);
    assert!(matches!(
        totals.add(&empty),
        Err(Refusal::LimitExceeded { .. })
    ));
    assert!(Totals::default().check().is_err());
    for path in ["../outside", "/abs", "C:/folder", "a//b", "a\\b"] {
        let entry = Entry::Directory { path: path.into() };
        assert_eq!(Totals::default().add(&entry), Err(Refusal::UnsafePath));
    }
}

#[test]
fn strict_requests_keep_omissions_without_exposing_a_secret_override() {
    let offer = offer();
    let mut wire = json!({"id":"transfer-1","command":{"op":"begin","offer":{
        "totals":{"entries":2,"bytes":1},"omitted":{"secrets":1,"regenerable":2,"links":3},
        "archiveBytes":3,"sha256":offer.sha256
    }}});
    let begin = request(Command::Begin {
        offer: offer.clone(),
    });
    assert_eq!(serde_json::to_value(&begin).unwrap(), wire);
    assert_eq!(
        serde_json::from_value::<Request>(wire.clone()).unwrap(),
        begin
    );
    wire["command"]["offer"]["includeSecrets"] = json!(true);
    assert!(serde_json::from_value::<Request>(wire).is_err());
    for command in [Command::Resume { offer }, Command::Cancel, Command::Finish] {
        let sent = request(command);
        let parsed: Request = serde_json::from_value(json!(sent)).unwrap();
        parsed.validate().unwrap();
        assert_eq!(parsed, sent);
    }
    let mut bad = request(Command::Cancel);
    bad.id = "../transfer-1".into();
    assert!(bad.validate().is_err());
}

#[test]
fn only_valid_parts_can_advance_the_durable_offset() {
    let offer = offer();
    let sent = part(1, b"ip");
    assert_eq!(sent.part_bytes(&offer, 1).unwrap(), b"ip");
    assert_eq!(
        sent.part_bytes(&offer, 0),
        Err(Refusal::OutOfOrder { expected: 0 })
    );
    assert!(part(2, b"ip").part_bytes(&offer, 2).is_err());
    assert!(part(0, b"").part_bytes(&offer, 0).is_err());
    let mut wire = json!(sent);
    wire["command"]["dataBase64"] = json!(STANDARD.encode(b"ix"));
    let corrupt: Request = serde_json::from_value(wire).unwrap();
    assert_eq!(corrupt.part_bytes(&offer, 1), Err(Refusal::Integrity));
    assert!(part(u64::MAX, b"x").part_bytes(&offer, u64::MAX).is_err());
}

#[test]
fn full_part_fits_even_before_link_compression_and_base64_padding_cannot_hide_extra_bytes() {
    let mut offer = offer();
    offer.archive_bytes = PART_BYTES + 1;
    let data = vec![0; offer.archive_bytes as usize];
    let full = part(0, &data[..PART_BYTES as usize]);
    assert!(serde_json::to_vec(&full).unwrap().len() < MAX_FRAME_BYTES);
    assert_eq!(full.part_bytes(&offer, 0).unwrap().len() as u64, PART_BYTES);
    assert_eq!(
        part(0, &data).part_bytes(&offer, 0),
        Err(Refusal::Integrity)
    );
}

#[test]
fn resume_and_lost_final_reply_never_accept_a_different_archive() {
    let mut offer = offer();
    assert_eq!(offer.required_bytes(), Ok(4));
    assert_eq!(
        Reply::Ready { received: 2 }.resume_offset(&offer),
        Ok(Some(2))
    );
    assert_eq!(
        Reply::Ready { received: 4 }.resume_offset(&offer),
        Err(Refusal::Integrity)
    );
    assert_eq!(
        Reply::Cancelled.resume_offset(&offer),
        Err(Refusal::Cancelled)
    );
    let rejected = Reply::Refused {
        error: Refusal::RestartRequired,
    };
    assert_eq!(
        rejected.resume_offset(&offer),
        Err(Refusal::RestartRequired)
    );
    let complete = Reply::Complete {
        sha256: offer.sha256.clone(),
        omitted: offer.omitted,
    };
    assert_eq!(complete.resume_offset(&offer), Ok(None));
    offer.verify_archive(3, &offer.sha256).unwrap();
    offer.verify_output(offer.totals).unwrap();
    assert!(offer.verify_archive(2, &offer.sha256).is_err());
    assert!(offer.verify_archive(3, &crate::sha256_hex(b"bad")).is_err());
    assert!(offer.verify_output(Totals::default()).is_err());
    offer.omitted.secrets = 0;
    assert_eq!(complete.resume_offset(&offer), Err(Refusal::Integrity));
    offer.archive_bytes = u64::MAX;
    assert!(offer.required_bytes().is_err());
}
