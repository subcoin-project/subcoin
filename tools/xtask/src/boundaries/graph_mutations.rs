use super::*;
use serde_json::json;

fn package_id(meta: &Value, name: &str) -> Value {
    let pkg = a(meta, "packages")
        .unwrap()
        .iter()
        .find(|p| p["name"] == name)
        .unwrap();
    pkg["id"].clone()
}

fn node<'a>(meta: &'a mut Value, id: &Value) -> &'a mut Value {
    meta["resolve"]["nodes"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|n| n["id"] == *id)
        .unwrap()
}

fn reject(root: &Path, meta: &Value, expected: &str) {
    assert_eq!(validate(root, meta).unwrap_err().to_string(), expected);
}

#[test]
fn graph_mutations() {
    let (root, meta) = metadata().unwrap();
    validate(&root, &meta).unwrap();
    let mut bad = meta.clone();
    let from = package_id(&meta, "subcoin-consensus");
    let to = package_id(&meta, "subcoin-node");
    let n = node(&mut bad, &from);
    n["dependencies"].as_array_mut().unwrap().push(to.clone());
    n["deps"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"subcoin_node","pkg":to}));
    reject(&root, &bad, "bad edge");

    for kind in ["custom-build", "proc-macro"] {
        let mut bad = meta.clone();
        let pkg = bad["packages"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|p| p["name"] == "sha2")
            .unwrap();
        let ts = pkg["targets"].as_array_mut().unwrap();
        let mut t = ts[0].clone();
        t["kind"] = json!([kind]);
        ts.push(t);
        reject(&root, &bad, "unapproved registry build code");
    }

    let mut bad = meta.clone();
    let sha = package_id(&meta, "sha2");
    node(&mut bad, &sha)["deps"][0]["dep_kinds"][0]["kind"] = json!("build");
    reject(&root, &bad, "unapproved registry build code");

    let mut bad = meta.clone();
    bad["packages"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|p| p["name"] == "subcoin-consensus")
        .unwrap()["publish"] = Value::Null;
    reject(&root, &bad, "member must set publish = false");

    let mut bad = meta.clone();
    bad["packages"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|p| p["name"] == "subcoin-consensus")
        .unwrap()["description"] = json!("   ");
    reject(&root, &bad, "member missing description");

    assert!(has_active_no_std(
        "//! doc\n/* nested /* block */ */\n#![no_std]\n"
    ));
    assert!(has_active_no_std("#![doc = \"[\"]\n#![no_std]\n"));
    assert!(has_active_no_std("#![doc = r#\"]\"#]\n#![no_std]\n"));
    assert!(!has_active_no_std("/*\n#![no_std]\n*/\npub fn x() {}\n"));
    assert!(!has_active_no_std("const S: &str = \"\n#![no_std]\n\";\n"));
    assert!(!has_active_no_std(
        "#![doc = r\"]\n#![no_std]\n\"]\npub fn x() {}\n"
    ));
    assert!(!has_active_no_std(
        "#![doc = r#\"\n]#![no_std]\n\"#]\npub fn x() {}\n"
    ));
}
