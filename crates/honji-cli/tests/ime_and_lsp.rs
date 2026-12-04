use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdout, Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use encoding_rs::EUC_JP;
use serde_json::{Value, json};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "honji-ime-lsp-test-{prefix}-{}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("failed to create temporary test directory");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn write(&self, rel: &str, contents: impl AsRef<[u8]>) -> PathBuf {
        let full = self.path.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).expect("failed to create parent directory");
        }
        fs::write(&full, contents).expect("failed to write test file");
        full
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn honji_bin() -> &'static str {
    env!("CARGO_BIN_EXE_honji")
}

fn run_honji(cwd: &Path, args: &[&str]) -> Output {
    Command::new(honji_bin())
        .current_dir(cwd)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("failed to execute honji")
}

fn exit_code(output: &Output) -> i32 {
    output.status.code().expect("process terminated by signal")
}

fn stdout_str(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("stdout is not valid UTF-8")
}

fn stderr_str(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn has_forbidden_xml_control_char(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c,
            '\u{0000}'..='\u{0008}' | '\u{000B}' | '\u{000C}' | '\u{000E}'..='\u{001F}'
        )
    })
}

fn file_uri(path: &Path) -> String {
    let abs = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let s = abs.to_string_lossy().replace('\\', "/");
    if s.starts_with('/') {
        format!("file://{s}")
    } else {
        format!("file:///{s}")
    }
}

