//! Offline platform qualification and rendering, including misleading evidence.
use cumulus::spec::{
    exit_code,
    platforms::{render, report},
};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

fn scratch(data: &Value) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("platforms.json"), data.to_string()).unwrap();
    tmp
}

fn matrix(evidence: Vec<Value>) -> Value {
    json!({
        "format":1,
        "platforms":{
            "windows-x64":"Windows x86-64", "windows-arm":"Windows ARM64", "linux-arm":"Linux ARM64",
            "linux-gnu":"Linux GNU", "linux-musl":"Linux musl", "mac":"Mac", "mac-intel":"Mac Intel",
            "ios":"iPhone", "ios-sim":"iOS Simulator", "android-emu":"Emulator", "android":"Android",
            "android-arm64":"Android ARM64 build target"
        },
        "features":{
            "share":{"name":"Share", "requested":["ios","android"]},
            "sdk":{"name":"SDK", "requested":[]}
        },
        "evidence":evidence
    })
}

fn job(kind: &str, runner: &str, platform: &str) -> Value {
    json!({
        "id":"run", "kind":kind, "features":["share"], "platforms":[platform], "detail":"One file",
        "name":"Test", "runner":runner, "run":9007199254740993_u64, "job":23, "repo":"vapor-mac",
        "sha":"a".repeat(40), "steps":["Test sharing"]
    })
}

fn reject(data: &Value, msg: &str) {
    let tmp = scratch(data);
    // Both the table and the agent report must validate records outside the filter.
    let root = tmp.path();
    for problem in [
        render(root, Some("sdk"), Some("mac"), false).unwrap_err(),
        render(root, None, None, true).unwrap_err(),
        report(root, Some("sdk"), Some("mac")).unwrap_err(),
    ] {
        assert_eq!(exit_code(&problem.problems), 2);
        assert_eq!(problem.problems[0].file, "platforms.json");
        assert!(problem.to_string().contains(msg), "{problem}");
    }
}

#[test]
fn default_filtered_and_machine_views_keep_the_inventory_order() {
    let data = json!({
        "format":1,
        "platforms":{"windows-x64":"Windows", "mac":"Mac"},
        "features":{"share":{"name":"Share","requested":["mac"]},"apps":{"name":"Apps","requested":[]}},
        "evidence":[
            {"id":"app-kit","kind":"vendor","features":["apps"],"platforms":["mac"],"detail":"API only","url":"https://docs.example/api"},
            job("runtime","windows-2025","windows-x64"),
            {"id":"vendor","kind":"vendor","features":["share","apps"],"platforms":["windows-x64"],"detail":"SDK only","url":"https://docs.example/sdk"}
        ]
    });
    let root = scratch(&data);
    let path = root.path();
    let url = "https://github.com/vaportown/vapor-mac/actions/runs/9007199254740993/job/23";
    let expected = format!(
        "| Feature | Windows | Mac |\n| --- | --- | --- |\n\
        | Share | Built and tested ([Hosted run]({url}), [Vendor documentation](https://docs.example/sdk)) | Requested |\n\
        | Apps | Unqualified ([Vendor documentation](https://docs.example/sdk)) | Unqualified ([Vendor documentation](https://docs.example/api)) |\n\n\
        Evidence scope\n\n\
        - [run]({url}) One file\n\
        - [vendor](https://docs.example/sdk) SDK only\n\
        - [app-kit](https://docs.example/api) API only\n"
    );
    assert_eq!(render(path, None, None, false).unwrap(), expected);
    let counts = "Checked 2 features, 2 platforms and 3 evidence records.\n";
    assert_eq!(
        render(path, Some("share"), Some("mac"), true).unwrap(),
        counts
    );
    assert_eq!(
        render(path, Some("share"), Some("mac"), false).unwrap(),
        "| Feature | Mac |\n| --- | --- |\n| Share | Requested |\n"
    );
    let filtered = report(path, Some("share"), None).unwrap();
    assert_eq!(
        filtered,
        json!({
            "version":1, "counts":{"features":2,"platforms":2,"evidence":3},
            "cells":[
                {"feature":"share","platform":"windows-x64","state":"Built and tested","evidence":[
                    {"kind":"runtime","url":url},{"kind":"vendor","url":"https://docs.example/sdk"}]},
                {"feature":"share","platform":"mac","state":"Requested","evidence":[]}
            ]
        })
    );
    let all = report(path, None, None).unwrap();
    assert_eq!(
        all["cells"].as_array().unwrap()[..2],
        filtered["cells"].as_array().unwrap()[..]
    );
    assert_eq!(all["cells"][2]["feature"], "apps");
    assert_eq!(all["cells"][2]["state"], "Unqualified");
    assert_eq!(all["cells"][3]["platform"], "mac");
    for (feature, platform) in [(Some("absent"), None), (None, Some("absent"))] {
        let err = render(path, feature, platform, true).unwrap_err();
        assert_eq!(err.problems[0].file, "<command line>");
        assert_eq!(exit_code(&err.problems), 2);
        assert!(report(path, feature, platform).is_err());
    }
}

