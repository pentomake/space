// Copyright 2018 The proptest developers
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

extern crate proptest_derive;
use proptest_derive::Arbitrary;

fn main() {}

#[derive(Debug, Arbitrary)]

#[proptest(no_params)]
#[proptest(weight = 1)]
struct A {}

#[derive(Debug, Arbitrary)]
#[proptest(weight = 2)]
struct B;

#[derive(Debug, Arbitrary)]
#[proptest(weight = 3)]
struct C();

#[derive(Debug, Arbitrary)]
#[proptest(weight = 3)]
struct D { field: String }

#[derive(Debug, Arbitrary)]
#[proptest(weight = 3)]
struct E(Vec<u8>);

#[derive(Debug, Arbitrary)]
#[proptest(weight = 3)]
enum F { V1, V2, }

#[derive(Debug, Arbitrary)]
struct G(
    #[proptest(weight = 3)]
    Vec<u8>
);

#[derive(Debug, Arbitrary)]
struct H {
    #[proptest(weight = 3)]
    field: Vec<u8>
}

#[derive(Debug, Arbitrary)]
enum I {
    V0 {
        #[proptest(weight = 3)]
        field: Vec<u8>
    }
}

#[derive(Debug, Arbitrary)]
enum J {
    V0(#[proptest(weight = 3)] Vec<u8>)
}
