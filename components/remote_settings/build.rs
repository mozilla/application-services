/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/. */

use std::{env, fs, path::Path};

fn minify_json(path: &Path) -> Vec<u8> {
    let value: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap())
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::to_vec(&value).unwrap()
}

/* Provide a minified version of json files in OUT_DIR so that it can be embeded in the final binary
 * without taking too much space.
 */
fn minify_dumps() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo::rerun-if-changed=dumps");
    let out_dir = env::var_os("OUT_DIR").ok_or("OUT_DIR not set")?;
    let cargo_manifest_dir =
        env::var_os("CARGO_MANIFEST_DIR").ok_or("CARGO_MANIFEST_DIR not set")?;
    let root_out_dir = Path::new(&out_dir).join("dumps");
    for bucket in fs::read_dir(Path::new(&cargo_manifest_dir).join("dumps"))? {
        let bucket = bucket?;
        for dump in fs::read_dir(bucket.path())? {
            let dump = dump.unwrap().path();
            if dump
                .extension()
                .is_some_and(|extension| extension == "json")
            {
                let out_dir = root_out_dir.join(bucket.file_name());
                std::fs::create_dir_all(&out_dir)?;
                fs::write(out_dir.join(dump.file_name().unwrap()), minify_json(&dump))?;
            }
        }
    }
    Ok(())
}

fn main() {
    glean_build::Builder::default()
        .file("metrics.yaml")
        .format("rust_sym")
        .generate()
        .expect("Error generating Glean Rust bindings");
    minify_dumps().expect("JSON file minification failed");
}
