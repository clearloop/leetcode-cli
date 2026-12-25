use leetcode_cli::cache::models::Question;

#[test]
fn exponents_of_any_length_render() {
    let question = Question {
        content: "10<sup>300</sup> x<sub>1024</sub> y<sup></sup>".into(),
        ..Default::default()
    };
    assert_eq!(question.desc(), "10³⁰⁰ x₁₀₂₄ y");
}
