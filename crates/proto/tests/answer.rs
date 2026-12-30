use askt_proto::{
    Answer, EvidenceKind, EvidenceState, PROTOCOL_VERSION, SourceKind, Status, WrittenBy,
};
use serde_json::{Value, json};

/// docs/05-기술-설계.md의 「AI가 받는 답의 모양」 예시를 문서에서 직접 읽음
fn design_example() -> Value {
    let doc = include_str!("../../../docs/05-기술-설계.md");
    let after = doc
        .split("AI가 받는 답의 모양")
        .nth(1)
        .expect("절이 있어야 함");
    let block = after.split("```json").nth(1).expect("json 블록");
    let block = block.split("```").next().unwrap();
    // 예시의 status는 가능한 값을 `|`로 늘어놓음
    let block = block
        .replace("confirmed | changed | record_only | unknown", "confirmed")
        .replace("session_copy | shared_record | wiki", "session_copy");
    serde_json::from_str(&block).expect("예시가 JSON이어야 함")
}

#[test]
fn reads_the_design_example() {
    let a: Answer = serde_json::from_value(design_example()).unwrap();
    assert_eq!(a.v, 1, "판 번호가 없는 글은 1판");
    assert_eq!(a.status, Status::Confirmed);
    assert_eq!(a.checked_at.reference, "origin/main");
    assert_eq!(a.source.kind, SourceKind::SessionCopy);
    assert_eq!(a.source.written_by, WrittenBy::Ai);
    assert!(!a.source.owner_reviewed);
    assert_eq!(a.claims[0].evidence, ["e1"]);
    let e = &a.evidence[0];
    assert_eq!(e.kind, EvidenceKind::Code);
    assert_eq!(e.lines, Some([41, 41]));
    assert_eq!(e.state, EvidenceState::Same);
    assert!(e.moved_to.is_none() && e.changed_by.is_empty());
    assert!(a.left_question.is_none());
    assert!(!a.needs_newer_client());
}

#[test]
fn writes_back_the_design_example_unchanged_except_version() {
    let mut expected = design_example();
    let a: Answer = serde_json::from_value(expected.clone()).unwrap();
    expected["v"] = json!(PROTOCOL_VERSION);
    assert_eq!(serde_json::to_value(&a).unwrap(), expected);
}

#[test]
fn keeps_unknown_fields_at_every_level() {
    let mut doc = design_example();
    doc["later"] = json!({"x": 1});
    doc["checked_at"]["later"] = json!(1);
    doc["source"]["later"] = json!(2);
    doc["claims"][0]["later"] = json!(3);
    doc["evidence"][0]["later"] = json!(4);
    doc["evidence"][0]["moved_to"] = json!({"path": "a.ts", "lines": [1, 2], "later": 5});
    let a: Answer = serde_json::from_value(doc.clone()).unwrap();
    doc["v"] = json!(PROTOCOL_VERSION);
    assert_eq!(serde_json::to_value(&a).unwrap(), doc);
}

#[test]
fn unknown_values_survive_and_never_read_as_confirmed() {
    let mut doc = design_example();
    doc["status"] = json!("certified");
    doc["claims"][0]["status"] = json!("certified");
    doc["source"]["kind"] = json!("telepathy");
    doc["evidence"][0]["state"] = json!("probably_same");
    let a: Answer = serde_json::from_value(doc.clone()).unwrap();
    assert_eq!(a.status, Status::Unrecognized("certified".into()));
    assert_ne!(a.status, Status::Confirmed);
    assert_eq!(
        Status::lowest([&Status::Confirmed, &a.status]),
        Status::Unknown
    );
    assert!(a.needs_newer_client());
    doc["v"] = json!(PROTOCOL_VERSION);
    assert_eq!(
        serde_json::to_value(&a).unwrap(),
        doc,
        "받은 값 그대로 넘김"
    );
}

#[test]
fn a_newer_version_asks_for_a_newer_client() {
    let mut doc = design_example();
    doc["v"] = json!(PROTOCOL_VERSION + 1);
    let a: Answer = serde_json::from_value(doc).unwrap();
    assert!(a.needs_newer_client());
}

#[test]
fn an_answer_takes_the_lowest_status() {
    use Status::{Changed, Confirmed, RecordOnly, Unknown};
    let order = [Confirmed, Changed, RecordOnly, Unknown];
    for (i, high) in order.iter().enumerate() {
        for low in &order[i..] {
            assert_eq!(Status::lowest([high, low]), *low, "{high:?} {low:?}");
            assert_eq!(Status::lowest([low, high]), *low, "{low:?} {high:?}");
        }
    }
    assert_eq!(Status::lowest([]), Unknown, "문장이 없으면 모름");
}

#[test]
fn a_missing_required_field_is_an_error() {
    for key in [
        "id",
        "status",
        "checked_at",
        "source",
        "claims",
        "evidence",
        "notice",
    ] {
        let mut doc = design_example();
        doc.as_object_mut().unwrap().remove(key);
        assert!(serde_json::from_value::<Answer>(doc).is_err(), "{key}");
    }
}