#[test]
fn cli_finds_the_spec_root_and_checks_the_entire_inventory() {
    let root = scratch(&matrix(vec![]));
    let path = root.path();
    fs::write(path.join("glossary.md"), "").unwrap();
    fs::write(path.join("components.json"), "{}").unwrap();
    fs::create_dir(path.join("nested")).unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_cumulus"))
            .current_dir(path.join("nested"))
            .env("PATH", "/nonexistent")
            .args(["spec", "platforms", "--feature", "sdk", "--platform", "mac"])
            .args(args)
            .output()
            .unwrap()
    };
    let ok = run(&["--table"]);
    assert!(ok.status.success(), "{ok:?}");
    assert_eq!(
        ok.stdout,
        b"| Feature | Mac |\n| --- | --- |\n| SDK | Unverified |\n"
    );
    let output = run(&["--check", "--json"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        json!({
            "version":1,"counts":{"features":2,"platforms":12,"evidence":0},
            "cells":[{"feature":"sdk","platform":"mac","state":"Unverified","evidence":[]}]
        })
    );
    assert_eq!(run(&["--table", "--check"]).status.code(), Some(2));
    fs::write(
        path.join("platforms.json"),
        matrix(vec![job("runtime", "windows-2025", "windows-arm")]).to_string(),
    )
    .unwrap();
    let bad = run(&["--json"]);
    assert_eq!(bad.status.code(), Some(2));
    let failure: Value = serde_json::from_slice(&bad.stdout).unwrap();
    assert_eq!(failure["ok"], false);
    assert!(failure.get("cells").is_none());
    assert!(failure.to_string().contains("hosted runner architecture"));
}