#[test]
fn ime_export_macos_plist_structure_and_sanitization() {
    let dir = TempDir::new("ime-macos");
    let out = run_honji(dir.path(), &["export", "ime", "--target", "macos"]);
    assert_eq!(exit_code(&out), 0, "stderr: {}", stderr_str(&out));

    let xml = stdout_str(&out);
    assert!(!xml.contains('\r'), "macOS plist must use LF line endings");
    assert!(!has_forbidden_xml_control_char(&xml));
    assert!(xml.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>"));
    assert!(xml.contains(
        "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">"
    ));
    assert_eq!(xml.matches("<plist ").count(), 1);
    assert_eq!(xml.matches("</plist>").count(), 1);
    assert_eq!(xml.matches("<array>").count(), 1);
    assert_eq!(xml.matches("</array>").count(), 1);

    let dict_open = xml.matches("<dict>").count();
    let dict_close = xml.matches("</dict>").count();
    assert!(dict_open > 0);
    assert_eq!(dict_open, dict_close);
    assert_eq!(xml.matches("<key>phrase</key>").count(), dict_open);
    assert_eq!(xml.matches("<key>shortcut</key>").count(), dict_open);
    assert!(xml.contains("<string>改竄</string>"));
    assert!(xml.contains("<string>かいざん</string>"));

    // Invalid prefix containing control chars or whitespace must be rejected with exit 2.
    for bad_prefix in ["\x07", "a b", "pre\tfix"] {
        let bad = run_honji(
            dir.path(),
            &["export", "ime", "--target", "macos", "--prefix", bad_prefix],
        );
        assert_eq!(
            exit_code(&bad),
            2,
            "prefix {:?} should fail with exit 2",
            bad_prefix
        );
    }

    // Extra dictionary with XML special chars or control characters must never produce malformed XML.
    dir.write(
        "extra.toml",
        "schema_version = 1\n\n[meta]\ntier = \"tier1\"\ndescription = \"xml safety\"\n\n[[rules]]\nid = \"xml-escape\"\norigin = \"custom\"\npattern = \"きごう\"\nfix = \"suggest\"\npos = \"noun\"\nsuggestions = [{ text = \"A&B<C\", reading = \"きごう\" }]\nnote = \"制御\u{0007}文字\t除去\"\nnote_status = \"verified\"\n",
    );
    let cfg = dir.write("honji.toml", "extra_dictionaries = [\"./extra.toml\"]\n");
    let custom_out = run_honji(
        dir.path(),
        &[
            "export",
            "ime",
            "--target",
            "macos",
            "--config",
            cfg.to_str().unwrap(),
        ],
    );
    if exit_code(&custom_out) == 0 {
        let custom_xml = stdout_str(&custom_out);
        assert!(!has_forbidden_xml_control_char(&custom_xml));
        assert!(custom_xml.contains("<string>A&amp;B&lt;C</string>"));
    } else {
        assert_eq!(exit_code(&custom_out), 2);
    }
}

#[test]
fn ime_export_macos_text_produces_valid_dictionary_lines() {
    let dir = TempDir::new("ime-macos-text");
    let out = run_honji(dir.path(), &["export", "ime", "--target", "macos-text"]);
    assert_eq!(exit_code(&out), 0, "stderr: {}", stderr_str(&out));

    let text = stdout_str(&out);
    assert!(!text.is_empty());
    assert!(!has_forbidden_xml_control_char(&text));
    assert!(
        text.lines()
            .any(|line| line.contains("かいざん") && line.contains("改竄") && line.contains(',')),
        "expected comma-delimited entry for かいざん/改竄, got:\n{text}"
    );
}

#[test]
fn ime_export_google_and_mozc_tsv_contract() {
    let dir = TempDir::new("ime-google");

    let out_google = run_honji(dir.path(), &["export", "ime", "--target", "google"]);
    let out_mozc = run_honji(dir.path(), &["export", "ime", "--target", "mozc"]);
    assert_eq!(exit_code(&out_google), 0, "stderr: {}", stderr_str(&out_google));
    assert_eq!(exit_code(&out_mozc), 0, "stderr: {}", stderr_str(&out_mozc));
    assert_eq!(out_google.stdout, out_mozc.stdout);
    assert!(!out_google.stdout.starts_with(&[0xEF, 0xBB, 0xBF]));

    let tsv = stdout_str(&out_google);
    assert!(!tsv.contains('\r'));
    let rows: Vec<Vec<&str>> = tsv
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.split('\t').collect())
        .collect();
    assert!(!rows.is_empty());
    for cols in &rows {
        assert_eq!(cols.len(), 4, "expected 4 TSV columns in {:?}", cols);
    }
    assert!(rows.iter().any(|c| {
        c[0] == "かいざん" && c[1] == "改竄" && c[2] == "名詞サ変" && c[3].starts_with("[honji] ")
    }));

    // Tier 3 includes pos = "verb" (benjiru); v1 must warn and skip verbs.
    let out_tier3 = run_honji(
        dir.path(),
        &["export", "ime", "--target", "google", "--tier", "tier3"],
    );
    assert_eq!(exit_code(&out_tier3), 0, "stderr: {}", stderr_str(&out_tier3));
    let tsv_tier3 = stdout_str(&out_tier3);
    assert!(!tsv_tier3.contains("辨じ"));
    assert!(!tsv_tier3.contains("辯じ"));
    let err_tier3 = stderr_str(&out_tier3);
    assert!(
        err_tier3.contains("verb") || err_tier3.contains("benjiru"),
        "expected stderr warning when skipping verb entry, got: {err_tier3}"
    );

    // --suggest-only maps all POS columns to サジェストのみ.
    let out_suggest = run_honji(
        dir.path(),
        &["export", "ime", "--target", "google", "--suggest-only"],
    );
    assert_eq!(exit_code(&out_suggest), 0);
    for line in stdout_str(&out_suggest)
        .lines()
        .filter(|l| !l.trim().is_empty())
    {
        let cols: Vec<&str> = line.split('\t').collect();
        assert_eq!(cols.len(), 4);
        assert_eq!(cols[2], "サジェストのみ");
    }

    // --no-comment-prefix omits "[honji] ".
    let out_no_prefix = run_honji(
        dir.path(),
        &[
            "export",
            "ime",
            "--target",
            "mozc",
            "--no-comment-prefix",
        ],
    );
    assert_eq!(exit_code(&out_no_prefix), 0);
    for line in stdout_str(&out_no_prefix)
        .lines()
        .filter(|l| !l.trim().is_empty())
    {
        let cols: Vec<&str> = line.split('\t').collect();
        assert_eq!(cols.len(), 4);
        assert!(!cols[3].starts_with("[honji] "));
    }
}

