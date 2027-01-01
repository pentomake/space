// Copyright 2018 The proptest developers
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

#[macro_use]
extern crate proptest_derive;
use proptest_derive::Arbitrary;

fn main() {}

#[derive(Debug, Arbitrary)]

#[proptest(params = "u8")]
#[proptest(skip)]
struct T0;

#[derive(Debug, Arbitrary)]
#[proptest(no_params)]
struct T1;

#[derive(Debug, Arbitrary)]
#[proptest(params = "u8")]
struct T2 {}

#[derive(Debug, Arbitrary)]
#[proptest(no_params)]
struct T3 {}

#[derive(Debug, Arbitrary)]
#[proptest(params = "u8")]
struct T4();

#[derive(Debug, Arbitrary)]
#[proptest(no_params)]
struct T5();

#[derive(Debug, Arbitrary)]
#[proptest(filter(foo))]
struct T6;

#[derive(Debug, Arbitrary)]
#[proptest(filter(foo))]
struct T7();

#[derive(Debug, Arbitrary)]
#[proptest(filter(foo))]
struct T8 {}
