fn return_value(x: i32, y: i32) -> TestCaseResult {
    prop_assert!(x == y)
}
