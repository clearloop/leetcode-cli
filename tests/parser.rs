use leetcode_cli::cache::parser;
use serde_json::json;

#[test]
fn a_problem_without_submissions_has_a_finite_percentage() {
    let mut problems = vec![];
    let list = json!({
        "category_slug": "algorithms",
        "stat_status_pairs": [{
            "stat": {
                "question_id": 1,
                "frontend_question_id": 1,
                "question__title": "Two Sum",
                "question__title_slug": "two-sum",
                "total_acs": 0,
                "total_submitted": 0
            },
            "status": null,
            "difficulty": { "level": 1 },
            "paid_only": false,
            "is_favor": false
        }]
    });

    parser::problem(&mut problems, list).unwrap();
    assert_eq!(problems[0].percent, 0.0);
}
