//-
// Copyright 2017, 2018 The proptest developers
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Arbitrary implementations for `std::thread`.

use crate::std_facade::String;
use std::thread::*;

use crate::arbitrary::*;
use crate::option::prob;
use crate::strategy::statics::static_map;

arbitrary!(Builder, SMapped<(Option<usize>, Option<String>), Self>; {
    let prob = prob(0.7);
    let args = product_pack![
        product_pack![prob, Default::default()],
        product_pack![prob, Default::default()]
    ];
    static_map(arbitrary_with(args), |(os, on)| {
        let mut b = Builder::new();
        b = if let Some(size) = os { b.stack_size(size) } else { b };
        if let Some(name) = on { b.name(name) } else { b }
    })
});

#[cfg(test)]
mod test {
    no_panic_test!(
        builder => Builder
    );
}
