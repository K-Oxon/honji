use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdout, Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::Duration;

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

    // Extra dictionary with XML special chars must succeed with exit 0 and escape XML entities.
    dir.write(
        "extra.toml",
        "schema_version = 1\n\n[meta]\ntier = \"tier1\"\ndescription = \"xml safety\"\n\n[[rules]]\nid = \"xml-escape\"\norigin = \"custom\"\npattern = \"きごう\"\nfix = \"suggest\"\npos = \"noun\"\nsuggestions = [{ text = \"A&B<C\", reading = \"きごう\" }]\nnote = \"XML特殊文字のエスケープ\"\nnote_status = \"verified\"\n",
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
    assert_eq!(
        exit_code(&custom_out),
        0,
        "stderr: {}",
        stderr_str(&custom_out)
    );
    let custom_xml = stdout_str(&custom_out);
    assert!(!has_forbidden_xml_control_char(&custom_xml));
    assert!(custom_xml.contains("<string>A&amp;B&lt;C</string>"));
    assert!(custom_xml.contains("<string>きごう</string>"));

    // Invalid TOML containing a raw control character must be rejected with exit 2.
    dir.write(
        "bad_ctrl.toml",
        "schema_version = 1\n\n[meta]\ntier = \"tier1\"\ndescription = \"bad\"\n\n[[rules]]\nid = \"bad-ctrl\"\norigin = \"custom\"\npattern = \"きごう\"\nfix = \"suggest\"\npos = \"noun\"\nsuggestions = [{ text = \"ABC\", reading = \"きごう\" }]\nnote = \"制御\u{0007}文字\"\nnote_status = \"verified\"\n",
    );
    let bad_cfg = dir.write("bad_honji.toml", "extra_dictionaries = [\"./bad_ctrl.toml\"]\n");
    let bad_out = run_honji(
        dir.path(),
        &[
            "export",
            "ime",
            "--target",
            "macos",
            "--config",
            bad_cfg.to_str().unwrap(),
        ],
    );
    assert_eq!(exit_code(&bad_out), 2);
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

#[test]
fn ime_export_atomic_output_and_msime_prefix_guard() {
    let dir = TempDir::new("ime-output-msime");
    let out_file = dir.path().join("msime.txt");

    let stdout_res = run_honji(dir.path(), &["export", "ime", "--target", "msime"]);
    assert_eq!(exit_code(&stdout_res), 0);

    let file_res = run_honji(
        dir.path(),
        &[
            "export",
            "ime",
            "--target",
            "msime",
            "--output",
            out_file.to_str().unwrap(),
        ],
    );
    assert_eq!(exit_code(&file_res), 0, "stderr: {}", stderr_str(&file_res));
    assert_eq!(fs::read(&out_file).unwrap(), stdout_res.stdout);

    for entry in fs::read_dir(dir.path()).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        assert!(!name.starts_with(".honji-tmp-"), "leftover temp file: {name}");
    }

    let bad_msime = run_honji(
        dir.path(),
        &["export", "ime", "--target", "msime", "--prefix", "!"],
    );
    assert_eq!(exit_code(&bad_msime), 2);
}

