//! The test harness hands children a clean claim identity, whatever the calling shell exports.
use crate::common::Fx;

#[test]
fn children_of_a_fixture_do_not_see_the_ambient_agent_and_model() {
    let _fx = Fx::new();
    for name in ["STW_AGENT", "STW_MODEL"] {
        let out = std::process::Command::new("sh")
            .args(["-c", &format!("printf %s \"${{{name}-unset}}\"")])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "unset", "{name} leaked");
    }
}
