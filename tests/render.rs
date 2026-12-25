use leetcode_cli::cache::models::{Question, VerifyResult};

#[test]
fn exponents_of_any_length_render() {
    let question = Question {
        content: "10<sup>300</sup> x<sub>1024</sub> y<sup></sup>".into(),
        ..Default::default()
    };
    assert_eq!(question.desc(), "10³⁰⁰ x₁₀₂₄ y");
}

#[test]
fn a_failed_submission_names_the_case_it_stopped_at() {
    // memory limit, output limit, time limit, runtime error
    for status_code in [12, 13, 14, 15] {
        let mut result: VerifyResult = serde_json::from_value(serde_json::json!({
            "state": "SUCCESS",
            "status_code": status_code,
            "last_testcase": "[1,2]\n3"
        }))
        .unwrap();
        result.data_input = "sample".into();

        let shown = result.to_string();
        assert!(shown.contains("[1,2]↩ 3"), "{status_code}: {shown}");
        assert!(!shown.contains("sample"), "{status_code}: {shown}");
    }
}
