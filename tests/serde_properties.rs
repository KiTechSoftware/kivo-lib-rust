#![cfg(feature = "serde")]
use kivo::{from_str, to_string};
use proptest::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Record {
    label: String,
    values: Vec<i64>,
    active: bool,
}

proptest! {
    #[test]
    fn typed_roundtrip(label in ".{0,80}", values in prop::collection::vec(any::<i64>(), 0..30), active in any::<bool>()) {
        let record = Record { label, values, active };
        let text = to_string(&record).unwrap();
        prop_assert_eq!(from_str::<Record>(&text).unwrap(), record);
    }
}
