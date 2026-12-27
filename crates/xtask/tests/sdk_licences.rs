//! Checks that each SDK contains a copy of the licence, because users install the SDKs without the
//! rest of the repository.

use std::fs;
use std::path::Path;

#[test]
fn every_sdk_has_the_licence() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let licence = fs::read_to_string(root.join("LICENSE")).unwrap();
    for sdk in ["go", "python", "typescript"] {
        let copy = fs::read_to_string(root.join("sdk").join(sdk).join("LICENSE")).unwrap();
        assert_eq!(copy, licence, "sdk/{sdk}/LICENSE");
    }
}
