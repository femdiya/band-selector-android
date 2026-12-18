mod backend;
mod catalog;
mod protocol;
mod redact;
mod safety;

use std::collections::BTreeMap;
use std::io::{self, BufRead, Write};
use std::time::Instant;

use backend::mediatek::{build_oem_epbseh_set_command, parse_oem_epbseh_pair};
use backend::{
    create_backend, current_gid, current_pid, current_uid, read_kernel_version,
    read_selinux_enforce, BackendError, ModemBackend,
};
use protocol::{emit_log, Command, ErrorCode, ErrorPayload, LogLevel, Request, Response};

fn op_name(cmd: &Command) -> &'static str {
    match cmd {
        Command::Probe => "probe",
        Command::GetBands { .. } => "get_bands",
        Command::SetBands { .. } => "set_bands",
        Command::ResetStock { .. } => "reset_stock",
        Command::LiveRf { .. } => "live_rf",
        Command::Diagnostics => "diagnostics",
        Command::ParseOemAt { .. } => "parse_oem_at",
        Command::BuildOemAtSet { .. } => "build_oem_at_set",
    }
}

fn parse_mock_arg(args: &[String]) -> Option<String> {
    let mut iter = args.iter().skip(1);
    while let Some(arg) = iter.next() {
        if let Some(val) = arg.strip_prefix("--mock=") {
            return Some(val.to_string());
        }
        if arg == "--mock" {
            return iter.next().cloned();
        }
    }
    None
}

fn dispatch(backend: &mut dyn ModemBackend, req: Request) -> Response {
    let id = req.id;
    match req.cmd {
        Command::Probe => Response::success(id, backend.probe()),
        Command::GetBands { slot } => match backend.get_bands(slot) {
            Ok(snap) => Response::success(id, snap),
            Err(e) => Response::failure(id, e.into_payload()),
        },
        Command::SetBands {
            slot,
            selection,
            persistent,
            dry_run,
            stock_snapshot_verified,
        } => {
            match backend.set_bands(
                slot,
                &selection,
                persistent,
                dry_run,
                stock_snapshot_verified,
                false,
            ) {
                Ok(snap) => Response::success(id, snap),
                Err(e) => Response::failure(id, e.into_payload()),
            }
        }
        Command::ResetStock {
            slot,
            snapshot,
            raw_restore_cmd,
            allowed_network_types,
            persistent,
            dry_run,
        } => match backend.reset_stock(
            slot,
            &snapshot,
            raw_restore_cmd.as_deref(),
            allowed_network_types,
            persistent,
            dry_run,
        ) {
            Ok(snap) => Response::success(id, snap),
            Err(e) => Response::failure(id, e.into_payload()),
        },
        Command::LiveRf { slot } => match backend.live_rf(slot) {
            Ok(rf) => Response::success(id, rf),
            Err(e) => Response::failure(id, e.into_payload()),
        },
        Command::Diagnostics => match backend.diagnostics() {
            Ok(diag) => Response::success(id, diag),
            Err(e) => Response::failure(id, e.into_payload()),
        },
        Command::ParseOemAt {
            slot,
            capabilities_raw,
            current_raw,
        } => match parse_oem_epbseh_pair(slot, &capabilities_raw, &current_raw) {
            Ok(snap) => Response::success(id, snap),
            Err(e) => Response::failure(id, e.into_payload()),
        },
        Command::BuildOemAtSet {
            slot: _,
            capabilities_raw,
            selection,
            dry_run,
            stock_snapshot_verified,
            is_reset,
        } => match build_oem_epbseh_set_command(
            &capabilities_raw,
            &selection,
            dry_run,
            stock_snapshot_verified,
            is_reset,
        ) {
            Ok(cmd) => Response::success(id, serde_json::json!({ "at_cmd": cmd })),
            Err(e) => Response::failure(id, e.into_payload()),
        },
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mock_profile = parse_mock_arg(&args);
    let mut backend = create_backend(mock_profile.as_deref());
    let probe = backend.probe();

    let mut info_fields = BTreeMap::new();
    info_fields.insert("backend".into(), probe.backend.clone());
    info_fields.insert("tier".into(), probe.tier.to_string());
    emit_log(
        LogLevel::Info,
        "bandd",
        "Band daemon initialized",
        Some(info_fields),
    );

    let mut dbg_fields = BTreeMap::new();
    dbg_fields.insert("pid".into(), current_pid().to_string());
    dbg_fields.insert("uid".into(), current_uid().to_string());
    dbg_fields.insert("gid".into(), current_gid().to_string());
    dbg_fields.insert("selinux_enforce".into(), read_selinux_enforce());
    dbg_fields.insert("transport".into(), probe.transport.clone());
    dbg_fields.insert("selinux".into(), probe.selinux_context.clone());
    if let Some(bb) = &probe.baseband_version {
        dbg_fields.insert("baseband".into(), bb.clone());
    }
    if let Some(kernel) = read_kernel_version() {
        dbg_fields.insert("kernel".into(), kernel.chars().take(120).collect());
    }
    emit_log(
        LogLevel::Debug,
        "bandd",
        "Verbose daemon probe state",
        Some(dbg_fields),
    );

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());

    for line_res in stdin.lock().lines() {
        let Ok(line) = line_res else {
            break;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<Request>(trimmed) {
            Ok(req) => {
                let op = op_name(&req.cmd);
                let id = req.id;
                let started = Instant::now();
                let resp = dispatch(backend.as_mut(), req);
                let elapsed_ms = started.elapsed().as_millis();
                let mut f = BTreeMap::new();
                f.insert("op".into(), op.to_string());
                f.insert("id".into(), id.to_string());
                f.insert("ok".into(), resp.ok.to_string());
                f.insert("elapsed_ms".into(), elapsed_ms.to_string());
                if let Some(err) = &resp.error {
                    if let Ok(code_json) = serde_json::to_string(&err.code) {
                        f.insert("error_code".into(), code_json.trim_matches('"').to_string());
                    }
                }
                emit_log(LogLevel::Debug, "bandd.rpc", "RPC completed", Some(f));
                resp
            }
            Err(e) => Response::failure(
                0,
                BackendError::new(
                    ErrorCode::ProtocolError,
                    format!("Invalid NDJSON request: {e}"),
                )
                .into_payload(),
            ),
        };
        if let Ok(json_line) = serde_json::to_string(&resp) {
            if writeln!(out, "{json_line}").is_err() || out.flush().is_err() {
                break;
            }
        }
    }

    let _ = ErrorPayload {
        code: ErrorCode::ProtocolError,
        message: String::new(),
        hint: None,
        details: None,
    };
}