#[test]
fn ime_export_skk_paren_literal_and_euc_jp_roundtrip() {
    let dir = TempDir::new("ime-skk-safety");
    dir.write(
        "extra.toml",
        r#"schema_version = 1

[meta]
tier = "tier1"
description = "skk paren and yen"

[[rules]]
id = "skk-paren"
origin = "custom"
pattern = "かり"
fix = "suggest"
pos = "noun"
suggestions = [{ text = "(仮)", reading = "かり" }]
note = "丸括弧候補"
note_status = "verified"

[[rules]]
id = "skk-yen"
origin = "custom"
pattern = "えん"
fix = "suggest"
pos = "noun"
suggestions = [{ text = "¥100", reading = "えん" }]
note = "円記号"
note_status = "verified"
"#,
    );
    let cfg = dir.write("honji.toml", "extra_dictionaries = [\"./extra.toml\"]\n");

    let utf8_out = run_honji(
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
    assert_eq!(exit_code(&utf8_out), 0, "stderr: {}", stderr_str(&utf8_out));
    let skk_utf8 = stdout_str(&utf8_out);
    assert!(
        skk_utf8.contains("かり /(concat \"(仮)\");丸括弧候補/\n"),
        "expected (concat \"(仮)\") in SKK output:\n{skk_utf8}"
    );

    // `--encoding euc-jp --prefix ¥` must be rejected because U+00A5 -> 0x5C is lossy in EUC-JP.
    let bad_prefix = run_honji(
        dir.path(),
        &[
            "export",
            "ime",
            "--target",
            "skk",
            "--encoding",
            "euc-jp",
            "--prefix",
            "¥",
        ],
    );
    assert_eq!(exit_code(&bad_prefix), 2);

    // Extra entry containing `¥100` must be skipped with warning under `--encoding euc-jp`.
    let euc_out = run_honji(
        dir.path(),
        &[
            "export",
            "ime",
            "--target",
            "skk",
            "--encoding",
            "euc-jp",
            "--config",
            cfg.to_str().unwrap(),
        ],
    );
    assert_eq!(exit_code(&euc_out), 0, "stderr: {}", stderr_str(&euc_out));
    let (decoded, _, had_err) = EUC_JP.decode(&euc_out.stdout);
    assert!(!had_err);
    assert!(
        !decoded.contains("えん /\\100"),
        "lossy EUC-JP entry leaked: {decoded}"
    );
    assert!(
        stderr_str(&euc_out).contains("EUC-JP"),
        "expected EUC-JP skip warning on stderr: {}",
        stderr_str(&euc_out)
    );
}

#[test]
fn ime_export_mozc_and_macos_text_limits_and_quoting() {
    let dir = TempDir::new("ime-limits");
    let long_note = "あ".repeat(120); // 360 UTF-8 bytes > 300-byte Mozc limit
    let toml = format!(
        r#"schema_version = 1

[meta]
tier = "tier1"
description = "limits"

[[rules]]
id = "long-note"
origin = "custom"
pattern = "てすと"
fix = "suggest"
pos = "noun"
suggestions = [{{ text = "hello world", reading = "てすと" }}]
note = "{long_note}"
note_status = "verified"
"#
    );
    dir.write("extra.toml", toml);
    let cfg = dir.write("honji.toml", "extra_dictionaries = [\"./extra.toml\"]\n");

    // 1. Mozc comment must stay <= 300 UTF-8 bytes.
    let mozc_out = run_honji(
        dir.path(),
        &[
            "export",
            "ime",
            "--target",
            "mozc",
            "--config",
            cfg.to_str().unwrap(),
        ],
    );
    assert_eq!(exit_code(&mozc_out), 0, "stderr: {}", stderr_str(&mozc_out));
    for line in stdout_str(&mozc_out).lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        assert_eq!(cols.len(), 4);
        assert!(cols[0].len() <= 300);
        assert!(cols[1].len() <= 300);
        assert!(
            cols[3].len() <= 300,
            "Mozc comment exceeded 300 UTF-8 bytes ({}): {}",
            cols[3].len(),
            cols[3]
        );
    }

    // 2. Mozc 100-hiragana prefix (> 300 bytes) warns and emits 0 over-limit rows.
    let mozc_prefix = "あ".repeat(100);
    let mozc_pref_out = run_honji(
        dir.path(),
        &[
            "export",
            "ime",
            "--target",
            "mozc",
            "--prefix",
            &mozc_prefix,
        ],
    );
    assert_eq!(exit_code(&mozc_pref_out), 0);
    assert!(stdout_str(&mozc_pref_out).trim().is_empty());
    assert!(
        stderr_str(&mozc_pref_out).contains("300-byte"),
        "expected omission warning: {}",
        stderr_str(&mozc_pref_out)
    );

    // 3. macOS text quotes ASCII spaces and omits readings > 32 chars with warning.
    let mac_out = run_honji(
        dir.path(),
        &[
            "export",
            "ime",
            "--target",
            "macos-text",
            "--config",
            cfg.to_str().unwrap(),
        ],
    );
    assert_eq!(exit_code(&mac_out), 0);
    let mac_text = stdout_str(&mac_out);
    assert!(
        mac_text.contains("てすと,\"hello world\",普通名詞\n"),
        "expected quoted space in macOS text:\n{mac_text}"
    );
    for line in mac_text.lines() {
        assert!(line.chars().count() <= 127);
    }

    let mac_prefix = "あ".repeat(32);
    let mac_pref_out = run_honji(
        dir.path(),
        &[
            "export",
            "ime",
            "--target",
            "macos-text",
            "--prefix",
            &mac_prefix,
        ],
    );
    assert_eq!(exit_code(&mac_pref_out), 0);
    assert!(stdout_str(&mac_pref_out).trim().is_empty());
    assert!(
        stderr_str(&mac_pref_out).contains("32-character"),
        "expected macOS text omission warning: {}",
        stderr_str(&mac_pref_out)
    );
}

