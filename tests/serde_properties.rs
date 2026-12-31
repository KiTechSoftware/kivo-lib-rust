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
    fn short_integer_rendering_matches_native(n in -10000i64..10000) {
        prop_assert_eq!(to_string(&n).unwrap(), format!("{n}\n"));
        prop_assert_eq!(from_str::<i64>(&to_string(&n).unwrap()).unwrap(), n);
    }

    #[test]
    fn canonical_maps_match_native(
        entries in prop::collection::btree_map(".{0,16}", (any::<i64>(), ".{0,24}"), 0..20)
    ) {
        let expected = kivo::canonical(&kivo::to_value(&entries).unwrap()).unwrap();
        prop_assert_eq!(to_string(&entries).unwrap(), expected);
    }

    #[test]
    fn typed_roundtrip(label in ".{0,80}", values in prop::collection::vec(any::<i64>(), 0..30), active in any::<bool>()) {
        let record = Record { label, values, active };
        let text = to_string(&record).unwrap();
        prop_assert_eq!(&text, &kivo::canonical(&kivo::to_value(&record).unwrap()).unwrap());
        prop_assert_eq!(from_str::<Record>(&text).unwrap(), record);
    }
}
