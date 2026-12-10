use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "honji-cli-test-{prefix}-{}-{id}",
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

fn run_honji(cwd: &Path, args: &[&str], stdin_bytes: Option<&[u8]>) -> Output {
    let mut cmd = Command::new(honji_bin());
    cmd.current_dir(cwd).args(args);

    if stdin_bytes.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    let mut child = cmd.spawn().expect("failed to spawn honji binary");
    if let Some(input) = stdin_bytes {
        let mut stdin = child.stdin.take().expect("stdin handle missing");
        if let Err(err) = stdin.write_all(input) {
            assert_eq!(
                err.kind(),
                std::io::ErrorKind::BrokenPipe,
                "failed to write stdin to honji: {err}"
            );
        }
    }

    child
        .wait_with_output()
        .expect("failed to wait for honji process")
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

fn conformance_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/conformance")
}

#[test]
fn exit_code_zero_on_clean_file() {
    let dir = TempDir::new("clean");
    let file = dir.write("clean.md", "公文書を改竄した。\n");

    let out = run_honji(dir.path(), &["check", file.to_str().unwrap()], None);
    assert_eq!(exit_code(&out), 0, "stderr: {}", stderr_str(&out));
}

#[test]
fn exit_code_one_on_diagnostics() {
    let dir = TempDir::new("diag");
    let file = dir.write("sample.md", "公文書を改ざんした。\n");

    let out = run_honji(dir.path(), &["check", file.to_str().unwrap()], None);
    assert_eq!(exit_code(&out), 1, "stderr: {}", stderr_str(&out));
    assert!(stdout_str(&out).contains("改ざん"));
}

#[test]
fn partial_fix_leaving_suggest_rule_returns_exit_one() {
    let dir = TempDir::new("partial-fix");
    let file = dir.write(
        "mixed.md",
        "公文書を改ざんし、財政が破たんし、文化財をき損した。\n",
    );

    let out = run_honji(
        dir.path(),
        &["check", "--fix", file.to_str().unwrap()],
        None,
    );
    assert_eq!(exit_code(&out), 1, "stderr: {}", stderr_str(&out));

    let updated = fs::read_to_string(&file).expect("read updated file");
    assert_eq!(
        updated,
        "公文書を改竄し、財政が破綻し、文化財をき損した。\n"
    );
    assert!(
        stdout_str(&out).contains("き損"),
        "remaining suggest diagnostic should be reported on stdout: {}",
        stdout_str(&out)
    );
}

#[test]
fn diff_mode_returns_zero_when_only_manual_diagnostics_remain() {
    let dir = TempDir::new("diff-manual");
    let original = "文化財をき損した。\n";
    let file = dir.write("manual.md", original);

    let out = run_honji(
        dir.path(),
        &["check", "--diff", file.to_str().unwrap()],
        None,
    );
    assert_eq!(exit_code(&out), 0, "stderr: {}", stderr_str(&out));
    assert!(
        stdout_str(&out).trim().is_empty(),
        "expected empty diff stdout, got: {}",
        stdout_str(&out)
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), original);
}

#[test]
fn diff_mode_returns_one_when_safe_fix_exists_without_modifying_file() {
    let dir = TempDir::new("diff-safe");
    let original = "公文書を改ざんした。\n";
    let file = dir.write("safe.md", original);

    let out = run_honji(
        dir.path(),
        &["check", "--diff", file.to_str().unwrap()],
        None,
    );
    assert_eq!(exit_code(&out), 1, "stderr: {}", stderr_str(&out));
    let diff = stdout_str(&out);
    assert!(diff.contains("-公文書を改ざんした。"), "diff: {diff}");
    assert!(diff.contains("+公文書を改竄した。"), "diff: {diff}");
    assert_eq!(fs::read_to_string(&file).unwrap(), original);
}

#[test]
fn mutually_exclusive_and_standalone_flags_return_exit_two() {
    let dir = TempDir::new("flags");
    let file = dir.write("sample.md", "公文書を改ざんした。\n");
    let f = file.to_str().unwrap();

    let invalid_invocations: &[(&[&str], Option<&[u8]>)] = &[
        (&["check", "--fix", "--diff", f], None),
        (&["check", "--unsafe-fixes", f], None),
        (&["check", "--trust-extra-dictionaries", f], None),
        (&["check", "--fix", "-", "--format", "json"], Some(b"test")),
        (&["check", "--diff", "--format", "json", f], None),
        (&["check", "--diff", "--format", "sarif", f], None),
        (&["check", "--diff", "--format", "github", f], None),
        (&["check", "-", f], Some(b"test")),
    ];

    for (args, stdin_data) in invalid_invocations {
        let out = run_honji(dir.path(), args, *stdin_data);
        assert_eq!(
            exit_code(&out),
            2,
            "expected exit 2 for {:?}, got stdout={}, stderr={}",
            args,
            stdout_str(&out),
            stderr_str(&out)
        );
    }
}

#[test]
fn invalid_utf8_file_returns_exit_two_without_lossy_overwrite() {
    let dir = TempDir::new("invalid-utf8");
    let shift_jis = [0x82u8, 0xa0, b'\n'];
    let file = dir.write("sjis.txt", shift_jis);

    let out_check = run_honji(dir.path(), &["check", file.to_str().unwrap()], None);
    assert_eq!(exit_code(&out_check), 2);
    assert!(!stderr_str(&out_check).is_empty());

    let out_fix = run_honji(
        dir.path(),
        &["check", "--fix", file.to_str().unwrap()],
        None,
    );
    assert_eq!(exit_code(&out_fix), 2);
    assert_eq!(fs::read(&file).unwrap(), shift_jis);
}