struct LspMessageStream {
    rx: mpsc::Receiver<Result<Value, String>>,
}

impl LspMessageStream {
    fn new(stdout: ChildStdout) -> Self {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut content_length: Option<usize> = None;
                loop {
                    let mut line = String::new();
                    match reader.read_line(&mut line) {
                        Ok(0) => {
                            let _ = tx.send(Err("unexpected EOF while reading LSP headers".to_owned()));
                            return;
                        }
                        Ok(_) => {}
                        Err(e) => {
                            let _ = tx.send(Err(format!("read LSP header error: {e}")));
                            return;
                        }
                    }
                    let trimmed = line.trim_end_matches(['\r', '\n']);
                    if trimmed.is_empty() {
                        break;
                    }
                    if let Some((name, val)) = trimmed.split_once(':')
                        && name.eq_ignore_ascii_case("Content-Length")
                    {
                        content_length = val.trim().parse().ok();
                    }
                }
                let Some(len) = content_length else {
                    let _ = tx.send(Err("missing Content-Length header".to_owned()));
                    return;
                };
                let mut buf = vec![0u8; len];
                if let Err(e) = reader.read_exact(&mut buf) {
                    let _ = tx.send(Err(format!("read LSP body error: {e}")));
                    return;
                }
                match serde_json::from_slice(&buf) {
                    Ok(v) => {
                        if tx.send(Ok(v)).is_err() {
                            return;
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(Err(format!("invalid LSP JSON: {e}")));
                        return;
                    }
                }
            }
        });
        Self { rx }
    }

    fn recv_timeout(&self, timeout: Duration) -> Option<Value> {
        match self.rx.recv_timeout(timeout) {
            Ok(Ok(v)) => Some(v),
            Ok(Err(err)) => panic!("LSP reader failed: {err}"),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                panic!("LSP reader channel disconnected")
            }
        }
    }

    fn recv(&self) -> Value {
        self.recv_timeout(Duration::from_secs(10))
            .expect("timed out waiting for LSP message")
    }
}

fn send_lsp_message(stdin: &mut impl Write, msg: &Value) {
    let body = serde_json::to_string(msg).expect("serialize LSP JSON");
    write!(stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body)
        .expect("write LSP frame");
    stdin.flush().expect("flush LSP frame");
}

