use honji_core::{
    CheckOptions, CompiledEngine, Config, Profile, ResourceLimits, builtin_bundle,
    parse_config_json, parse_dictionary_json, validate_bundle,
};

#[test]
fn builtin_bundle_compiles_for_all_profiles() {
    for profile in [Profile::Conservative, Profile::Standard, Profile::Purist] {
        let cfg = Config {
            profile: Some(profile),
            ..Config::default()
        };
        let engine = CompiledEngine::from_builtin(cfg, Vec::new(), ResourceLimits::default())
            .expect("builtin bundle compiles cleanly");
        assert!(!engine.dictionary_version().is_empty());
        assert!(!engine.rules().is_empty());
        let diags = engine
            .check("文書を改ざんした。", &CheckOptions::default())
            .expect("check succeeds");
        assert!(!diags.is_empty());
    }
}

#[test]
fn builtin_json_and_toml_parsers_work() {
    let engine = CompiledEngine::from_builtin_json_dicts(
        Some(r#"{"schema_version":1,"profile":"standard"}"#),
        &[r#"{"schema_version":1,"meta":{"tier":"tier1","description":"extra"},"rules":[{"id":"custom-foo","origin":"custom","pattern":"ふぅ","fix":"safe","pos":"noun","suggestions":[{"text":"風","reading":"ふう"}],"note":"custom","note_status":"verified","sources":["src"],"tests":{"hit":[["ふぅ","風"],["あふぅ","あ風"]],"pass":["風","正常"]}}]}"#.to_owned()],
        ResourceLimits::default(),
    )
    .expect("json extra dict works");
    assert!(engine.rules().iter().any(|r| r.id == "custom-foo"));
    let diags = engine.check("ふぅ", &CheckOptions::default()).unwrap();
    assert_eq!(diags.len(), 1);
    // Untrusted extra dictionaries must not auto-fix.
    assert!(!diags[0].allow_autofix);

    assert!(parse_config_json(r#"{"schema_version":1}"#).is_ok());
    assert!(parse_config_json(r#"{"schema_version":2}"#).is_err());
    assert!(parse_dictionary_json(r#"{"schema_version":2,"meta":{"tier":"tier1","description":"x"}}"#).is_err());
}

#[cfg(feature = "runtime-toml")]
#[test]
fn toml_parsers_work() {
    let cfg = honji_core::parse_config_toml("schema_version = 1\nprofile = \"purist\"\n").unwrap();
    assert_eq!(cfg.profile, Some(Profile::Purist));
    assert!(
        honji_core::parse_dictionary_toml(
            "schema_version = 1\n[meta]\ntier = \"tier1\"\ndescription = \"d\"\n"
        )
        .is_ok()
    );
}

#[test]
fn validate_builtin_bundle_report() {
    let bundle = builtin_bundle();
    let report = validate_bundle(&bundle, &[]);
    assert!(
        !report.has_errors(),
        "builtin bundle validation failed with errors: {:#?}",
        report.issues
    );
}