#[test]
fn ime_export_skk_prefix_validation_escaping_and_euc_jp() {
    let dir = TempDir::new("ime-skk");

    // Forbidden SKK prefixes must fail with exit 2.
    for bad_prefix in [";", ">", "a", ";pre", "pre/fix", "pre fix", "prea"] {
        let bad = run_honji(
            dir.path(),
            &["export", "ime", "--target", "skk", "--prefix", bad_prefix],
        );
        assert_eq!(
            exit_code(&bad),
            2,
            "expected exit 2 for SKK --prefix {:?}, stdout={}, stderr={}",
            bad_prefix,
            stdout_str(&bad),
            stderr_str(&bad)
        );
    }

    // Escaping '/' and ';' in candidate (ddskk concat) and note (full-width ／ and ；).
    dir.write(
        "skk_extra.toml",
        r#"schema_version = 1

[meta]
tier = "tier1"
description = "skk escape"

[[rules]]
id = "skk-escape"
origin = "custom"
pattern = "てすと"
fix = "suggest"
pos = "noun"
suggestions = [{ text = "正/字;案", reading = "てすと" }]
note = "注釈/1;2"
note_status = "verified"
"#,
    );
    let cfg = dir.write("honji.toml", "extra_dictionaries = [\"./skk_extra.toml\"]\n");
    let out_utf8 = run_honji(
        dir.path(),
        &[
            "export",
            "ime",
            "--target",
            "skk",
            "--config",
            cfg.to_str().unwrap(),
        ],
    );
    assert_eq!(exit_code(&out_utf8), 0, "stderr: {}", stderr_str(&out_utf8));
    let skk_text = stdout_str(&out_utf8);
    assert!(skk_text.starts_with(";; -*- mode: fundamental; coding: utf-8 -*-"));
    assert!(skk_text.ends_with('\n'));
    assert!(skk_text.contains(";; okuri-ari entries."));
    assert!(skk_text.contains(";; okuri-nasi entries."));

    let entry_line = skk_text
        .lines()
        .find(|l| l.starts_with("てすと "))
        .expect("expected entry line for てすと");
    assert!(
        entry_line.contains("(concat \"正\\057字\\073案\")"),
        "expected ddskk concat escaping in candidate, got: {entry_line}"
    );
    assert!(
        entry_line.contains("注釈／1；2"),
        "expected full-width slash/semicolon in SKK annotation, got: {entry_line}"
    );

    // EUC-JP encoding: valid EUC-JP bytes, skips non-JIS X 0208 candidates like 𠮟責 with warning.
    let out_euc = run_honji(
        dir.path(),
        &["export", "ime", "--target", "skk", "--encoding", "euc-jp"],
    );
    assert_eq!(exit_code(&out_euc), 0, "stderr: {}", stderr_str(&out_euc));
    let (decoded, _, had_errors) = EUC_JP.decode(&out_euc.stdout);
    assert!(!had_errors, "SKK EUC-JP output contained invalid EUC-JP bytes");
    assert!(decoded.contains("coding: euc-jp"));
    assert!(decoded.contains("かいざん "));
    assert!(!decoded.contains("𠮟責"));
    assert!(
        !stderr_str(&out_euc).trim().is_empty(),
        "expected warning on stderr when skipping non-JIS X 0208 characters"
    );
}

#[test]
fn ime_export_msime_utf16le_bom_crlf_and_header() {
    let dir = TempDir::new("ime-msime");
    let out = run_honji(dir.path(), &["export", "ime", "--target", "msime"]);
    assert_eq!(exit_code(&out), 0, "stderr: {}", stderr_str(&out));

    let bytes = &out.stdout;
    assert!(bytes.len() >= 4, "MS-IME output unexpectedly short");
    assert_eq!(&bytes[..2], &[0xFF, 0xFE], "missing UTF-16LE BOM");
    let payload = &bytes[2..];
    assert_eq!(payload.len() % 2, 0, "UTF-16LE byte length must be even");

    let (chunks, rem) = payload.as_chunks::<2>();
    assert!(rem.is_empty());
    let units: Vec<u16> = chunks
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    let text = String::from_utf16(&units).expect("valid UTF-16LE payload");
    assert!(text.starts_with("!Microsoft IME Dictionary Tool\r\n"));
    assert!(text.ends_with("\r\n"));
    // Every LF must be preceded by CR (strict CRLF).
    for (idx, b) in text.as_bytes().iter().enumerate() {
        if *b == b'\n' {
            assert!(
                idx > 0 && text.as_bytes()[idx - 1] == b'\r',
                "bare LF found at byte {idx}"
            );
        }
    }
    assert!(text.contains("かいざん\t改竄\tさ変名詞"));
}

fn send_lsp_message(stdin: &mut impl Write, msg: &Value) {
    let body = serde_json::to_string(msg).expect("serialize LSP JSON");
    write!(stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body)
        .expect("write LSP frame");
    stdin.flush().expect("flush LSP frame");
}

fn read_lsp_message(reader: &mut BufReader<ChildStdout>) -> Value {
    let mut content_length: Option<usize> = None;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).expect("read LSP header line");
        assert!(n > 0, "unexpected EOF while reading LSP headers");
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, val)) = trimmed.split_once(':')
            && name.eq_ignore_ascii_case("Content-Length")
        {
            content_length = Some(val.trim().parse().expect("valid Content-Length"));
        }
    }
    let len = content_length.expect("missing Content-Length header");
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).expect("read LSP JSON payload");
    serde_json::from_slice(&buf).expect("valid JSON-RPC payload")
}