fn wait_for_response(
    stdin: &mut impl Write,
    stream: &LspMessageStream,
    expected_id: i64,
) -> (Value, Vec<Value>) {
    let mut notifications = Vec::new();
    loop {
        let msg = stream.recv();
        if let Some(id) = msg.get("id").and_then(Value::as_i64) {
            if msg.get("method").is_some() {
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
    stream: &LspMessageStream,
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
        let msg = stream.recv();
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

fn extract_edits_for_uri(
    workspace_edit: &Value,
    uri: &str,
    expected_version: i64,
) -> Vec<Value> {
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
            if dc["textDocument"]["uri"].as_str() == Some(uri) {
                assert_eq!(
                    dc["textDocument"]["version"].as_i64(),
                    Some(expected_version),
                    "workspaceEdit version mismatch: {dc}"
                );
                if let Some(edits) = dc["edits"].as_array() {
                    return edits.clone();
                }
            }
        }
    }
    Vec::new()
}

fn utf16_pos_to_byte_offset(text: &str, line: usize, character: usize) -> usize {
    let mut idx = 0usize;
    for (cur_line, seg) in text.split_inclusive('\n').enumerate() {
        if cur_line == line {
            let mut u16_col = 0usize;
            for (rel, ch) in seg.char_indices() {
                if u16_col >= character {
                    return idx + rel;
                }
                u16_col += ch.len_utf16();
            }
            return idx + seg.len();
        }
        idx += seg.len();
    }
    text.len()
}

fn apply_lsp_edits(text: &str, edits: &[Value]) -> String {
    let mut byte_edits: Vec<(usize, usize, &str)> = edits
        .iter()
        .map(|e| {
            let s = utf16_pos_to_byte_offset(
                text,
                e["range"]["start"]["line"].as_u64().unwrap() as usize,
                e["range"]["start"]["character"].as_u64().unwrap() as usize,
            );
            let en = utf16_pos_to_byte_offset(
                text,
                e["range"]["end"]["line"].as_u64().unwrap() as usize,
                e["range"]["end"]["character"].as_u64().unwrap() as usize,
            );
            (s, en, e["newText"].as_str().unwrap())
        })
        .collect();
    byte_edits.sort_by_key(|(s, e, _)| (*s, *e));
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    for (s, e, rep) in byte_edits {
        assert!(s >= cursor && s <= e && e <= text.len());
        out.push_str(&text[cursor..s]);
        out.push_str(rep);
        cursor = e;
    }
    out.push_str(&text[cursor..]);
    out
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
    let stream = LspMessageStream::new(stdout);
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

    let (init_resp, mut init_notes) = wait_for_response(&mut stdin, &stream, 1);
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

    let pub_open = wait_for_publish_diagnostics(&mut stdin, &stream, &doc_uri, &mut notifications);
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
    let (ca_resp, mut ca_notes) = wait_for_response(&mut stdin, &stream, 2);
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
    let qf_edits = extract_edits_for_uri(&quickfix["edit"], &doc_uri, 1);
    assert_eq!(qf_edits.len(), 1);
    assert_eq!(qf_edits[0]["newText"], "改竄");
    assert_eq!(
        apply_lsp_edits("公文書を改ざんし、き損を防ぐ。\n", &qf_edits),
        "公文書を改竄し、き損を防ぐ。\n"
    );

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
    let (fixall_resp, mut fa_notes) = wait_for_response(&mut stdin, &stream, 3);
    notifications.append(&mut fa_notes);
    let fixall_actions = fixall_resp["result"].as_array().expect("fixAll array");
    let fixall = fixall_actions
        .iter()
        .find(|a| a["kind"] == "source.fixAll.honji")
        .expect("expected source.fixAll.honji action");
    let fa_edits = extract_edits_for_uri(&fixall["edit"], &doc_uri, 1);
    assert_eq!(fa_edits.len(), 1, "fixAll must only apply safe fixes");
    assert_eq!(fa_edits[0]["newText"], "改竄");
    assert_eq!(
        apply_lsp_edits("公文書を改ざんし、き損を防ぐ。\n", &fa_edits),
        "公文書を改竄し、き損を防ぐ。\n"
    );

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
    let (hover_resp, mut hover_notes) = wait_for_response(&mut stdin, &stream, 4);
    notifications.append(&mut hover_notes);
    let hover = &hover_resp["result"];
    assert!(!hover.is_null(), "expected hover response");
    let hover_text = hover["contents"]["value"]
        .as_str()
        .or_else(|| hover["contents"].as_str())
        .expect("hover contents");
    assert!(hover_text.contains("kaizan"), "hover: {hover_text}");
    assert!(hover_text.contains("改竄"), "hover: {hover_text}");

    // 5b. hover at exclusive end [4, 7) -> character 7 must return null.
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 14,
            "method": "textDocument/hover",
            "params": {
                "textDocument": { "uri": doc_uri },
                "position": { "line": 0, "character": 7 }
            }
        }),
    );
    let (hover_end_resp, mut hover_end_notes) = wait_for_response(&mut stdin, &stream, 14);
    notifications.append(&mut hover_end_notes);
    assert!(
        hover_end_resp["result"].is_null(),
        "hover at exclusive end must be null: {hover_end_resp}"
    );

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
    let pub_close = wait_for_publish_diagnostics(&mut stdin, &stream, &doc_uri, &mut notifications);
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
    let (shutdown_resp, _) = wait_for_response(&mut stdin, &stream, 5);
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

