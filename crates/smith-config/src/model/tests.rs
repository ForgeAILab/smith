use super::*;

#[test]
fn the_documented_shape_parses() {
    let file = ConfigFile::parse(
        r#"
            default_profile = "work"

            [profiles.work]
            provider = "acme"
            model = "example-model"
            max_output_tokens = 4096

            [providers.acme]
            kind = "openai-compatible"
            base_url = "https://api.example.test/v1"
            credential = "keychain:smith/acme"

            [models."acme/example-model"]
            context_tokens = 128000
            max_input_tokens = 124000
            max_output_tokens = 4096

            [context]
            output_reserve = 4096
            reasoning_reserve = 0
            capability_budget = 12000
            "#,
    )
    .expect("the documented shape");

    assert_eq!(file.default_profile.as_deref(), Some("work"));
    assert_eq!(
        file.profiles["work"].model.as_deref(),
        Some("example-model")
    );
    assert_eq!(
        file.providers["acme"].kind.as_deref(),
        Some(KIND_OPENAI_COMPATIBLE)
    );
    assert_eq!(
        file.models["acme/example-model"].context_tokens,
        Some(128_000)
    );
    assert_eq!(
        file.context.expect("a context table").capability_budget,
        Some(12_000)
    );
}

#[test]
fn an_unknown_key_is_refused_rather_than_ignored() {
    let error = ConfigFile::parse("[context]\noutput_reserv = 10\n").unwrap_err();
    assert!(error.message().contains("unknown field"), "{error}");
    assert!(error.message().contains("output_reserve"), "{error}");
}

#[test]
fn a_wrong_type_names_what_was_expected() {
    let error = ConfigFile::parse("[limits]\nmax_tool_steps = \"lots\"\n").unwrap_err();
    assert!(error.message().contains("invalid type"), "{error}");
}

#[test]
fn toml_errors_still_point_to_the_offending_key_or_value() {
    for (text, token) in [
        ("# λ\r\n[profiles.'工作']\r\nmodle='x'", "modle"),
        ("profiles.'α'.model = 42", "42"),
        ("profile_order = ['α', 2]", "2"),
        ("[profiles.dev]\nmodel='x'\nmodel='y'", "model"),
        (
            "[providers.p.accounts]\nx={credential='a',credential='b'}",
            "credential",
        ),
    ] {
        let error = ConfigFile::parse(text).unwrap_err();
        let start = text.rfind(token).unwrap();
        assert_eq!(error.span(), Some(start..start + token.len()), "{error}");
    }
}

#[test]
fn nothing_is_configured_by_default() {
    let file = ConfigFile::default();
    assert!(file.models.is_empty());
    assert!(file.context.is_none());
    assert!(file.limits.is_none());
}

#[test]
fn config_secrets_serialize_only_for_the_config_file_and_never_render() {
    let secret = "sk-config-secret-must-not-render";
    let file = ConfigFile {
        providers: BTreeMap::from([(
            "acme".to_owned(),
            ProviderSection {
                api_key: Some(ConfigSecret::new(secret)),
                ..ProviderSection::default()
            },
        )]),
        ..ConfigFile::default()
    };

    assert_eq!(
        format!("{}", file.providers["acme"].api_key.as_ref().unwrap()),
        "[redacted]"
    );
    let debug = format!("{file:?}");
    assert!(!debug.contains(secret), "{debug}");
    assert!(debug.contains("[redacted]"), "{debug}");

    let serialized = toml::to_string(&file).expect("a writable user config");
    assert!(serialized.contains(secret), "{serialized}");
    let reparsed = ConfigFile::parse(&serialized).expect("the serialized config");
    assert_eq!(
        reparsed.providers["acme"]
            .api_key
            .as_ref()
            .expect("an inline key")
            .to_secret()
            .expose(),
        secret
    );
}

#[test]
fn explicit_anthropic_effort_metadata_parses_and_roundtrips() {
    let file = ConfigFile::parse(
        r#"
            [models."dddai/claude-fable-5-1".reasoning]
            mandatory = true
            efforts = ["low", "medium", "high", "xhigh", "max"]
            default_enabled = true
            default_effort = "high"
            dialect = "anthropic-effort"
            "#,
    )
    .expect("the explicit Anthropic capability contract");
    let reasoning = file
        .models
        .get("dddai/claude-fable-5-1")
        .and_then(|model| model.reasoning.as_ref())
        .expect("the model reasoning metadata");
    assert_eq!(reasoning.mandatory, Some(true));
    assert_eq!(
        reasoning
            .efforts
            .as_ref()
            .map(|efforts| efforts.iter().map(String::as_str).collect::<Vec<_>>()),
        Some(vec!["low", "medium", "high", "xhigh", "max"])
    );
    assert_eq!(reasoning.default_enabled, Some(true));
    assert_eq!(reasoning.default_effort.as_deref(), Some("high"));
    assert_eq!(reasoning.dialect, Some(ReasoningDialect::AnthropicEffort));

    let serialized = toml::to_string(&file).expect("serializable capability contract");
    assert!(
        serialized.contains("dialect = \"anthropic-effort\""),
        "{serialized}"
    );
    let reparsed = ConfigFile::parse(&serialized).expect("the serialized contract");
    assert_eq!(reparsed, file);
}

#[test]
fn policy_spellings_agree_with_the_parsed_form() {
    for spelling in ApprovalMode::spellings() {
        assert_eq!(
            ApprovalMode::parse(spelling)
                .expect("a known mode")
                .as_str(),
            *spelling
        );
    }
    for spelling in BackgroundExit::spellings() {
        assert_eq!(
            BackgroundExit::parse(spelling)
                .expect("a known policy")
                .as_str(),
            *spelling
        );
    }

    // The hand-written spellings and serde's must agree: diagnostics list
    // one set and files are parsed with the other.
    let file = ConfigFile::parse(
        "[approval]\nmode = \"allow-all\"\n\n[background]\nexit_policy = \"stop\"\n",
    )
    .expect("policies");
    assert_eq!(
        file.approval.expect("approval").mode,
        Some(ApprovalMode::AllowAll)
    );
    assert_eq!(
        file.background.expect("background").exit_policy,
        Some(BackgroundExit::Stop)
    );
}