fn wait_for_response(
    stdin: &mut impl Write,
    reader: &mut BufReader<ChildStdout>,
    expected_id: i64,
) -> (Value, Vec<Value>) {
    let mut notifications = Vec::new();
    loop {
        let msg = read_lsp_message(reader);
        if let Some(id) = msg.get("id").and_then(Value::as_i64) {
            if msg.get("method").is_some() {
                // Reply politely to any server-to-client request (e.g. registerCapability).
                send_lsp_message(
                    stdin,
                    &json!({ "jsonrpc": "2.0", "id": id, "result": Value::Null }),
                );
                continue;
            }
            if id == expected_id {
                return (msg, notifications);
            }
        } else {
            notifications.push(msg);
        }
    }
}

fn wait_for_publish_diagnostics(
    stdin: &mut impl Write,
    reader: &mut BufReader<ChildStdout>,
    target_uri: &str,
    buffered: &mut Vec<Value>,
) -> Value {
    if let Some(pos) = buffered.iter().position(|m| {
        m.get("method").and_then(Value::as_str) == Some("textDocument/publishDiagnostics")
            && m["params"]["uri"].as_str() == Some(target_uri)
    }) {
        return buffered.remove(pos);
    }
    loop {
        let msg = read_lsp_message(reader);
        if let Some(id) = msg.get("id").and_then(Value::as_i64)
            && msg.get("method").is_some()
        {
            send_lsp_message(
                stdin,
                &json!({ "jsonrpc": "2.0", "id": id, "result": Value::Null }),
            );
            continue;
        }
        if msg.get("method").and_then(Value::as_str) == Some("textDocument/publishDiagnostics")
            && msg["params"]["uri"].as_str() == Some(target_uri)
        {
            return msg;
        }
        buffered.push(msg);
    }
}

fn extract_edits_for_uri(workspace_edit: &Value, uri: &str) -> Vec<Value> {
    if let Some(changes) = workspace_edit.get("changes").and_then(Value::as_object)
        && let Some(arr) = changes.get(uri).and_then(Value::as_array)
    {
        return arr.clone();
    }
    if let Some(doc_changes) = workspace_edit
        .get("documentChanges")
        .and_then(Value::as_array)
    {
        for dc in doc_changes {
            if dc["textDocument"]["uri"].as_str() == Some(uri)
                && let Some(edits) = dc["edits"].as_array()
            {
                return edits.clone();
            }
        }
    }
    Vec::new()
}

