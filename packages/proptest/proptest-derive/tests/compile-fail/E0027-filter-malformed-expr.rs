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
enum T0 {
    V1 {
        #[proptest(filter = "random garbage")]
        field: u8,
    }
}

#[derive(Debug, Arbitrary)]
enum T1 {
    V1(
        #[proptest(filter = "random garbage")]
        u8,
    ),
}

#[derive(Debug, Arbitrary)]
struct T2 {
    #[proptest(filter = "random garbage")]
    field: String,
}

#[derive(Debug, Arbitrary)]
struct T3(
    #[proptest(filter = "random garbage")]
    String
);

#[derive(Debug, Arbitrary)]
enum T4 {
    V1 {
        #[proptest(filter("random garbage"))]
        field: u8,
    }
}

#[derive(Debug, Arbitrary)]
enum T5 {
    V1(
        #[proptest(filter("random garbage"))]
        u8,
    ),
}

#[derive(Debug, Arbitrary)]
struct T6 {
    #[proptest(filter("random garbage"))]
    field: String,
}

#[derive(Debug, Arbitrary)]
struct T7(
    #[proptest(filter("random garbage"))]
    String
);

#[derive(Debug, Arbitrary)]
enum T8 {
    #[proptest(filter = "random garbage")]
    V1 {
        field: u8,
    }
}

#[derive(Debug, Arbitrary)]
enum T9 {
    #[proptest(filter = "random garbage")]
    V1(
        u8,
    ),
}

#[derive(Debug, Arbitrary)]
#[proptest(filter = "random garbage")]
struct T10 {
    field: String,
}

#[derive(Debug, Arbitrary)]
#[proptest(filter = "random garbage")]
struct T11(
    String
);

#[derive(Debug, Arbitrary)]
enum T12 {
    #[proptest(filter("random garbage"))]
    V1 {
        field: u8,
    }
}

#[derive(Debug, Arbitrary)]
enum T13 {
    #[proptest(filter("random garbage"))]
    V1(
        u8,
    ),
}

#[derive(Debug, Arbitrary)]
#[proptest(filter("random garbage"))]
struct T14 {
    field: String,
}

#[derive(Debug, Arbitrary)]
#[proptest(filter("random garbage"))]
struct T15(
    String
);

#[derive(Debug, Arbitrary)]
#[proptest(filter = "random garbage")]
enum T16 {
    V1 {
        field: u8,
    }
}

#[derive(Debug, Arbitrary)]
#[proptest(filter = "random garbage")]
enum T17 {
    V1(
        u8,
    ),
}

#[derive(Debug, Arbitrary)]
#[proptest(filter("random garbage"))]
enum T18 {
    V1 {
        field: u8,
    }
}

#[derive(Debug, Arbitrary)]
#[proptest(filter("random garbage"))]
enum T19 {
    V1(
        u8,
    ),
}