#[test]
fn unknown_config_key_returns_exit_two() {
    let dir = TempDir::new("unknown-key");
    dir.write("honji.toml", "enabled_teirs = [\"tier1\"]\n");
    let file = dir.write("doc.md", "正常な文章です。\n");

    let out = run_honji(dir.path(), &["check", file.to_str().unwrap()], None);
    assert_eq!(exit_code(&out), 2);
    let err = stderr_str(&out);
    assert!(
        err.contains("enabled_teirs"),
        "expected stderr to mention unknown key `enabled_teirs`, got: {err}"
    );
}

#[cfg(unix)]
#[test]
fn symlink_fix_is_rejected_with_exit_two() {
    use std::os::unix::fs::symlink;

    let dir = TempDir::new("symlink");
    let original = "公文書を改ざんした。\n";
    let real = dir.write("real.md", original);
    let link = dir.path().join("link.md");
    symlink(&real, &link).expect("failed to create symlink");

    let out = run_honji(
        dir.path(),
        &["check", "--fix", link.to_str().unwrap()],
        None,
    );
    assert_eq!(
        exit_code(&out),
        2,
        "expected exit 2 on symlink --fix, stderr: {}",
        stderr_str(&out)
    );
    assert_eq!(fs::read_to_string(&real).unwrap(), original);
}

#[test]
fn untrusted_config_rejects_path_traversal_and_self_trust_with_exit_two() {
    let dir_traversal = TempDir::new("traversal");
    let outside = TempDir::new("outside");
    let outside_dict = outside.write(
        "outside.toml",
        r#"schema_version = 1
[meta]
tier = "tier1"
description = "outside"
[[rules]]
id = "outside-rule"
origin = "custom"
pattern = "誤字"
fix = "safe"
pos = "noun"
suggestions = [{ text = "正字", reading = "せいじ" }]
note = "outside"
note_status = "verified"
"#,
    );
    let rel = format!(
        "../{}/outside.toml",
        outside_dict
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
    );
    dir_traversal.write(
        "honji.toml",
        format!("extra_dictionaries = [\"{rel}\"]\n"),
    );
    let doc = dir_traversal.write("doc.md", "誤字の検証。\n");

    let out = run_honji(dir_traversal.path(), &["check", doc.to_str().unwrap()], None);
    assert_eq!(
        exit_code(&out),
        2,
        "expected exit 2 for path traversal, stderr: {}",
        stderr_str(&out)
    );

    let dir_self_trust = TempDir::new("self-trust");
    dir_self_trust.write("honji.toml", "trust_extra_dictionaries = true\n");
    let doc2 = dir_self_trust.write("doc.md", "正常な文章。\n");
    let out2 = run_honji(
        dir_self_trust.path(),
        &["check", "--fix", doc2.to_str().unwrap()],
        None,
    );
    assert_eq!(
        exit_code(&out2),
        2,
        "expected exit 2 for trust_extra_dictionaries in honji.toml, stderr: {}",
        stderr_str(&out2)
    );
}

#[test]
fn extra_dictionaries_are_diagnostic_only_unless_explicitly_trusted() {
    let dir = TempDir::new("extra-trust");
    dir.write(
        "dictionaries/team_rules.toml",
        r#"schema_version = 1

[meta]
tier = "tier1"
description = "チーム固有辞書"

[[rules]]
id = "team-sample"
origin = "custom"
pattern = "テスト誤字"
fix = "safe"
pos = "noun"
suggestions = [{ text = "テスト正字", reading = "てすとせいじ" }]
note = "チーム内表記統一。"
note_status = "verified"
"#,
    );
    dir.write(
        "honji.toml",
        "extra_dictionaries = [\"./dictionaries/team_rules.toml\"]\n",
    );
    let doc = dir.write("doc.md", "テスト誤字の検証。\n");

    // Without --trust-extra-dictionaries, --fix must NOT modify the file.
    let out_untrusted = run_honji(
        dir.path(),
        &["check", "--fix", doc.to_str().unwrap()],
        None,
    );
    assert_eq!(
        exit_code(&out_untrusted),
        1,
        "stderr: {}",
        stderr_str(&out_untrusted)
    );
    assert_eq!(fs::read_to_string(&doc).unwrap(), "テスト誤字の検証。\n");

    // With --trust-extra-dictionaries, --fix applies the safe rule.
    let out_trusted = run_honji(
        dir.path(),
        &[
            "check",
            "--fix",
            "--trust-extra-dictionaries",
            doc.to_str().unwrap(),
        ],
        None,
    );
    assert_eq!(
        exit_code(&out_trusted),
        0,
        "stderr: {}",
        stderr_str(&out_trusted)
    );
    assert_eq!(fs::read_to_string(&doc).unwrap(), "テスト正字の検証。\n");
}

