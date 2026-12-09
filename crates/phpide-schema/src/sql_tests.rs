//! Comparison of expressions and types by their meaning, not their form.

use super::*;

#[test]
fn expressions_the_servers_rewrite_compare_equal() {
    assert!(same_expression("'new'", "'new'::character varying"));
    assert!(same_expression("total >= 0", "(total >= (0)::numeric)"));
    assert!(same_expression("status <> ''", "(`status` <> _utf8mb4'')"));
    assert!(same_expression(
        "status <> ''",
        "((status)::text <> ''::text)"
    ));
    assert!(same_expression("lower(email)", "LOWER( \"email\" )"));
    assert!(
        !same_expression("'A'", "'a'"),
        "string literals keep their case"
    );
    assert!(
        !same_expression("f(0)", "f0"),
        "a call keeps its parentheses"
    );
    assert!(!same_expression("(a + b) * c", "a + b * c"));
}

#[test]
fn types_compare_by_meaning() {
    assert!(same_type("int(11)", "integer"));
    assert!(same_type("character varying(80)", "VARCHAR(80)"));
    assert!(same_type("decimal(10, 2)", "numeric(10,2)"));
    assert!(same_type("timestamp without time zone", "timestamp"));
    assert!(!same_type("tinyint(1)", "tinyint"));
    assert!(!same_type("varchar(80)", "varchar(81)"));
    assert_eq!(drop_display_width("int(10) unsigned"), "int unsigned");
}

#[test]
fn keywords_are_found_outside_quotes_and_parentheses() {
    assert_eq!(find_top_level("a = 'WHERE' WHERE b", "WHERE"), Some(12));
    assert_eq!(find_top_level("(x WHERE y)", "WHERE"), None);
    assert_eq!(parenthesized("(a) + (b)"), "((a) + (b))");
    assert_eq!(strip_outer_parens("((a))"), "(a)");
}
