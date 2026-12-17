use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

fn run_mock_session(profile: &str, requests: &[&str]) -> Vec<serde_json::Value> {
    let bin = env!("CARGO_BIN_EXE_bandd");
    let mut child = Command::new(bin)
        .arg(format!("--mock={profile}"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn bandd mock");

    {
        let mut stdin = child.stdin.take().expect("stdin");
        for req in requests {
            writeln!(stdin, "{req}").expect("write request");
        }
        stdin.flush().expect("flush stdin");
        // Drop stdin to send EOF and ensure bandd exits cleanly.
    }

    let stdout = child.stdout.take().expect("stdout");
    let reader = BufReader::new(stdout);
    let lines: Vec<serde_json::Value> = reader
        .lines()
        .map(|l| serde_json::from_str(&l.expect("line")).expect("valid json line"))
        .collect();

    let status = child.wait().expect("wait bandd");
    assert!(status.success(), "bandd exited with {status}");
    lines
}

#[test]
fn dimensity_mock_ndjson_roundtrip_and_guards() {
    let output = run_mock_session(
        "dimensity9300",
        &[
            r#"{"id":1,"op":"probe"}"#,
            r#"{"id":2,"op":"get_bands","slot":0}"#,
            r#"{"id":3,"op":"set_bands","slot":0,"selection":{"lte":["b3"]},"dry_run":true,"stock_snapshot_verified":true}"#,
            r#"{"id":4,"op":"set_bands","slot":0,"selection":{},"dry_run":false,"stock_snapshot_verified":true}"#,
            r#"{"id":5,"op":"set_bands","slot":0,"selection":{"gsm":["egsm_900"],"umts":["b1","b8"],"lte":["b1","b3","b7"],"nr":["n78"]},"dry_run":false,"stock_snapshot_verified":true}"#,
            r#"{"id":6,"op":"live_rf","slot":0}"#,
        ],
    );

    let responses: Vec<&serde_json::Value> =
        output.iter().filter(|v| v.get("id").is_some()).collect();
    assert_eq!(responses.len(), 6);

    assert_eq!(responses[0]["ok"], true);
    assert_eq!(responses[0]["data"]["backend"], "mock_dimensity9300");

    assert_eq!(responses[1]["ok"], true);
    assert!(responses[1]["data"]["raw_restore_cmd"]
        .as_str()
        .unwrap()
        .starts_with("AT+EPBSEH="));

    // dry_run blocks write and exposes preview
    assert_eq!(responses[2]["ok"], false);
    assert_eq!(responses[2]["error"]["code"], "read_only_mode_blocked");

    // empty selection blocked
    assert_eq!(responses[3]["ok"], false);
    assert_eq!(responses[3]["error"]["code"], "empty_selection_blocked");

    // valid subset write succeeds and reflects in returned snapshot
    assert_eq!(responses[4]["ok"], true);
    let families = responses[4]["data"]["families"].as_array().unwrap();
    let lte = families.iter().find(|f| f["rat"] == "lte").unwrap();
    let enabled_lte: Vec<&str> = lte["bands"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| b["enabled"] == true)
        .map(|b| b["key"].as_str().unwrap())
        .collect();
    assert_eq!(enabled_lte, vec!["b1", "b3", "b7"]);

    // live RF returns n78 + B3 + B7
    assert_eq!(responses[5]["ok"], true);
    assert_eq!(responses[5]["data"]["channels"][0]["band_key"], "n78");

    // Startup INFO & DEBUG LogEvents emitted
    assert!(output
        .iter()
        .any(|v| v.get("event") == Some(&serde_json::json!("log")) && v["level"] == "INFO"));
    assert!(output
        .iter()
        .any(|v| v.get("event") == Some(&serde_json::json!("log")) && v["level"] == "DEBUG"));
}

#[test]
fn snapdragon_mock_enforces_nr_nsa_lte_anchor_guard() {
    let output = run_mock_session(
        "snapdragon",
        &[
            r#"{"id":1,"op":"probe"}"#,
            r#"{"id":2,"op":"set_bands","slot":0,"selection":{"nr_nsa":["n78"]},"dry_run":false,"stock_snapshot_verified":true}"#,
            r#"{"id":3,"op":"set_bands","slot":0,"selection":{"lte":["b3"],"nr_nsa":["n78"]},"dry_run":false,"stock_snapshot_verified":true}"#,
        ],
    );

    let responses: Vec<&serde_json::Value> =
        output.iter().filter(|v| v.get("id").is_some()).collect();
    assert_eq!(responses[0]["data"]["nr_split_supported"], true);
    assert_eq!(responses[1]["ok"], false);
    assert_eq!(responses[1]["error"]["code"], "nr_nsa_requires_lte");
    assert_eq!(responses[2]["ok"], true);
}
