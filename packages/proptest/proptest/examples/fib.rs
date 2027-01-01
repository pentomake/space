//-
// Copyright 2018 Jason Lingle
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

// This #[cfg] is only here so that CI can test building proptest with the
// timeout feature disabled. You do not need it in your code.
#[cfg(feature = "timeout")]
mod fib {
    use proptest::prelude::*;

    fn fib(n: u64) -> u64 {
        if n <= 1 {
            n
        } else {
            fib(n - 1) + fib(n - 2)
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig {

            fork: true,
            timeout: 1000,
            .. ProptestConfig::default()
        })]

        fn test_fib(n in prop::num::u64::ANY) {

            assert!(fib(n) >= n);
        }
    }

    pub fn do_test_fib() {
        test_fib();
    }
}

fn main() {
    #[cfg(feature = "timeout")]
    fib::do_test_fib();
}