#[test]
fn stdin_fix_separates_text_and_diagnostics_and_outputs_clean_text_on_zero_edits() {
    let dir = TempDir::new("stdin-fix");

    // Case 1: 1 safe fix + 1 remaining suggest diagnostic.
    let input_mixed = "公文書を改ざんし、き損を防ぐ。\n";
    let out1 = run_honji(dir.path(), &["check", "--fix", "-"], Some(input_mixed.as_bytes()));
    assert_eq!(exit_code(&out1), 1, "stderr: {}", stderr_str(&out1));
    assert_eq!(stdout_str(&out1), "公文書を改竄し、き損を防ぐ。\n");
    let err1 = stderr_str(&out1);
    assert!(
        err1.contains("き損") || err1.contains("kison"),
        "expected remaining diagnostic on stderr, got: {err1}"
    );

    // Case 2: 0 edits and 0 diagnostics still emits full body on stdout with clean stderr.
    let input_clean = "公文書を改竄した。\n";
    let out2 = run_honji(dir.path(), &["check", "--fix", "-"], Some(input_clean.as_bytes()));
    assert_eq!(exit_code(&out2), 0, "stderr: {}", stderr_str(&out2));
    assert_eq!(stdout_str(&out2), input_clean);
    assert!(
        stderr_str(&out2).trim().is_empty(),
        "expected zero log pollution on stderr, got: {}",
        stderr_str(&out2)
    );

    // Case 3: --stdin-filename enables Markdown exclusions without writing any file.
    let input_md = "`改ざん` と 改ざん\n";
    let out3 = run_honji(
        dir.path(),
        &["check", "--fix", "-", "--stdin-filename", "docs/note.md"],
        Some(input_md.as_bytes()),
    );
    assert_eq!(exit_code(&out3), 0, "stderr: {}", stderr_str(&out3));
    assert_eq!(stdout_str(&out3), "`改ざん` と 改竄\n");
}

#[test]
fn json_format_adheres_to_diagnostics_v1_schema() {
    let dir = TempDir::new("json-schema");
    let file = dir.write("sample.md", "公文書を改ざんし、き損を防ぐ。\n");

    let out = run_honji(
        dir.path(),
        &["check", "--fix", "--format", "json", "sample.md"],
        None,
    );
    assert_eq!(exit_code(&out), 1, "stderr: {}", stderr_str(&out));
    assert_eq!(fs::read_to_string(&file).unwrap(), "公文書を改竄し、き損を防ぐ。\n");

    let v: Value = serde_json::from_str(&stdout_str(&out)).expect("valid JSON output");
    let top_obj = v.as_object().expect("top-level JSON object");
    let top_keys: BTreeSet<&str> = top_obj.keys().map(String::as_str).collect();
    let expected_top_keys: BTreeSet<&str> = [
        "schemaVersion",
        "toolVersion",
        "dictionaryVersion",
        "summary",
        "diagnostics",
        "errors",
    ]
    .into_iter()
    .collect();
    assert_eq!(top_keys, expected_top_keys);
    assert_eq!(v["schemaVersion"], 1);
    assert!(!v["toolVersion"].as_str().unwrap().is_empty());
    assert!(!v["dictionaryVersion"].as_str().unwrap().is_empty());

    let summary = v["summary"].as_object().expect("summary object");
    assert_eq!(summary["filesScanned"], 1);
    assert_eq!(summary["filesModified"], 1);
    assert_eq!(summary["fixesApplied"], 1);
    assert_eq!(summary["diagnosticsCount"], 1);
    assert_eq!(summary["errorsCount"], 0);
    assert_eq!(summary.len(), 5);

    let diags = v["diagnostics"].as_array().expect("diagnostics array");
    assert_eq!(diags.len(), 1);
    let d = diags[0].as_object().expect("diagnostic object");
    let diag_keys: BTreeSet<&str> = d.keys().map(String::as_str).collect();
    let expected_diag_keys: BTreeSet<&str> = [
        "path",
        "ruleId",
        "tier",
        "origin",
        "severity",
        "fix",
        "pattern",
        "suggestions",
        "note",
        "byteRange",
        "line",
        "column",
        "endLine",
        "endColumn",
    ]
    .into_iter()
    .collect();
    assert_eq!(diag_keys, expected_diag_keys);
    assert_eq!(d["ruleId"], "kison");
    assert_eq!(d["tier"], "tier1");
    assert_eq!(d["origin"], "joyo2010");
    assert_eq!(d["severity"], "warning");
    assert_eq!(d["fix"], "suggest");
    assert_eq!(d["pattern"], "き損");
    assert_eq!(d["suggestions"][0]["text"], "毀損");
    assert!(d["line"].as_u64().unwrap() >= 1);
    assert!(d["column"].as_u64().unwrap() >= 1);
    assert!(d["endLine"].as_u64().unwrap() >= 1);
    assert!(d["endColumn"].as_u64().unwrap() >= 1);
    let br = d["byteRange"].as_object().unwrap();
    assert_eq!(br.len(), 2);
    assert!(br["start"].as_u64().unwrap() < br["end"].as_u64().unwrap());
    assert_eq!(v["errors"].as_array().unwrap().len(), 0);
}

#[test]
fn github_format_emits_workflow_commands_and_escapes_special_chars() {
    let dir = TempDir::new("github-fmt");
    dir.write(
        "honji.toml",
        "extra_dictionaries = [\"./extra.toml\"]\n",
    );
    dir.write(
        "extra.toml",
        r#"schema_version = 1

[meta]
tier = "tier1"
description = "escape test"

[[rules]]
id = "escape-test"
origin = "custom"
pattern = "特別誤字"
fix = "suggest"
pos = "noun"
suggestions = [{ text = "特別正字", reading = "とくべつせいじ" }]
note = "割合100%: 要確認, 別案あり"
note_status = "verified"
"#,
    );
    let special_name = "dir,with:special%name.md";
    dir.write(special_name, "特別誤字がある。\n");

    let out = run_honji(
        dir.path(),
        &["check", "--format", "github", special_name],
        None,
    );
    assert_eq!(exit_code(&out), 1, "stderr: {}", stderr_str(&out));
    let stdout = stdout_str(&out);
    let line = stdout.lines().next().expect("github workflow command line");
    assert!(line.starts_with("::warning "), "line: {line}");
    assert!(
        line.contains("file=dir%2Cwith%3Aspecial%25name.md"),
        "expected escaped filename property in: {line}"
    );
    assert!(
        line.contains("title=honji(escape-test)"),
        "expected title property in: {line}"
    );
    // Message part after `::` may contain `%25` if note is included, and must not contain raw newlines.
    assert_eq!(stdout.lines().count(), 1);
}

