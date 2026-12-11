use std::path::Path;
use std::process::Command;

const DEFAULT_SPEC_URL: &str = "https://intervals.icu/api/v1/docs";

fn main() {
    println!("cargo:rerun-if-env-changed=INTERVALS_ICU_FETCH_SPEC_AT_BUILD");
    println!("cargo:rerun-if-env-changed=INTERVALS_ICU_BUILD_SPEC_URL");
    println!("cargo:rustc-check-cfg=cfg(has_bundled_openapi_spec)");

    let fetch_enabled = std::env::var("INTERVALS_ICU_FETCH_SPEC_AT_BUILD")
        .ok()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    if !fetch_enabled {
        return;
    }

    let url =
        std::env::var("INTERVALS_ICU_BUILD_SPEC_URL").unwrap_or_else(|_| DEFAULT_SPEC_URL.into());
    let out_dir = std::env::var("OUT_DIR").expect("OUT_DIR must be set by Cargo");
    let dest = Path::new(&out_dir).join("intervals_icu_api.json");

    if let Err(err) = fetch_and_validate_spec(&url, &dest) {
        panic!("INTERVALS_ICU_FETCH_SPEC_AT_BUILD=1 failed for {url}: {err}");
    }

    println!("cargo:rustc-cfg=has_bundled_openapi_spec");
}

fn fetch_and_validate_spec(url: &str, dest: &Path) -> Result<(), String> {
    if fetch_via_curl(url, dest).is_err() {
        fetch_via_python(url, dest)?;
    }
    validate_spec_json(dest)
}

fn fetch_via_curl(url: &str, dest: &Path) -> Result<(), String> {
    let dest_str = dest.to_str().ok_or("non-UTF-8 OUT_DIR path")?;
    let status = Command::new("curl")
        .args([
            "-fsSL",
            "--max-time",
            "20",
            "--retry",
            "2",
            "-o",
            dest_str,
            url,
        ])
        .status()
        .map_err(|e| format!("curl launch error: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("curl exited with status {status}"))
    }
}

fn fetch_via_python(url: &str, dest: &Path) -> Result<(), String> {
    let dest_str = dest.to_str().ok_or("non-UTF-8 OUT_DIR path")?;
    let script = "import sys, urllib.request; data = urllib.request.urlopen(sys.argv[1], timeout=20).read(); open(sys.argv[2], 'wb').write(data)";
    let status = Command::new("python3")
        .args(["-c", script, url, dest_str])
        .status()
        .map_err(|e| format!("python3 launch error: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("python3 exited with status {status}"))
    }
}

fn validate_spec_json(dest: &Path) -> Result<(), String> {
    let dest_str = dest.to_str().ok_or("non-UTF-8 OUT_DIR path")?;
    let validator = "import json, sys; doc = json.load(open(sys.argv[1], 'rb')); assert isinstance(doc.get('paths'), dict) and len(doc['paths']) > 0, 'missing paths'";
    match Command::new("python3")
        .args(["-c", validator, dest_str])
        .status()
    {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!("OpenAPI JSON validation failed with {status}")),
        Err(_) => {
            let raw = std::fs::read_to_string(dest).map_err(|e| format!("read error: {e}"))?;
            if raw.trim_start().starts_with('{') && raw.contains("\"paths\"") {
                Ok(())
            } else {
                Err("downloaded OpenAPI spec does not contain a JSON 'paths' object".to_string())
            }
        }
    }
}