fn spawn_lsp_and_init(
    cwd: &Path,
    extra_args: &[&str],
) -> (
    std::process::Child,
    std::process::ChildStdin,
    LspMessageStream,
    Vec<Value>,
) {
    let mut cmd = Command::new(honji_bin());
    cmd.arg("lsp")
        .args(extra_args)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("spawn honji lsp");
    let mut stdin = child.stdin.take().expect("lsp stdin");
    let stdout = child.stdout.take().expect("lsp stdout");
    let stream = LspMessageStream::new(stdout);
    let root_uri = file_uri(cwd);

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
                    "general": { "positionEncodings": ["utf-16"] },
                    "workspace": { "workspaceEdit": { "documentChanges": true } }
                }
            }
        }),
    );
    let (init_resp, notes) = wait_for_response(&mut stdin, &stream, 1);
    assert!(init_resp.get("error").is_none());
    send_lsp_message(
        &mut stdin,
        &json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }),
    );
    (child, stdin, stream, notes)
}

#[test]
fn lsp_cli_stdin_parity_for_excludes_untrusted_extra_and_non_idempotent() {
    let dir = TempDir::new("lsp-parity");
    dir.write(
        "extra.toml",
        r#"schema_version = 1

[meta]
tier = "tier1"
description = "parity"

[[rules]]
id = "step-a-to-b"
origin = "custom"
pattern = "A"
fix = "safe"
pos = "noun"
suggestions = [{ text = "B", reading = "びー" }]
note = "step 1"
note_status = "verified"

[[rules]]
id = "step-xb-to-xc"
origin = "custom"
pattern = "XB"
fix = "safe"
pos = "noun"
suggestions = [{ text = "XC", reading = "しー" }]
note = "step 2"
note_status = "verified"
"#,
    );
    dir.write(
        "honji.toml",
        "exclude_paths = [\"archive/**\"]\nextra_dictionaries = [\"./extra.toml\"]\n",
    );
    let archived = dir.write("archive/a.md", "公文書を改ざんした。\n");
    let nonidem = dir.write("nonidem.txt", "XA");

    // 1. Excluded path across CLI, stdin, and LSP.
    let cli_excl = run_honji(
        dir.path(),
        &["check", "--fix", archived.to_str().unwrap()],
    );
    assert_eq!(exit_code(&cli_excl), 0);
    assert_eq!(fs::read_to_string(&archived).unwrap(), "公文書を改ざんした。\n");

    let stdin_excl = Command::new(honji_bin())
        .current_dir(dir.path())
        .args([
            "check",
            "--fix",
            "-",
            "--stdin-filename",
            "archive/a.md",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .and_then(|mut c| {
            c.stdin
                .take()
                .unwrap()
                .write_all("公文書を改ざんした。\n".as_bytes())?;
            c.wait_with_output()
        })
        .unwrap();
    assert_eq!(exit_code(&stdin_excl), 0);
    assert_eq!(stdout_str(&stdin_excl), "公文書を改ざんした。\n");

    // 2. Untrusted extra dictionary across CLI and LSP.
    let cli_untrusted = run_honji(
        dir.path(),
        &["check", "--fix", nonidem.to_str().unwrap()],
    );
    assert_eq!(exit_code(&cli_untrusted), 1);
    assert_eq!(fs::read_to_string(&nonidem).unwrap(), "XA");

    {
        let (mut child, mut stdin, stream, mut notes) = spawn_lsp_and_init(dir.path(), &[]);
        let arch_uri = file_uri(&archived);
        let nonidem_uri = file_uri(&nonidem);

        send_lsp_message(
            &mut stdin,
            &json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didOpen",
                "params": {
                    "textDocument": {
                        "uri": arch_uri,
                        "languageId": "markdown",
                        "version": 1,
                        "text": "公文書を改ざんした。\n"
                    }
                }
            }),
        );
        let pub_arch = wait_for_publish_diagnostics(&mut stdin, &stream, &arch_uri, &mut notes);
        assert!(pub_arch["params"]["diagnostics"].as_array().unwrap().is_empty());

        send_lsp_message(
            &mut stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "textDocument/codeAction",
                "params": {
                    "textDocument": { "uri": arch_uri },
                    "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 1, "character": 0 } },
                    "context": { "diagnostics": [], "only": ["source.fixAll.honji"] }
                }
            }),
        );
        let (arch_ca, _) = wait_for_response(&mut stdin, &stream, 2);
        assert!(arch_ca["result"].as_array().unwrap().is_empty());

        // Untrusted extra dict in LSP: neither quickfix nor fixAll emits replacement edit.
        send_lsp_message(
            &mut stdin,
            &json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didOpen",
                "params": {
                    "textDocument": {
                        "uri": nonidem_uri,
                        "languageId": "plaintext",
                        "version": 1,
                        "text": "XA"
                    }
                }
            }),
        );
        let pub_ni = wait_for_publish_diagnostics(&mut stdin, &stream, &nonidem_uri, &mut notes);
        let ni_diags = pub_ni["params"]["diagnostics"].as_array().unwrap();
        assert_eq!(ni_diags.len(), 1);

        send_lsp_message(
            &mut stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "textDocument/codeAction",
                "params": {
                    "textDocument": { "uri": nonidem_uri },
                    "range": ni_diags[0]["range"],
                    "context": { "diagnostics": ni_diags }
                }
            }),
        );
        let (untrusted_ca, _) = wait_for_response(&mut stdin, &stream, 3);
        assert!(
            untrusted_ca["result"].as_array().unwrap().is_empty(),
            "untrusted extra dict must not emit quickfix/fixAll: {untrusted_ca}"
        );

        send_lsp_message(
            &mut stdin,
            &json!({ "jsonrpc": "2.0", "id": 9, "method": "shutdown", "params": Value::Null }),
        );
        let _ = wait_for_response(&mut stdin, &stream, 9);
        send_lsp_message(
            &mut stdin,
            &json!({ "jsonrpc": "2.0", "method": "exit", "params": Value::Null }),
        );
        drop(stdin);
        assert!(child.wait().unwrap().success());
    }

    // 3. Trusted extra dictionary with non-idempotent `XA` across CLI, stdin, and LSP.
    let cli_ni = run_honji(
        dir.path(),
        &[
            "check",
            "--fix",
            "--trust-extra-dictionaries",
            nonidem.to_str().unwrap(),
        ],
    );
    assert_eq!(exit_code(&cli_ni), 2);
    assert_eq!(fs::read_to_string(&nonidem).unwrap(), "XA");

    let stdin_ni = Command::new(honji_bin())
        .current_dir(dir.path())
        .args(["check", "--fix", "--trust-extra-dictionaries", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .and_then(|mut c| {
            c.stdin.take().unwrap().write_all(b"XA")?;
            c.wait_with_output()
        })
        .unwrap();
    assert_eq!(exit_code(&stdin_ni), 2);

    {
        let (mut child, mut stdin, stream, mut notes) =
            spawn_lsp_and_init(dir.path(), &["--trust-extra-dictionaries"]);
        let nonidem_uri = file_uri(&nonidem);

        send_lsp_message(
            &mut stdin,
            &json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didOpen",
                "params": {
                    "textDocument": {
                        "uri": nonidem_uri,
                        "languageId": "plaintext",
                        "version": 1,
                        "text": "XA"
                    }
                }
            }),
        );
        let pub_ni = wait_for_publish_diagnostics(&mut stdin, &stream, &nonidem_uri, &mut notes);
        let ni_diags = pub_ni["params"]["diagnostics"].as_array().unwrap();
        assert_eq!(ni_diags.len(), 1);

        send_lsp_message(
            &mut stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "textDocument/codeAction",
                "params": {
                    "textDocument": { "uri": nonidem_uri },
                    "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 2 } },
                    "context": { "diagnostics": ni_diags, "only": ["source.fixAll.honji"] }
                }
            }),
        );
        let (fa_resp, _) = wait_for_response(&mut stdin, &stream, 4);
        assert!(
            fa_resp["result"].as_array().unwrap().is_empty(),
            "source.fixAll.honji must refuse non-idempotent fix: {fa_resp}"
        );

        send_lsp_message(
            &mut stdin,
            &json!({ "jsonrpc": "2.0", "id": 9, "method": "shutdown", "params": Value::Null }),
        );
        let _ = wait_for_response(&mut stdin, &stream, 9);
        send_lsp_message(
            &mut stdin,
            &json!({ "jsonrpc": "2.0", "method": "exit", "params": Value::Null }),
        );
        drop(stdin);
        assert!(child.wait().unwrap().success());
    }
}

