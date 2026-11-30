use super::*;

#[test]
fn parses_plain_quoted_and_commented_lines() {
    let text = "# comment\n\nA=1\nexport B = two \nC=\"three four\"\nD='x'\nE=\n";
    let m = parse(text).unwrap();
    assert_eq!(m["A"], "1");
    assert_eq!(m["B"], "two");
    assert_eq!(m["C"], "three four");
    assert_eq!(m["D"], "x");
    assert_eq!(m["E"], "");
}

#[test]
fn reports_line_numbers_not_content() {
    let err = parse("A=1\nthis is not valid secret-ish\n=x\nB=2\n").unwrap_err();
    assert_eq!(err, vec![2, 3]);
}

#[test]
fn value_may_contain_equal_signs() {
    let m = parse("A=b=c==\n").unwrap();
    assert_eq!(m["A"], "b=c==");
}