#[test]
fn sarif_format_emits_valid_sarif_2_1_0() {
    let dir = TempDir::new("sarif-fmt");
    dir.write("article.md", "公文書を改ざんした。\n");

    let out = run_honji(
        dir.path(),
        &["check", "--format", "sarif", "article.md"],
        None,
    );
    assert_eq!(exit_code(&out), 1, "stderr: {}", stderr_str(&out));

    let sarif: Value = serde_json::from_str(&stdout_str(&out)).expect("valid SARIF JSON");
    assert_eq!(sarif["version"], "2.1.0");
    let runs = sarif["runs"].as_array().expect("runs array");
    assert_eq!(runs.len(), 1);
    let driver = &runs[0]["tool"]["driver"];
    assert_eq!(driver["name"], "honji");
    assert!(!driver["rules"].as_array().unwrap().is_empty());

    let results = runs[0]["results"].as_array().expect("results array");
    assert_eq!(results.len(), 1);
    let res = &results[0];
    assert_eq!(res["ruleId"], "kaizan");
    assert_eq!(res["level"], "warning");
    assert!(!res["message"]["text"].as_str().unwrap().is_empty());
    let loc = &res["locations"][0]["physicalLocation"];
    assert_eq!(loc["artifactLocation"]["uri"], "article.md");
    assert_eq!(loc["region"]["startLine"], 1);
    assert!(loc["region"]["startColumn"].as_u64().unwrap() >= 1);
}

fn write_fixture_config(
    dir: &TempDir,
    profile: Option<&str>,
    quote_policy: Option<&str>,
    ignore_patterns: &[&str],
    extra_rules: &[Value],
) -> PathBuf {
    let mut toml = String::from("schema_version = 1\n");
    if let Some(p) = profile {
        toml.push_str(&format!("profile = \"{p}\"\n"));
    }
    if let Some(qp) = quote_policy {
        toml.push_str(&format!("quote_policy = \"{qp}\"\n"));
    }
    if !ignore_patterns.is_empty() {
        let items: Vec<String> = ignore_patterns
            .iter()
            .map(|p| format!("{:?}", p))
            .collect();
        toml.push_str(&format!("ignore_patterns = [{}]\n", items.join(", ")));
    }
    if !extra_rules.is_empty() {
        let mut dict = String::from(
            "schema_version = 1\n\n[meta]\ntier = \"tier1\"\ndescription = \"fixture\"\n\n",
        );
        for rule in extra_rules {
            let id = rule["id"].as_str().unwrap();
            let pattern = rule["pattern"].as_str().unwrap();
            let replacement = rule["replacement"].as_str().unwrap();
            let fix = rule["fix"].as_str().unwrap();
            dict.push_str(&format!(
                "[[rules]]\nid = {:?}\norigin = \"custom\"\npattern = {:?}\nfix = {:?}\npos = \"noun\"\nsuggestions = [{{ text = {:?}, reading = \"てすと\" }}]\nnote = \"fixture\"\nnote_status = \"verified\"\n\n",
                id, pattern, fix, replacement
            ));
        }
        dir.write("fixture_extra.toml", dict);
        toml.push_str("extra_dictionaries = [\"./fixture_extra.toml\"]\n");
    }
    dir.write("honji.toml", toml)
}

#[test]
fn conformance_markdown_reference_and_obsidian_links_via_cli() {
    let raw = fs::read_to_string(
        conformance_dir().join("markdown_reference_and_obsidian_links.json"),
    )
    .expect("read markdown conformance fixture");
    let fixture: Value = serde_json::from_str(&raw).unwrap();

    for case in fixture["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let dir = TempDir::new(&format!("conf-md-{id}"));
        let format = case["format"].as_str().unwrap();
        let flavor = case["flavor"].as_str().unwrap();
        let profile = case["profile"].as_str();
        let quote_policy = case["quote_policy"].as_str();
        let cfg = write_fixture_config(&dir, profile, quote_policy, &[], &[]);
        let input = case["input"].as_str().unwrap();

        let out = run_honji(
            dir.path(),
            &[
                "check",
                "-",
                "--format",
                "json",
                "--input-format",
                format,
                "--flavor",
                flavor,
                "--config",
                cfg.to_str().unwrap(),
            ],
            Some(input.as_bytes()),
        );
        let expected_diags = case["expected_diagnostics"].as_array().unwrap();
        let expected_code = if expected_diags.is_empty() { 0 } else { 1 };
        assert_eq!(
            exit_code(&out),
            expected_code,
            "case {id} stderr: {}",
            stderr_str(&out)
        );

        let json: Value = serde_json::from_str(&stdout_str(&out)).unwrap();
        let actual_diags = json["diagnostics"].as_array().unwrap();
        assert_eq!(actual_diags.len(), expected_diags.len(), "case {id}: {json}");

        for (actual, expected) in actual_diags.iter().zip(expected_diags.iter()) {
            assert_eq!(actual["ruleId"], expected["rule_id"], "case {id}");
            assert_eq!(actual["pattern"], expected["pattern"], "case {id}");
            assert_eq!(
                actual["byteRange"]["start"], expected["span"]["start"],
                "case {id}"
            );
            assert_eq!(
                actual["byteRange"]["end"], expected["span"]["end"],
                "case {id}"
            );
            assert_eq!(
                actual["suggestions"][0]["text"], expected["suggestions"][0],
                "case {id}"
            );
        }

        if let Some(expected_fix) = case.get("expected_fix") {
            let fix_out = run_honji(
                dir.path(),
                &[
                    "check",
                    "--fix",
                    "-",
                    "--input-format",
                    format,
                    "--flavor",
                    flavor,
                    "--config",
                    cfg.to_str().unwrap(),
                ],
                Some(input.as_bytes()),
            );
            assert_eq!(
                stdout_str(&fix_out),
                expected_fix["text"].as_str().unwrap(),
                "case {id}"
            );
        }
    }
}