fn state(root: &Path, feature: &str, platform: &str) -> String {
    report(root, Some(feature), Some(platform)).unwrap()["cells"][0]["state"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn receipts_cannot_jump_from_a_build_or_preview_to_a_physical_device() {
    for (kind, runner, accepted, refused) in [
        ("runtime", "macos-15", "mac", "mac-intel"),
        ("runtime", "windows-2025", "windows-x64", "windows-arm"),
        ("runtime", "windows-11-arm", "windows-arm", "windows-x64"),
        ("runtime", "ubuntu-24.04", "linux-gnu", "linux-arm"),
        ("runtime", "ubuntu-24.04-arm", "linux-arm", "linux-musl"),
        ("compile", "ubuntu-24.04", "android-arm64", "android"),
        ("emulator", "ubuntu-24.04", "android-emu", "android-arm64"),
        ("simulator", "macos-26", "ios-sim", "ios"),
        ("device", "self-hosted", "android", "android-emu"),
        ("deployment", "ubuntu-latest", "linux-gnu", "ios"),
    ] {
        let good = matrix(vec![job(kind, runner, accepted)]);
        let actual = state(scratch(&good).path(), "share", accepted);
        assert_eq!(
            actual,
            match kind {
                "compile" => "Seam kept",
                "deployment" => "Released",
                _ => "Built and tested",
            }
        );
        reject(&matrix(vec![job(kind, runner, refused)]), "");
    }
    reject(
        &matrix(vec![job("device", "macos-26", "ios")]),
        "physical-device",
    );
}

#[test]
fn malformed_inputs_duplicate_keys_and_out_of_scope_disclosures_are_refused() {
    let proof = job("runtime", "macos-26", "mac");
    let mut data = matrix(vec![proof.clone()]);
    for (pointer, bad, message) in [
        ("/format", json!(true), "unknown platform matrix"),
        (
            "/features/share/requested",
            json!(["mac", "mac"]),
            "invalid feature",
        ),
        ("/platforms/mac", json!(" "), "missing platform name"),
        (
            "/evidence",
            json!([proof.clone(), proof.clone()]),
            "duplicate evidence",
        ),
        ("/evidence/0/id", json!("bad--id"), "invalid or duplicate"),
        (
            "/evidence/0/repo",
            json!("other/repository"),
            "invalid Vapor repository",
        ),
        ("/evidence/0/detail", json!(" "), "missing qualification"),
        ("/evidence/0/steps", json!([""]), "qualification step"),
        ("/evidence/0/sha", json!("main"), "missing exact commit"),
        ("/evidence/0/run", json!(true), "hosted job"),
        ("/evidence/0/job", json!(0), "hosted job"),
        ("/evidence/0/job", json!(1.0), "hosted job"),
        (
            "/evidence/0/kind",
            json!("production"),
            "unknown evidence kind",
        ),
        (
            "/evidence/0/platforms",
            json!(["unknown"]),
            "unknown or duplicate",
        ),
        (
            "/evidence/0/features",
            json!(["share", "share"]),
            "unknown or duplicate",
        ),
    ] {
        let v = data.pointer_mut(pointer).unwrap();
        let old = std::mem::replace(v, bad);
        reject(&data, message);
        *data.pointer_mut(pointer).unwrap() = old;
    }
    let tmp = scratch(&data);
    let file = tmp.path().join("platforms.json");
    let raw = data.to_string();
    fs::write(
        &file,
        raw.replacen(r#""format":1"#, r#""format":1,"\u0066ormat":1"#, 1),
    )
    .unwrap();
    assert!(
        render(tmp.path(), None, None, true)
            .unwrap_err()
            .to_string()
            .contains("duplicate JSON key")
    );
    fs::write(&file, &raw[..raw.len() - 1]).unwrap();
    assert!(render(tmp.path(), None, None, true).is_err());
    fs::write(&file, [0xff]).unwrap();
    assert!(report(tmp.path(), None, None).is_err());
}

#[test]
fn vendor_and_source_links_are_unqualified_and_keep_their_provenance() {
    let mut vendor = job("vendor", "macos-26", "mac");
    vendor["url"] = json!("https://docs.example/guide");
    let mut source = job("source", "macos-26", "mac");
    source["id"] = json!("in-source");
    source["path"] = json!("app/host.rs");
    source["symbol"] = json!("run");
    let data = matrix(vec![vendor.clone(), source.clone()]);
    let tmp = scratch(&data);
    let out = render(tmp.path(), Some("share"), Some("mac"), false).unwrap();
    assert!(
        out.contains(
            "Unqualified ([Vendor documentation](https://docs.example/guide), [In source]"
        )
    );
    assert!(out.contains(&format!(
        "https://github.com/vaportown/vapor-mac/blob/{}/app/host.rs",
        "a".repeat(40)
    )));
    for bad in [
        "http://docs.example",
        "https://",
        "https://id@docs.example",
        "https://:443",
        "https://bad host/",
    ] {
        vendor["url"] = json!(bad);
        reject(&matrix(vec![vendor.clone()]), "HTTPS documentation URL");
    }
    for bad in ["/abs", "../parent", "repo/../file", ""] {
        source["path"] = json!(bad);
        reject(&matrix(vec![source.clone()]), "missing source path");
    }
}

#[test]
fn source_links_encode_path_bytes_instead_of_treating_them_as_url_syntax() {
    for (path, encoded) in [
        ("docs/Release #1.md", "docs/Release%20%231.md"),
        (
            "src/é/(v2)?%2F[1].rs",
            "src/%C3%A9/%28v2%29%3F%252F%5B1%5D.rs",
        ),
    ] {
        let mut proof = job("source", "macos-26", "mac");
        proof["path"] = json!(path);
        proof["symbol"] = json!("run");
        let tmp = scratch(&matrix(vec![proof]));
        let expected = format!(
            "https://github.com/vaportown/vapor-mac/blob/{}/{encoded}",
            "a".repeat(40)
        );
        let table = render(tmp.path(), Some("share"), Some("mac"), false).unwrap();
        assert!(table.contains(&format!("[In source]({expected})")));
        assert!(table.contains(&format!("[run]({expected})")));
        let view = report(tmp.path(), Some("share"), Some("mac")).unwrap();
        assert_eq!(view["cells"][0]["evidence"][0]["url"], expected);
    }
}

#[test]
fn vendor_urls_cannot_end_a_destination_or_invent_a_published_receipt() {
    for (url, destination) in [
        (
            "https://example.org/docs/notes)",
            "<https://example.org/docs/notes)>",
        ),
        (
            "https://example.org/docs)[Published](https://example.org/other",
            "<https://example.org/docs)[Published](https://example.org/other>",
        ),
        (
            "https://example.org/?a=1&copy;",
            "https://example.org/?a=1&amp;copy;",
        ),
    ] {
        let mut proof = job("vendor", "macos-26", "mac");
        proof["url"] = json!(url);
        let tmp = scratch(&matrix(vec![proof]));
        let table = render(tmp.path(), Some("share"), Some("mac"), false).unwrap();
        assert!(table.contains(&format!(
            "Unqualified ([Vendor documentation]({destination}))"
        )));
        assert!(table.contains(&format!("- [run]({destination}) One file")));
        let view = report(tmp.path(), Some("share"), Some("mac")).unwrap();
        assert_eq!(view["cells"][0]["evidence"][0]["url"], url);
    }
}

#[test]
fn labels_and_details_cannot_add_links_or_html_to_the_table() {
    let mut data = matrix(vec![job("runtime", "macos-26", "mac")]);
    data["platforms"]["mac"] = json!("[Published](https://example.org)");
    data["features"]["share"]["name"] = json!("<img src=x>");
    data["evidence"][0]["detail"] = json!("![Device](receipt) <b>verified</b>");
    let tmp = scratch(&data);
    let table = render(tmp.path(), Some("share"), Some("mac"), false).unwrap();
    assert!(table.contains(r"\[Published\](https\://example.org)"));
    assert!(table.contains(r"\<img src=x\>"));
    assert!(table.contains(r"!\[Device\](receipt) \<b\>verified\</b\>"));
}

#[test]
fn apple_sdk_requires_the_named_archive_job_and_every_declared_architecture() {
    let mut archive = job("compile", "macos-26", "mac");
    archive["name_of_job"] = json!("Build framework");
    archive["name"] = json!("Apple.xcframework.zip");
    archive["info"] = json!("Apple.xcframework/Info.plist");
    archive["sha256"] = json!("f".repeat(64));
    archive["slices"] = json!({
        "macos":["arm64","x86_64"], "ios":["arm64"], "ios-simulator":["arm64","x86_64"]
    });
    let release = json!({
        "id":"apple-sdk","kind":"release","features":["sdk"],"platforms":["mac","mac-intel","ios","ios-sim"],
        "detail":"Library only","repo":"vapor","tag":"v1.0.0","assets":["Apple.xcframework.zip"],"archive":archive
    });
    let data = matrix(vec![release.clone()]);
    let tmp = scratch(&data);
    let output = render(tmp.path(), Some("sdk"), Some("ios-sim"), false).unwrap();
    assert!(output.contains(
        "Released ([Published](https://github.com/vaportown/vapor/releases/tag/v1.0.0))"
    ));
    for (pointer, bad, reason) in [
        ("/tag", json!("main"), "tag and named assets"),
        ("/assets", json!(["../other"]), "tag and named assets"),
        ("/archive", Value::Null, "exact archive"),
        ("/archive/name", json!("other.zip"), "exact archive"),
        ("/archive/sha256", json!("bad"), "exact archive"),
        ("/archive/info", json!("Info.plist"), "exact archive"),
        ("/archive/sha", json!("main"), "pinned hosted job"),
        ("/archive/slices/macos", json!(["arm64"]), "mac-intel"),
        ("/archive/slices/ios", json!(["x86_64"]), "ios"),
        ("/archive/slices/ios-simulator", json!(["arm64"]), "ios-sim"),
        (
            "/archive/slices/ios-simulator",
            json!(["arm64", "x86_64", "arm64"]),
            "ios-sim",
        ),
        (
            "/platforms",
            json!(["ios", "android"]),
            "no Apple SDK slice",
        ),
    ] {
        let mut bad_proof = release.clone();
        *bad_proof.pointer_mut(pointer).unwrap() = bad;
        reject(&matrix(vec![bad_proof]), reason);
    }
}

#[test]
fn a_processed_internal_build_has_its_own_tier_and_must_name_the_correct_product() {
    let mut beta = job("testflight", "ubuntu-24.04", "ios");
    beta["product"] = json!({"tag":"v1.2.3","sha":"b".repeat(40),"build":7});
    beta["observed"] = json!({
        "signer_serial":"1234ABCDEF",
        "signed_bundles":["town.vapor.ios","town.vapor.ios.share"],
        "processing":"VALID","team_assignment":"added","team_build_row":["1.2.3 (7)","Testing"]
    });
    beta["steps"] = json!(["Wait, then add the build to the internal group"]);
    beta["upload_job"] = json!(24);
    let data = matrix(vec![beta.clone()]);
    let tmp = scratch(&data);
    let output = render(tmp.path(), Some("share"), Some("ios"), false).unwrap();
    assert!(output.contains("Beta delivered ([Internal TestFlight]"));
    assert!(!output.contains("Device run"));
    let mut device = job("device", "self-hosted", "ios");
    device["id"] = json!("phone");
    let both = scratch(&matrix(vec![device, beta.clone()]));
    assert_eq!(state(both.path(), "share", "ios"), "Built and tested");
    for (pointer, bad, reason) in [
        ("/repo", json!("vapor"), "group processing"),
        ("/platforms", json!(["ios-sim"]), "group processing"),
        ("/steps", json!(["Upload"]), "group processing"),
        ("/upload_job", json!(23), "group processing"),
        ("/upload_job", json!(false), "group processing"),
        ("/product/build", json!(0), "checked-out product"),
        (
            "/product/tag",
            json!("v1.2.3-prerelease"),
            "checked-out product",
        ),
        ("/product/sha", json!("head"), "checked-out product"),
        ("/observed/signer_serial", json!("aa"), "observed signed"),
        (
            "/observed/signed_bundles",
            json!(["town.vapor.ios"]),
            "observed signed",
        ),
        ("/observed/processing", json!("PENDING"), "observed signed"),
        (
            "/observed/team_assignment",
            json!("unknown"),
            "observed signed",
        ),
        (
            "/observed/team_build_row",
            json!(["1.2.3 (6)", "Testing"]),
            "observed signed",
        ),
    ] {
        let mut bad_proof = beta.clone();
        *bad_proof.pointer_mut(pointer).unwrap() = bad;
        reject(&matrix(vec![bad_proof]), reason);
    }
}

#[test]
fn a_short_input_cannot_force_an_unbounded_cross_product() {
    let mut data = json!({"format":1,"features":{},"platforms":{},"evidence":[]});
    for n in 0..200 {
        data["features"][format!("feature-{n}")] = json!({"name":"Fixture","requested":[]});
        data["platforms"][format!("platform-{n}")] = json!("Target");
    }
    let tmp = scratch(&data);
    for issue in [
        render(tmp.path(), None, None, false).unwrap_err(),
        report(tmp.path(), None, None).unwrap_err(),
    ] {
        assert!(
            issue
                .to_string()
                .contains("platform table exceeds the scan budget")
        );
    }
    let view = report(tmp.path(), Some("feature-1"), Some("platform-1")).unwrap();
    assert_eq!(view["cells"].as_array().unwrap().len(), 1);
    assert_eq!(view["counts"]["features"], 200);

    let mut evidence = job("vendor", "ignored", "mac");
    evidence["url"] = json!(format!("https://example.test/{}", "x".repeat(20_000)));
    evidence["features"] = json!((0..40).map(|i| format!("feature-{i}")).collect::<Vec<_>>());
    evidence["platforms"] = json!((0..40).map(|i| format!("platform-{i}")).collect::<Vec<_>>());
    data["evidence"] = json!([evidence]);
    for kind in ["features", "platforms"] {
        data[kind]
            .as_object_mut()
            .unwrap()
            .retain(|key, _| key.split('-').nth(1).unwrap().parse::<usize>().unwrap() < 40);
    }
    let tmp = scratch(&data);
    assert!(
        report(tmp.path(), None, None)
            .unwrap_err()
            .to_string()
            .contains("platform evidence")
    );
    assert_eq!(state(tmp.path(), "feature-1", "platform-1"), "Unqualified");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn evidence_order_only_changes_link_order(types in prop::collection::vec(0u8..5, 0..10)) {
        let mut receipts = Vec::new();
        let mut expected = Vec::new();
        for (n, item) in types.iter().enumerate() {
            let kind = ["vendor", "source", "compile", "runtime", "release"][*item as usize];
            let mut record = job(kind, "macos-26", "mac");
            record["id"] = json!(format!("item-{n}"));
            record["url"] = json!("https://docs.example/");
            record["symbol"] = json!("run");
            record["path"] = json!("src/run.rs");
            record["tag"] = json!("v1");
            record["assets"] = json!(["binary"]);
            receipts.push(record);
            expected.push(kind);
        }
        let best = match types.iter().max() {
            Some(4) => "Released",
            Some(3) => "Built and tested",
            Some(2) => "Seam kept",
            Some(_) => "Unqualified",
            None => "Unverified",
        };
        for _ in 0..2 {
            let tmp = scratch(&matrix(receipts.clone()));
            let output = report(tmp.path(), Some("share"), Some("mac")).unwrap();
            let cell = &output["cells"][0];
            prop_assert_eq!(&cell["state"], best);
            let kinds = cell["evidence"].as_array().unwrap().iter()
                .map(|v| v["kind"].as_str().unwrap()).collect::<Vec<_>>();
            prop_assert_eq!(kinds, &expected[..]);
            receipts.reverse();
            expected.reverse();
        }
    }

    #[test]
    fn hosted_runner_evidence_cannot_move_to_another_cpu(
        host in prop::sample::select(vec![
            "macos-15", "windows-11-arm", "windows-2025", "ubuntu-22.04", "ubuntu-24.04-arm",
        ]),
        target in prop::sample::select(vec![
            "windows-arm", "windows-x64", "linux-arm", "linux-musl", "mac",
            "mac-intel", "android", "ios", "ios-sim",
        ])
    ) {
        let data = matrix(vec![job("runtime", host, target)]);
        let tmp = scratch(&data);
        let expected = match host {
            "macos-15" => "mac",
            "windows-11-arm" => "windows-arm",
            "windows-2025" => "windows-x64",
            "ubuntu-22.04" => "linux-musl",
            _ => "linux-arm",
        };
        prop_assert_eq!(render(tmp.path(), None, None, true).is_ok(), target == expected);
    }
}

#[test]
fn rendered_inventory_values_cannot_add_a_status_column_or_hide_a_receipt() {
    let mut data = matrix(vec![job("runtime", "macos-26", "mac")]);
    for (pointer, bad) in [
        ("/features/share/name", "Sharing | Released"),
        ("/platforms/mac", "Mac\n| New | Released |"),
        ("/evidence/0/detail", "Only this test\n- Another assertion"),
        ("/evidence/0/detail", "\x1b[2KClear line"),
        ("/evidence/0/detail", "Device\u{202e}test"),
    ] {
        let old = std::mem::replace(data.pointer_mut(pointer).unwrap(), json!(bad));
        reject(&data, "");
        *data.pointer_mut(pointer).unwrap() = old;
    }
    let mut proof = job("source", "macos-26", "mac");
    proof["symbol"] = json!("run");
    proof["path"] = json!("src/file)| Released |[code](path");
    reject(&matrix(vec![proof]), "missing source path");
}

#[cfg(unix)]
#[test]
fn an_inventory_cannot_redirect_the_read_outside_its_root() {
    let outside = scratch(&matrix(vec![]));
    let inside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(
        outside.path().join("platforms.json"),
        inside.path().join("platforms.json"),
    )
    .unwrap();
    let error = render(inside.path(), None, None, true).unwrap_err();
    assert_eq!(exit_code(&error.problems), 2);
    assert!(error.to_string().contains("without symlinks"));
}
