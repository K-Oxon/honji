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
        stdin
            .write_all(input)
            .expect("failed to write stdin to honji");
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