#[test]
fn lsp_continuous_changes_pending_close_config_reload_and_missing_data() {
    let dir = TempDir::new("lsp-lifecycle-adv");
    let cfg_path = dir.write("honji.toml", "schema_version = 1\n");
    let orig_mtime = fs::metadata(&cfg_path).unwrap().modified().unwrap();
    let doc_path = dir.write("doc.md", "正常な文章。\n");
    let doc_uri = file_uri(&doc_path);

    let (mut child, mut stdin, stream, mut notes) = spawn_lsp_and_init(dir.path(), &[]);

    // 1. didOpen (v1 clean)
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
                    "text": "正常な文章。\n"
                }
            }
        }),
    );
    let pub_v1 = wait_for_publish_diagnostics(&mut stdin, &stream, &doc_uri, &mut notes);
    assert_eq!(pub_v1["params"]["version"], 1);
    assert!(pub_v1["params"]["diagnostics"].as_array().unwrap().is_empty());

    // 2. Continuous didChange v2 (has error) -> v3 (clean), plus stale out-of-order v2 ignored.
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didChange",
            "params": {
                "textDocument": { "uri": doc_uri, "version": 2 },
                "contentChanges": [{ "text": "公文書を改ざんした。\n" }]
            }
        }),
    );
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didChange",
            "params": {
                "textDocument": { "uri": doc_uri, "version": 3 },
                "contentChanges": [{ "text": "公文書を改竄した。\n" }]
            }
        }),
    );
    // Out-of-order stale v2 after v3 must be ignored.
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didChange",
            "params": {
                "textDocument": { "uri": doc_uri, "version": 2 },
                "contentChanges": [{ "text": "公文書を改ざんした。\n" }]
            }
        }),
    );
    let pub_v3 = wait_for_publish_diagnostics(&mut stdin, &stream, &doc_uri, &mut notes);
    assert_eq!(pub_v3["params"]["version"], 3);
    assert!(pub_v3["params"]["diagnostics"].as_array().unwrap().is_empty());

    // 3. Change to v4 with `改ざん` and verify Quick Fix works when client omits `Diagnostic.data`.
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didChange",
            "params": {
                "textDocument": { "uri": doc_uri, "version": 4 },
                "contentChanges": [{ "text": "公文書を改ざんした。\n" }]
            }
        }),
    );
    let pub_v4 = wait_for_publish_diagnostics(&mut stdin, &stream, &doc_uri, &mut notes);
    assert_eq!(pub_v4["params"]["version"], 4);
    let mut diag_without_data = pub_v4["params"]["diagnostics"][0].clone();
    diag_without_data.as_object_mut().unwrap().remove("data");

    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 20,
            "method": "textDocument/codeAction",
            "params": {
                "textDocument": { "uri": doc_uri },
                "range": diag_without_data["range"],
                "context": { "diagnostics": [diag_without_data.clone()] }
            }
        }),
    );
    let (ca_no_data, _) = wait_for_response(&mut stdin, &stream, 20);
    let qf_list = ca_no_data["result"].as_array().unwrap();
    assert!(
        qf_list
            .iter()
            .any(|a| a["title"].as_str().unwrap().contains("改竄")),
        "Quick Fix must succeed without Diagnostic.data: {ca_no_data}"
    );

    // 4. Modify honji.toml disabling `kaizan` while preserving mtime, then didSave without text change.
    fs::write(&cfg_path, "schema_version = 1\ndisabled_rules = [\"kaizan\"]\n").unwrap();
    let cfg_file = fs::OpenOptions::new().write(true).open(&cfg_path).unwrap();
    cfg_file.set_modified(orig_mtime).unwrap();
    drop(cfg_file);

    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didSave",
            "params": { "textDocument": { "uri": doc_uri } }
        }),
    );
    let pub_saved = wait_for_publish_diagnostics(&mut stdin, &stream, &doc_uri, &mut notes);
    assert!(
        pub_saved["params"]["diagnostics"]
            .as_array()
            .unwrap()
            .is_empty(),
        "reloaded config with preserved mtime must disable kaizan: {pub_saved}"
    );

    // Querying Quick Fix with stale diagnostic from before reload must return no kaizan actions.
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 21,
            "method": "textDocument/codeAction",
            "params": {
                "textDocument": { "uri": doc_uri },
                "range": diag_without_data["range"],
                "context": { "diagnostics": [pub_v4["params"]["diagnostics"][0].clone()] }
            }
        }),
    );
    let (ca_stale, _) = wait_for_response(&mut stdin, &stream, 21);
    assert!(
        ca_stale["result"].as_array().unwrap().is_empty(),
        "stale client diagnostic must not produce Quick Fix after rule disabled: {ca_stale}"
    );

    // 5. Pending didChange followed immediately by didClose must NOT resurrect diagnostics.
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didChange",
            "params": {
                "textDocument": { "uri": doc_uri, "version": 5 },
                "contentChanges": [{ "text": "財政が破たんした。\n" }]
            }
        }),
    );
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didClose",
            "params": { "textDocument": { "uri": doc_uri } }
        }),
    );
    let pub_close = wait_for_publish_diagnostics(&mut stdin, &stream, &doc_uri, &mut notes);
    assert!(pub_close["params"]["diagnostics"].as_array().unwrap().is_empty());
    // Wait past debounce delay (180ms) to confirm no stale v5 publishDiagnostics arrives.
    if let Some(unexpected) = stream.recv_timeout(Duration::from_millis(300)) {
        panic!("unexpected message after didClose: {unexpected}");
    }

    // 6. Sending `exit` without `shutdown` must yield exit code 1.
    send_lsp_message(
        &mut stdin,
        &json!({ "jsonrpc": "2.0", "method": "exit", "params": Value::Null }),
    );
    drop(stdin);
    let status = child.wait().expect("wait for lsp exit");
    assert_eq!(status.code(), Some(1), "expected exit code 1 without shutdown");
}