#[test]
fn lsp_stdio_full_lifecycle() {
    let dir = TempDir::new("lsp");
    let doc_path = dir.write("sample.md", "公文書を改ざんし、き損を防ぐ。\n");
    let doc_uri = file_uri(&doc_path);
    let root_uri = file_uri(dir.path());

    let mut child = Command::new(honji_bin())
        .arg("lsp")
        .current_dir(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn honji lsp");

    let mut stdin = child.stdin.take().expect("lsp stdin");
    let stdout = child.stdout.take().expect("lsp stdout");
    let mut reader = BufReader::new(stdout);
    let mut notifications = Vec::new();

    // 1. initialize
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "processId": Value::Null,
                "rootUri": root_uri,
                "capabilities": {
                    "general": {
                        "positionEncodings": ["utf-16"]
                    },
                    "workspace": {
                        "workspaceEdit": {
                            "documentChanges": true
                        }
                    },
                    "textDocument": {
                        "codeAction": {
                            "codeActionLiteralSupport": {
                                "codeActionKind": {
                                    "valueSet": ["quickfix", "source.fixAll", "source.fixAll.honji"]
                                }
                            }
                        }
                    }
                }
            }
        }),
    );

    let (init_resp, mut init_notes) = wait_for_response(&mut stdin, &mut reader, 1);
    notifications.append(&mut init_notes);
    assert!(init_resp.get("error").is_none(), "init error: {init_resp}");
    let caps = &init_resp["result"]["capabilities"];
    assert_eq!(caps["positionEncoding"], "utf-16");
    let sync_kind = caps["textDocumentSync"]
        .as_i64()
        .or_else(|| caps["textDocumentSync"]["change"].as_i64())
        .expect("textDocumentSync capability");
    assert_eq!(sync_kind, 1, "expected TextDocumentSyncKind::FULL (1)");
    assert!(caps["codeActionProvider"].is_boolean() || caps["codeActionProvider"].is_object());
    assert!(caps["hoverProvider"].is_boolean() || caps["hoverProvider"].is_object());

    // 2. initialized
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "method": "initialized",
            "params": {}
        }),
    );

    // 3. didOpen -> publishDiagnostics
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": {
                "textDocument": {
                    "uri": doc_uri,
                    "languageId": "markdown",
                    "version": 1,
                    "text": "公文書を改ざんし、き損を防ぐ。\n"
                }
            }
        }),
    );

    let pub_open = wait_for_publish_diagnostics(&mut stdin, &mut reader, &doc_uri, &mut notifications);
    let diags = pub_open["params"]["diagnostics"]
        .as_array()
        .expect("diagnostics array");
    assert_eq!(diags.len(), 2, "expected 2 diagnostics, got: {pub_open}");
    for d in diags {
        assert_eq!(d["source"], "honji");
    }
    let kaizan_diag = diags
        .iter()
        .find(|d| d["code"] == "kaizan")
        .expect("kaizan diagnostic")
        .clone();
    assert_eq!(kaizan_diag["range"]["start"]["line"], 0);
    assert_eq!(kaizan_diag["range"]["start"]["character"], 4);
    assert_eq!(kaizan_diag["range"]["end"]["line"], 0);
    assert_eq!(kaizan_diag["range"]["end"]["character"], 7);

    // 4a. codeAction (quickfix on kaizan)
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "textDocument/codeAction",
            "params": {
                "textDocument": { "uri": doc_uri },
                "range": kaizan_diag["range"],
                "context": {
                    "diagnostics": [kaizan_diag]
                }
            }
        }),
    );
    let (ca_resp, mut ca_notes) = wait_for_response(&mut stdin, &mut reader, 2);
    notifications.append(&mut ca_notes);
    let actions = ca_resp["result"].as_array().expect("codeAction array");
    let quickfix = actions
        .iter()
        .find(|a| {
            a["kind"] == "quickfix"
                && a["title"]
                    .as_str()
                    .map(|t| t.contains("改竄"))
                    .unwrap_or(false)
        })
        .expect("expected quickfix action for 改竄");
    assert_eq!(quickfix["isPreferred"], true);
    let qf_edits = extract_edits_for_uri(&quickfix["edit"], &doc_uri);
    assert_eq!(qf_edits.len(), 1);
    assert_eq!(qf_edits[0]["newText"], "改竄");

    // 4b. codeAction (source.fixAll.honji applies only safe fixes)
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "textDocument/codeAction",
            "params": {
                "textDocument": { "uri": doc_uri },
                "range": {
                    "start": { "line": 0, "character": 0 },
                    "end": { "line": 1, "character": 0 }
                },
                "context": {
                    "diagnostics": diags,
                    "only": ["source.fixAll.honji"]
                }
            }
        }),
    );
    let (fixall_resp, mut fa_notes) = wait_for_response(&mut stdin, &mut reader, 3);
    notifications.append(&mut fa_notes);
    let fixall_actions = fixall_resp["result"].as_array().expect("fixAll array");
    let fixall = fixall_actions
        .iter()
        .find(|a| a["kind"] == "source.fixAll.honji")
        .expect("expected source.fixAll.honji action");
    let fa_edits = extract_edits_for_uri(&fixall["edit"], &doc_uri);
    assert_eq!(fa_edits.len(), 1, "fixAll must only apply safe fixes");
    assert_eq!(fa_edits[0]["newText"], "改竄");

    // 5. hover
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "textDocument/hover",
            "params": {
                "textDocument": { "uri": doc_uri },
                "position": { "line": 0, "character": 5 }
            }
        }),
    );
    let (hover_resp, mut hover_notes) = wait_for_response(&mut stdin, &mut reader, 4);
    notifications.append(&mut hover_notes);
    let hover = &hover_resp["result"];
    assert!(!hover.is_null(), "expected hover response");
    let hover_text = hover["contents"]["value"]
        .as_str()
        .or_else(|| hover["contents"].as_str())
        .expect("hover contents");
    assert!(hover_text.contains("kaizan"), "hover: {hover_text}");
    assert!(hover_text.contains("改竄"), "hover: {hover_text}");

    // 6. didClose -> empty publishDiagnostics
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didClose",
            "params": {
                "textDocument": { "uri": doc_uri }
            }
        }),
    );
    let pub_close = wait_for_publish_diagnostics(&mut stdin, &mut reader, &doc_uri, &mut notifications);
    assert_eq!(
        pub_close["params"]["diagnostics"]
            .as_array()
            .expect("empty diagnostics array")
            .len(),
        0
    );

    // 7. shutdown -> 8. exit
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "shutdown",
            "params": Value::Null
        }),
    );
    let (shutdown_resp, _) = wait_for_response(&mut stdin, &mut reader, 5);
    assert!(shutdown_resp.get("error").is_none());

    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "method": "exit",
            "params": Value::Null
        }),
    );
    drop(stdin);

    let status = child.wait().expect("wait for lsp exit");
    assert!(status.success(), "LSP exited with status: {status}");
}