#[test]
fn conformance_utf16_surrogate_crlf_bom_via_cli() {
    let raw = fs::read_to_string(conformance_dir().join("utf16_surrogate_crlf_bom.json"))
        .expect("read utf16 conformance fixture");
    let fixture: Value = serde_json::from_str(&raw).unwrap();

    for case in fixture["cases"].as_array().unwrap() {
        let Some(input) = case["input"].as_str() else {
            // Unpaired UTF-16 surrogate cases are WASM/in-memory API tests.
            continue;
        };
        let id = case["id"].as_str().unwrap();
        let dir = TempDir::new(&format!("conf-utf16-{id}"));
        let profile = case["profile"].as_str().unwrap();
        let file = dir.write("input.txt", input.as_bytes());

        let out = run_honji(
            dir.path(),
            &[
                "check",
                file.to_str().unwrap(),
                "--format",
                "json",
                "--profile",
                profile,
            ],
            None,
        );
        let expected_diags = case["expected_diagnostics"].as_array().unwrap();
        assert_eq!(exit_code(&out), if expected_diags.is_empty() { 0 } else { 1 });

        let json: Value = serde_json::from_str(&stdout_str(&out)).unwrap();
        let actual_diags = json["diagnostics"].as_array().unwrap();
        assert_eq!(actual_diags.len(), expected_diags.len(), "case {id}");
        for (actual, expected) in actual_diags.iter().zip(expected_diags.iter()) {
            assert_eq!(actual["ruleId"], expected["rule_id"], "case {id}");
            assert_eq!(actual["pattern"], expected["pattern"], "case {id}");
            assert_eq!(
                actual["byteRange"]["start"], expected["span"]["start"],
                "case {id}"
            );
            assert_eq!(
                actual["byteRange"]["end"], expected["span"]["end"],
                "case {id}"
            );
        }

        if let Some(expected_fix) = case.get("expected_fix") {
            let fix_out = run_honji(
                dir.path(),
                &["check", "--fix", file.to_str().unwrap(), "--profile", profile],
                None,
            );
            assert_eq!(exit_code(&fix_out), 0, "case {id}: {}", stderr_str(&fix_out));
            assert_eq!(
                fs::read(&file).unwrap(),
                expected_fix["text"].as_str().unwrap().as_bytes(),
                "case {id} must preserve exact BOM and CRLF bytes"
            );
        }
    }
}

