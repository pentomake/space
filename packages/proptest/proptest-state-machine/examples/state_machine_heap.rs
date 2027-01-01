//-
// Copyright 2023 The proptest developers
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! In this example, we demonstrate using the state machine testing approach
//! for a heap implementation that has a bug in it. The heap `MyHeap` is in the
//! `system_under_test` module inlined at the bottom of this file.

#[macro_use]
extern crate proptest_state_machine;

use proptest::prelude::*;
use proptest::test_runner::Config;
use proptest_state_machine::{ReferenceStateMachine, StateMachineTest};
use system_under_test::MyHeap;

prop_state_machine! {
    #![proptest_config(Config {

        failure_persistence: None,

        verbose: 1,
        .. Config::default()
    })]

    fn run_my_heap_test(

        sequential

        1..20

        =>

        MyHeap<i32>
    );
}

fn main() {
    run_my_heap_test();
}

pub struct HeapStateMachine;

#[derive(Clone, Debug)]
pub enum Transition {
    Pop,
    Push(i32),
}

impl ReferenceStateMachine for HeapStateMachine {
    type State = Vec<i32>;
    type Transition = Transition;

    fn init_state() -> BoxedStrategy<Self::State> {
        Just(vec![]).boxed()
    }

    fn transitions(_state: &Self::State) -> BoxedStrategy<Self::Transition> {
        prop_oneof![
            1 => Just(Transition::Pop),
            2 => (any::<i32>()).prop_map(Transition::Push),
        ]
        .boxed()
    }

    fn apply(
        mut state: Self::State,
        transition: &Self::Transition,
    ) -> Self::State {
        match transition {
            Transition::Pop => {
                state.pop();
            }
            Transition::Push(value) => state.push(*value),
        }
        state
    }
}

impl StateMachineTest for MyHeap<i32> {
    type SystemUnderTest = Self;
    type Reference = HeapStateMachine;

    fn init_test(
        _ref_state: &<Self::Reference as ReferenceStateMachine>::State,
    ) -> Self::SystemUnderTest {
        MyHeap::new()
    }

    fn apply(
        mut state: Self::SystemUnderTest,
        _ref_state: &<Self::Reference as ReferenceStateMachine>::State,
        transition: Transition,
    ) -> Self::SystemUnderTest {
        match transition {
            Transition::Pop => {
                let was_empty = state.is_empty();

                let result = state.pop_wrong();

                match result {
                    Some(value) => {
                        assert!(!was_empty);

                        for in_heap in state.iter() {
                            assert!(
                                value >= *in_heap,
                                "Popped value {:?}, which was less \
                                    than {:?} still in the heap",
                                value,
                                in_heap
                            );
                        }
                    }
                    None => assert!(was_empty),
                }
            }
            Transition::Push(value) => state.push(value),
        }
        state
    }

    fn check_invariants(
        state: &Self::SystemUnderTest,
        _ref_state: &<Self::Reference as ReferenceStateMachine>::State,
    ) {
        assert_eq!(0 == state.len(), state.is_empty());
    }
}

mod system_under_test {
    use std::cmp;

    #[derive(Clone, Debug)]
    pub struct MyHeap<T> {
        data: Vec<T>,
    }

    impl<T: cmp::Ord> MyHeap<T> {
        pub fn new() -> Self {
            MyHeap { data: vec![] }
        }

        pub fn is_empty(&self) -> bool {
            self.data.is_empty()
        }

        pub fn len(&self) -> usize {
            self.data.len()
        }

        pub fn iter(&self) -> impl Iterator<Item = &T> {
            self.data.iter()
        }

        pub fn push(&mut self, value: T) {
            self.data.push(value);
            let mut index = self.data.len() - 1;
            while index > 0 {
                let parent = (index - 1) / 2;
                if self.data[parent] < self.data[index] {
                    self.data.swap(index, parent);
                    index = parent;
                } else {
                    break;
                }
            }
        }

        pub fn pop_wrong(&mut self) -> Option<T> {
            if self.is_empty() {
                None
            } else {
                Some(self.data.swap_remove(0))
            }
        }

        #[allow(dead_code)]
        pub fn pop(&mut self) -> Option<T> {
            if self.is_empty() {
                return None;
            }

            let ret = self.data.swap_remove(0);

            let mut index = 0;
            loop {
                let child1 = index * 2 + 1;
                let child2 = index * 2 + 2;
                if child1 >= self.data.len() {
                    break;
                }

                let child = if child2 == self.data.len()
                    || self.data[child1] > self.data[child2]
                {
                    child1
                } else {
                    child2
                };

                if self.data[index] < self.data[child] {
                    self.data.swap(child, index);
                    index = child;
                } else {
                    break;
                }
            }

            Some(ret)
        }
    }
}
