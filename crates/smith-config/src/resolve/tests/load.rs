// load behavior tests.

    #[test]
    fn environment_names_follow_the_setting_key() {
        assert_eq!(env_name("model"), "SMITH_MODEL");
        assert_eq!(
            env_name("context.output_reserve"),
            "SMITH_CONTEXT_OUTPUT_RESERVE"
        );
        for (key, _) in SETTINGS {
            assert_eq!(setting_for_env(&env_name(key)), Some(*key), "{key}");
        }
    }

    #[test]
    fn image_generation_defaults_follow_provider_support_and_keep_provenance() {
        fn defaults(kind: &str, endpoint: Option<&str>, explicit: Option<bool>) -> Provenance {
            let mut entries = vec![
                Contribution {
                    key: "provider".to_owned(),
                    value: SettingValue::Text("active".to_owned()),
                    source: Source::built_in("provider"),
                },
                Contribution {
                    key: "providers.active.kind".to_owned(),
                    value: SettingValue::Text(kind.to_owned()),
                    source: Source::built_in("kind"),
                },
            ];
            if let Some(endpoint) = endpoint {
                entries.push(Contribution {
                    key: "providers.active.base_url".to_owned(),
                    value: SettingValue::Text(endpoint.to_owned()),
                    source: Source::built_in("base_url"),
                });
            }
            if let Some(enabled) = explicit {
                entries.push(Contribution {
                    key: "tools.image_generation.enabled".to_owned(),
                    value: SettingValue::Flag(enabled),
                    source: Source::built_in("explicit image setting"),
                });
            }
            let mut provenance = Provenance::default();
            provenance.extend(entries);
            apply_image_generation_defaults(&mut provenance);
            provenance
        }

        let chatgpt = defaults(crate::model::KIND_CHATGPT_RESPONSES, None, None);
        assert_eq!(
            chatgpt.explain("tools.image_generation.enabled").unwrap().value,
            SettingValue::Flag(true)
        );
        assert_eq!(
            chatgpt.explain("tools.image_generation.model").unwrap().value,
            SettingValue::Text("gpt-image-2".to_owned())
        );
        assert_eq!(
            defaults(
                crate::model::KIND_OPENAI_COMPATIBLE,
                Some(crate::catalog::OPENAI_ENDPOINT),
                None,
            )
            .explain("tools.image_generation.enabled")
            .unwrap()
            .value,
            SettingValue::Flag(true)
        );
        assert_eq!(
            defaults(
                crate::model::KIND_OPENAI_COMPATIBLE,
                Some("https://open.bigmodel.cn/api/paas/v4"),
                None,
            )
            .explain("tools.image_generation.enabled")
            .unwrap()
            .value,
            SettingValue::Flag(false),
            "a GLM compatible endpoint stays excluded"
        );
        assert_eq!(
            defaults(crate::model::KIND_FAKE, None, Some(false))
                .explain("tools.image_generation.enabled")
                .unwrap()
                .value,
            SettingValue::Flag(false)
        );
        assert_eq!(
            chatgpt.explain("tools.image_generation.quality").unwrap().value,
            SettingValue::Text("auto".to_owned())
        );
        assert_eq!(
            chatgpt.explain("tools.image_generation.size").unwrap().value,
            SettingValue::Text("auto".to_owned())
        );
    }

    #[test]
    fn keys_with_punctuation_are_quoted_so_they_round_trip() {
        assert_eq!(
            join_key(&["models", "acme/example-model", "context_tokens"]),
            "models.\"acme/example-model\".context_tokens"
        );
        assert_eq!(
            unquote_segment("\"acme/example-model\""),
            "acme/example-model"
        );
        assert_eq!(unquote_segment("plain"), "plain");
    }

    #[test]
    fn a_near_miss_is_suggested_and_a_distant_one_is_not() {
        let known = ["model", "provider", "profile"];
        assert_eq!(
            nearest("modle", known.into_iter()),
            vec!["model".to_owned()]
        );
        assert!(nearest("wildly-different", known.into_iter()).is_empty());
    }

    #[test]
    fn serde_unknown_field_messages_yield_the_key_and_its_alternatives() {
        let (key, candidates) = unknown_field(
            "unknown field `output_reserv`, expected one of `output_reserve`, `reasoning_reserve`",
        )
        .expect("an unknown-field message");
        assert_eq!(key, "output_reserv");
        assert_eq!(candidates, vec!["output_reserve", "reasoning_reserve"]);
        let (key, candidates) =
            unknown_field("unknown field `runtme`, expected `runtime` or `modules`")
                .expect("a two-field message");
        assert_eq!(key, "runtme");
        assert_eq!(candidates, vec!["runtime", "modules"]);
        let (_, candidates) = unknown_field("unknown field `x`, expected `enabled`")
            .expect("a one-field message");
        assert_eq!(candidates, vec!["enabled"]);
        assert!(unknown_field("invalid type: string, expected u32").is_none());
    }

    #[test]
    fn positions_count_lines_and_columns_from_one() {
        let text = "a = 1\nbb = 2\n";
        assert_eq!(position(text, 0).to_string(), "line 1, column 1");
        assert_eq!(position(text, 6).to_string(), "line 2, column 1");
        assert_eq!(position(text, 8), Position { line: 2, column: 3 });
    }