#[test]
fn conformance_overlapping_ignore_abcd_via_cli() {
    let raw = fs::read_to_string(conformance_dir().join("overlapping_ignore_abcd.json"))
        .expect("read overlap conformance fixture");
    let fixture: Value = serde_json::from_str(&raw).unwrap();

    for case in fixture["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let dir = TempDir::new(&format!("conf-overlap-{id}"));
        let profile = case["profile"].as_str();
        let ignore_vec: Vec<&str> = case["ignore_patterns"]
            .as_array()
            .map(|arr| arr.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let extra_rules = case["extra_rules"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let cfg = write_fixture_config(&dir, profile, None, &ignore_vec, extra_rules);
        let file = dir.write("input.txt", case["input"].as_str().unwrap());

        let out = run_honji(
            dir.path(),
            &[
                "check",
                file.to_str().unwrap(),
                "--format",
                "json",
                "--config",
                cfg.to_str().unwrap(),
            ],
            None,
        );
        let expected_diags = case["expected_diagnostics"].as_array().unwrap();
        assert_eq!(
            exit_code(&out),
            if expected_diags.is_empty() { 0 } else { 1 },
            "case {id} stderr: {}",
            stderr_str(&out)
        );
        let json: Value = serde_json::from_str(&stdout_str(&out)).unwrap();
        let actual_diags = json["diagnostics"].as_array().unwrap();
        assert_eq!(actual_diags.len(), expected_diags.len(), "case {id}: {json}");
        for (actual, expected) in actual_diags.iter().zip(expected_diags.iter()) {
            assert_eq!(actual["ruleId"], expected["rule_id"], "case {id}");
            assert_eq!(
                actual["byteRange"]["start"], expected["span"]["start"],
                "case {id}"
            );
            assert_eq!(
                actual["byteRange"]["end"], expected["span"]["end"],
                "case {id}"
            );
        }
    }
}

#[test]
fn conformance_non_idempotent_boundary_via_cli() {
    let raw = fs::read_to_string(conformance_dir().join("non_idempotent_boundary.json"))
        .expect("read non_idempotent conformance fixture");
    let fixture: Value = serde_json::from_str(&raw).unwrap();

    for case in fixture["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let dir = TempDir::new(&format!("conf-nonidem-{id}"));
        let profile = case["profile"].as_str();
        let extra_rules = case["extra_rules"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let cfg = write_fixture_config(&dir, profile, None, &[], extra_rules);
        let input = case["input"].as_str().unwrap();
        let file = dir.write("input.txt", input);

        let check_out = run_honji(
            dir.path(),
            &[
                "check",
                file.to_str().unwrap(),
                "--format",
                "json",
                "--config",
                cfg.to_str().unwrap(),
            ],
            None,
        );
        let expected_diags = case["expected_diagnostics"].as_array().unwrap();
        assert_eq!(
            exit_code(&check_out),
            if expected_diags.is_empty() { 0 } else { 1 },
            "case {id} stderr: {}",
            stderr_str(&check_out)
        );
        let json: Value = serde_json::from_str(&stdout_str(&check_out)).unwrap();
        let actual_diags = json["diagnostics"].as_array().unwrap();
        assert_eq!(actual_diags.len(), expected_diags.len(), "case {id}: {json}");
        for (actual, expected) in actual_diags.iter().zip(expected_diags.iter()) {
            assert_eq!(actual["ruleId"], expected["rule_id"], "case {id}");
            assert_eq!(
                actual["byteRange"]["start"], expected["span"]["start"],
                "case {id}"
            );
            assert_eq!(
                actual["byteRange"]["end"], expected["span"]["end"],
                "case {id}"
            );
        }

        if let Some(expected_error) = case.get("expected_error") {
            assert_eq!(expected_error["kind"], "NonIdempotentFix");
            let fix_out = run_honji(
                dir.path(),
                &[
                    "check",
                    "--fix",
                    "--trust-extra-dictionaries",
                    file.to_str().unwrap(),
                    "--config",
                    cfg.to_str().unwrap(),
                ],
                None,
            );
            assert_eq!(
                exit_code(&fix_out),
                2,
                "case {id} should fail with exit 2 on non-idempotent fix"
            );
            assert_eq!(fs::read_to_string(&file).unwrap(), input);
        } else if let Some(expected_fix) = case.get("expected_fix") {
            let fix_out = run_honji(
                dir.path(),
                &[
                    "check",
                    "--fix",
                    file.to_str().unwrap(),
                    "--config",
                    cfg.to_str().unwrap(),
                ],
                None,
            );
            assert_eq!(exit_code(&fix_out), 0, "case {id}: {}", stderr_str(&fix_out));
            assert_eq!(
                fs::read_to_string(&file).unwrap(),
                expected_fix["text"].as_str().unwrap(),
                "case {id}"
            );
        }
    }
}

#[cfg(unix)]
#[test]
fn unix_preserves_0600_permissions_and_rejects_hardlink_fix() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let dir = TempDir::new("unix-perm-hardlink");
    let secret = dir.write("secret.md", "公文書を改ざんした。\n");
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o600)).unwrap();

    let out = run_honji(
        dir.path(),
        &["check", "--fix", secret.to_str().unwrap()],
        None,
    );
    assert_eq!(exit_code(&out), 0, "stderr: {}", stderr_str(&out));
    assert_eq!(fs::read_to_string(&secret).unwrap(), "公文書を改竄した。\n");
    assert_eq!(
        fs::metadata(&secret).unwrap().permissions().mode() & 0o777,
        0o600
    );
    for entry in fs::read_dir(dir.path()).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        assert!(!name.starts_with(".honji-tmp-"), "leftover temp file: {name}");
    }

    // Hardlink must be rejected with exit 2 and preserve both links intact.
    let link_a = dir.write("link_a.md", "公文書を改ざんした。\n");
    let link_b = dir.path().join("link_b.md");
    fs::hard_link(&link_a, &link_b).unwrap();
    let ino_before = fs::metadata(&link_a).unwrap().ino();

    let hl_out = run_honji(
        dir.path(),
        &["check", "--fix", link_a.to_str().unwrap()],
        None,
    );
    assert_eq!(exit_code(&hl_out), 2, "stderr: {}", stderr_str(&hl_out));
    assert_eq!(fs::read_to_string(&link_a).unwrap(), "公文書を改ざんした。\n");
    assert_eq!(fs::read_to_string(&link_b).unwrap(), "公文書を改ざんした。\n");
    assert_eq!(fs::metadata(&link_a).unwrap().ino(), ino_before);
    assert_eq!(fs::metadata(&link_b).unwrap().ino(), ino_before);
    assert_eq!(fs::metadata(&link_a).unwrap().nlink(), 2);
}

#[cfg(windows)]
#[test]
fn windows_rejects_hardlink_and_junction_fix() {
    let dir = TempDir::new("win-hardlink-junction");
    let link_a = dir.write("link_a.md", "公文書を改ざんした。\n");
    let link_b = dir.path().join("link_b.md");
    fs::hard_link(&link_a, &link_b).unwrap();

    let hl_out = run_honji(
        dir.path(),
        &["check", "--fix", link_a.to_str().unwrap()],
        None,
    );
    assert_eq!(exit_code(&hl_out), 2, "stderr: {}", stderr_str(&hl_out));
    assert_eq!(fs::read_to_string(&link_a).unwrap(), "公文書を改ざんした。\n");
    assert_eq!(fs::read_to_string(&link_b).unwrap(), "公文書を改ざんした。\n");

    let target_dir = dir.path().join("real_sub");
    fs::create_dir_all(&target_dir).unwrap();
    let target_file = dir.write("real_sub/doc.md", "公文書を改ざんした。\n");
    let junction = dir.path().join("junc_sub");
    let mk = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&junction)
        .arg(&target_dir)
        .output()
        .expect("run mklink /J");
    assert!(mk.status.success(), "mklink failed: {:?}", mk);

    let junc_file = junction.join("doc.md");
    let j_out = run_honji(
        dir.path(),
        &["check", "--fix", junc_file.to_str().unwrap()],
        None,
    );
    assert_eq!(exit_code(&j_out), 2, "stderr: {}", stderr_str(&j_out));
    assert_eq!(
        fs::read_to_string(&target_file).unwrap(),
        "公文書を改ざんした。\n"
    );
}

