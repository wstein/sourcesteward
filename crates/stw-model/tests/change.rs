use serde_json::Value;
use stw_model::{ChangeItem, Envelope, ShowChange};

#[test]
fn paper_answer_and_list_projection() {
    let source = include_str!("change.json");
    let expected: Value = serde_json::from_str(source).unwrap();
    let answer: Envelope<ShowChange> = serde_json::from_str(source).unwrap();
    assert_eq!(serde_json::to_value(answer).unwrap(), expected);
    let mut full = expected["data"]["change"].clone();
    let item: ChangeItem = serde_json::from_value(full.clone()).unwrap();
    for field in ["patch_sets", "history", "orphaned"] {
        full.as_object_mut().unwrap().remove(field).unwrap();
    }
    assert_eq!(serde_json::to_value(item).unwrap(), full);
}
