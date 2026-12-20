#[test]
fn oracle_multi_digit() {
    use duration::parse_duration;
    assert_eq!(parse_duration("10m"), Ok(600));
    assert_eq!(parse_duration("1h30m"), Ok(5400));
    assert_eq!(parse_duration("100s"), Ok(100));
    assert_eq!(parse_duration("2h5s"), Ok(7205));
    assert_eq!(parse_duration(" 45s "), Ok(45));
}