#[test]
fn explicit_file_and_directory_order_does_not_change_nul_handling() {
    let dir = TempDir::new("explicit-order");
    let nul_file = dir.write("docs/nul.md", b"abc\0def");
    dir.write("docs/clean.md", "公文書を改竄した。\n");

    let out_dir_only = run_honji(dir.path(), &["check", "docs"], None);
    assert_eq!(exit_code(&out_dir_only), 0, "stderr: {}", stderr_str(&out_dir_only));

    let out_dir_then_file = run_honji(
        dir.path(),
        &["check", "docs", nul_file.to_str().unwrap()],
        None,
    );
    assert_eq!(exit_code(&out_dir_then_file), 2);

    let out_file_then_dir = run_honji(
        dir.path(),
        &["check", nul_file.to_str().unwrap(), "docs"],
        None,
    );
    assert_eq!(exit_code(&out_file_then_dir), 2);
}

#[test]
fn non_git_project_directory_discovers_root_config_and_excludes_children() {
    let dir = TempDir::new("nongit-boundary");
    dir.write(
        "project/honji.toml",
        "schema_version = 1\ndisabled_rules = [\"kaizan\"]\nexclude_paths = [\"chapter/**\"]\n",
    );
    let protected = dir.write("project/chapter/a.md", "公文書を改ざんし、き損を防ぐ。\n");
    let root_doc = dir.write("project/intro.md", "公文書を改ざんした。\n");

    let out = run_honji(dir.path(), &["check", "--fix", "project"], None);
    assert_eq!(exit_code(&out), 0, "stderr: {}", stderr_str(&out));
    assert_eq!(
        fs::read_to_string(&protected).unwrap(),
        "公文書を改ざんし、き損を防ぐ。\n"
    );
    assert_eq!(
        fs::read_to_string(&root_doc).unwrap(),
        "公文書を改ざんした。\n"
    );
}

#[test]
fn missing_explicit_config_fails_even_with_zero_targets() {
    let dir = TempDir::new("missing-config-zero");
    fs::create_dir_all(dir.path().join("schemas")).unwrap();

    let out = run_honji(
        dir.path(),
        &[
            "check",
            "--format",
            "json",
            "--config",
            "missing-ci-policy.toml",
            "schemas",
        ],
        None,
    );
    assert_eq!(exit_code(&out), 2, "stdout: {}", stdout_str(&out));
    assert!(!stderr_str(&out).trim().is_empty());
}

#[test]
fn explicit_config_applies_across_multiple_workspaces() {
    let dir = TempDir::new("multi-ws-config");
    let cfg = dir.write("shared/honji.toml", "schema_version = 1\nprofile = \"conservative\"\n");
    let f1 = dir.write("ws1/a.md", "公文書を改ざんした。\n");
    let f2 = dir.write("ws2/b.md", "財政が破たんした。\n");

    let out = run_honji(
        dir.path(),
        &[
            "check",
            "--fix",
            "--config",
            cfg.to_str().unwrap(),
            f1.to_str().unwrap(),
            f2.to_str().unwrap(),
        ],
        None,
    );
    assert_eq!(exit_code(&out), 0, "stderr: {}", stderr_str(&out));
    assert_eq!(fs::read_to_string(&f1).unwrap(), "公文書を改竄した。\n");
    assert_eq!(fs::read_to_string(&f2).unwrap(), "財政が破綻した。\n");
}

#[test]
fn three_file_partial_failure_invalid_utf8_and_missing_discovery() {
    // Case A: middle file is invalid UTF-8.
    let dir_a = TempDir::new("partial-3-utf8");
    let f1 = dir_a.write("01_first.md", "公文書を改ざんした。\n");
    let sjis = [0x82u8, 0xa0, b'\n'];
    let f2 = dir_a.write("02_invalid.md", sjis);
    let f3 = dir_a.write("03_last.md", "財政が破たんした。\n");

    let json_a = run_honji(
        dir_a.path(),
        &[
            "check",
            "--format",
            "json",
            "01_first.md",
            "02_invalid.md",
            "03_last.md",
        ],
        None,
    );
    assert_eq!(exit_code(&json_a), 2, "stderr: {}", stderr_str(&json_a));
    let parsed_a: Value = serde_json::from_str(&stdout_str(&json_a)).expect("valid JSON");
    assert_eq!(parsed_a["summary"]["filesScanned"], 2);
    assert_eq!(parsed_a["summary"]["errorsCount"], 1);
    assert_eq!(parsed_a["diagnostics"].as_array().unwrap().len(), 2);
    assert_eq!(parsed_a["errors"].as_array().unwrap().len(), 1);
    assert_eq!(parsed_a["errors"][0]["path"], "02_invalid.md");

    let fix_a = run_honji(
        dir_a.path(),
        &["check", "--fix", "01_first.md", "02_invalid.md", "03_last.md"],
        None,
    );
    assert_eq!(exit_code(&fix_a), 2);
    assert!(
        stderr_str(&fix_a).contains("updated 1 file(s), failed 1 file(s), unprocessed 1 file(s)"),
        "stderr: {}",
        stderr_str(&fix_a)
    );
    assert_eq!(fs::read_to_string(&f1).unwrap(), "公文書を改竄した。\n");
    assert_eq!(fs::read(&f2).unwrap(), sjis);
    assert_eq!(fs::read_to_string(&f3).unwrap(), "財政が破たんした。\n");

    // Case B: middle file is missing during discovery.
    let dir_b = TempDir::new("partial-3-missing");
    let b1 = dir_b.write("01_first.md", "公文書を改ざんした。\n");
    let b3 = dir_b.write("03_last.md", "財政が破たんした。\n");

    let json_b = run_honji(
        dir_b.path(),
        &[
            "check",
            "--format",
            "json",
            "01_first.md",
            "02_missing.md",
            "03_last.md",
        ],
        None,
    );
    assert_eq!(exit_code(&json_b), 2, "stderr: {}", stderr_str(&json_b));
    let parsed_b: Value = serde_json::from_str(&stdout_str(&json_b)).expect("valid JSON");
    assert_eq!(parsed_b["summary"]["filesScanned"], 2);
    assert_eq!(parsed_b["summary"]["errorsCount"], 1);
    assert_eq!(parsed_b["diagnostics"].as_array().unwrap().len(), 2);
    assert_eq!(parsed_b["errors"].as_array().unwrap().len(), 1);
    assert_eq!(parsed_b["errors"][0]["path"], "02_missing.md");

    let fix_b = run_honji(
        dir_b.path(),
        &["check", "--fix", "01_first.md", "02_missing.md", "03_last.md"],
        None,
    );
    assert_eq!(exit_code(&fix_b), 2);
    assert!(
        stderr_str(&fix_b).contains("updated 0 file(s), failed 1 file(s), unprocessed 2 file(s)"),
        "stderr: {}",
        stderr_str(&fix_b)
    );
    assert_eq!(fs::read_to_string(&b1).unwrap(), "公文書を改ざんした。\n");
    assert_eq!(fs::read_to_string(&b3).unwrap(), "財政が破たんした。\n");
}

#[test]
fn github_format_escapes_errors_and_stdin_fix_honors_efm_and_excludes() {
    let dir = TempDir::new("github-err-stdin-efm");

    // 1. GitHub format must escape newlines and `::` in stderr errors.
    let bad_name = "bad\n::error::injected.md";
    let gh_err = run_honji(dir.path(), &["check", "--format", "github", bad_name], None);
    assert_eq!(exit_code(&gh_err), 2);
    let err_out = stderr_str(&gh_err);
    assert_eq!(err_out.lines().count(), 1, "stderr split lines: {err_out}");
    assert!(!err_out.contains("::"), "unescaped :: in stderr: {err_out}");
    assert!(err_out.contains("%0A"), "expected escaped newline: {err_out}");

    // 2. `--fix --format efm -` emits EFM diagnostics on stderr.
    let efm_out = run_honji(
        dir.path(),
        &["check", "--fix", "--format", "efm", "-"],
        Some("公文書を改ざんし、き損を防ぐ。\n".as_bytes()),
    );
    assert_eq!(exit_code(&efm_out), 1);
    assert_eq!(stdout_str(&efm_out), "公文書を改竄し、き損を防ぐ。\n");
    let efm_err = stderr_str(&efm_out);
    assert!(efm_err.contains("-:1:"), "expected EFM on stderr: {efm_err}");
    assert!(efm_err.contains("[tier1/kison]"), "stderr: {efm_err}");

    // 3. `--stdin-filename` honors `exclude_paths`.
    dir.write("honji.toml", "exclude_paths = [\"archive/**\"]\n");
    let ex_check = run_honji(
        dir.path(),
        &[
            "check",
            "-",
            "--format",
            "json",
            "--stdin-filename",
            "archive/a.md",
        ],
        Some("公文書を改ざんした。\n".as_bytes()),
    );
    assert_eq!(exit_code(&ex_check), 0, "stderr: {}", stderr_str(&ex_check));
    let ex_json: Value = serde_json::from_str(&stdout_str(&ex_check)).unwrap();
    assert_eq!(ex_json["summary"]["filesScanned"], 0);
    assert_eq!(ex_json["diagnostics"].as_array().unwrap().len(), 0);

    let ex_fix = run_honji(
        dir.path(),
        &["check", "--fix", "-", "--stdin-filename", "archive/a.md"],
        Some("公文書を改ざんした。\n".as_bytes()),
    );
    assert_eq!(exit_code(&ex_fix), 0, "stderr: {}", stderr_str(&ex_fix));
    assert_eq!(stdout_str(&ex_fix), "公文書を改ざんした。\n");
}

#[test]
fn sarif_escapes_braces_in_messages_and_rule_descriptions() {
    let dir = TempDir::new("sarif-braces");
    dir.write(
        "extra.toml",
        r#"schema_version = 1

[meta]
tier = "tier1"
description = "sarif brace test"

[[rules]]
id = "brace-rule"
origin = "custom"
pattern = "特別誤字"
fix = "suggest"
pos = "noun"
suggestions = [{ text = "特別正字", reading = "とくべつせいじ" }]
note = "書式の {0} を保持"
note_status = "verified"
"#,
    );
    dir.write("honji.toml", "extra_dictionaries = [\"./extra.toml\"]\n");
    dir.write("doc.md", "特別誤字がある。\n");

    let out = run_honji(dir.path(), &["check", "--format", "sarif", "doc.md"], None);
    assert_eq!(exit_code(&out), 1, "stderr: {}", stderr_str(&out));
    let sarif: Value = serde_json::from_str(&stdout_str(&out)).unwrap();
    let run = &sarif["runs"][0];
    let msg = run["results"][0]["message"]["text"].as_str().unwrap();
    assert!(msg.contains("{{0}}"), "expected escaped braces in result message: {msg}");
    assert!(
        !msg.replace("{{0}}", "").contains("{0}"),
        "unescaped placeholder in result message: {msg}"
    );
    let rule_desc = run["tool"]["driver"]["rules"][0]["fullDescription"]["text"]
        .as_str()
        .unwrap();
    assert!(
        rule_desc.contains("{{0}}"),
        "expected escaped braces in rule description: {rule_desc}"
    );
}
