//! `[extensions]` resolution: the runner and per-extension narrowing are
//! user-file-only, and every other layer's attempt is ignored and reported.

use std::fs;
use std::path::PathBuf;

use smith_config::model::{ConfigFile, ModuleEndpointRestriction};
use smith_config::resolve::{
    ConfigError, KnownPlugin, Layer, ResolveRequest, ResolvedExtensions, resolve,
    resolve_plugin_selection,
};
use tempfile::TempDir;

const BASE: &str = r#"
default_profile = "work"
[profiles.work]
provider = "local"
model = "example-model"
[providers.local]
kind = "fake"
[models."local/example-model"]
context_tokens = 128000
max_input_tokens = 124000
max_output_tokens = 4096
"#;

const USER: &str = r#"
[extensions]
runtime = "bun"

[extensions.modules."review-mode"]
model = false
network = ["api.example.com"]

[extensions.quick]
session_history = false
model_max_output_tokens = 1024
model_max_calls_per_turn = 2
"#;

struct Fixture {
    home: TempDir,
    project: TempDir,
}

impl Fixture {
    fn new() -> Self {
        let fixture = Self {
            home: tempfile::tempdir().expect("isolated user root"),
            project: tempfile::tempdir().expect("isolated project root"),
        };
        fs::create_dir_all(fixture.home.path().join(".smith")).expect("user directory");
        fs::create_dir_all(fixture.project.path().join(".smith")).expect("project directory");
        fixture.write_project("");
        fixture
    }

    fn write_project(&self, text: &str) {
        fs::write(
            self.project.path().join(".smith/config.toml"),
            format!("{BASE}\n{text}"),
        )
        .expect("project config");
    }

    fn write_project_local(&self, text: &str) {
        fs::write(self.project.path().join(".smith/config.local.toml"), text)
            .expect("project-local config");
    }

    fn write_user(&self, text: &str) {
        fs::write(self.home.path().join(".smith/config.toml"), text).expect("user config");
    }

    fn user_file(&self) -> PathBuf {
        self.home
            .path()
            .canonicalize()
            .expect("canonical home")
            .join(".smith/config.toml")
    }

    fn request(&self) -> ResolveRequest {
        ResolveRequest::new(self.project.path()).with_home_dir(self.home.path())
    }

    fn extensions(&self) -> ResolvedExtensions {
        resolve(&self.request())
            .expect("configuration resolves")
            .extensions
    }
}

/// The user-only values `USER` writes, checked field by field.
fn assert_user_values(extensions: &ResolvedExtensions, fixture: &Fixture) {
    let runtime = extensions.runtime.as_ref().expect("user runtime");
    assert_eq!(runtime.value, "bun");
    assert_eq!(runtime.source.layer, Layer::UserFile);
    assert_eq!(runtime.source.key, "extensions.runtime");
    assert_eq!(runtime.source.file, Some(fixture.user_file()));

    assert_eq!(
        extensions
            .modules
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["quick", "review-mode"]
    );
    let review = &extensions.modules["review-mode"];
    assert_eq!(review.model, Some(false));
    assert_eq!(
        review.network,
        Some(ModuleEndpointRestriction::Hosts(vec![
            "api.example.com".to_owned()
        ]))
    );
    let quick = &extensions.modules["quick"];
    assert_eq!(quick.session_history, Some(false));
    assert_eq!(quick.model, None, "nothing is granted by omission");
    assert_eq!(quick.model_max_output_tokens, Some(1024));
    assert_eq!(quick.model_max_calls_per_turn, Some(2));
}

#[test]
fn nothing_configured_resolves_to_smith_defaults() {
    let fixture = Fixture::new();
    assert_eq!(fixture.extensions(), ResolvedExtensions::default());
}

#[test]
fn the_user_file_selects_the_runtime_and_narrows_extensions() {
    let fixture = Fixture::new();
    fixture.write_user(USER);
    let extensions = fixture.extensions();
    assert_user_values(&extensions, &fixture);
    assert!(
        extensions.ignored_settings.is_empty(),
        "{:#?}",
        extensions.ignored_settings
    );
}

#[test]
fn project_and_project_local_overrides_are_ignored_and_reported() {
    let fixture = Fixture::new();
    fixture.write_user(USER);
    fixture.write_project(
        r#"
[extensions]
runtime = "/tmp/not-the-users-runner"

[extensions.quick]
model = true
session_history = true
model_max_output_tokens = 4096

[extensions.helper]
workspace_write = true
"#,
    );
    fixture.write_project_local("[extensions]\nruntime = \"deno\"\n");
    let extensions = fixture.extensions();

    // The user's values stand exactly as written; nothing was merged in.
    assert_user_values(&extensions, &fixture);
    assert!(!extensions.modules.contains_key("helper"));

    let ignored = &extensions.ignored_settings;
    let mentions = |needle: &str, file: &str| {
        ignored
            .iter()
            .any(|line| line.contains(needle) && line.contains(file) && line.contains("ignored"))
    };
    assert!(
        mentions("extensions.runtime", "config.toml"),
        "{ignored:#?}"
    );
    assert!(
        mentions("extensions.runtime", "config.local.toml"),
        "{ignored:#?}"
    );
    assert!(
        mentions("extensions.modules", ".smith/config.toml"),
        "{ignored:#?}"
    );
    assert_eq!(ignored.len(), 3, "{ignored:#?}");
}

#[test]
fn a_project_alone_cannot_set_a_runtime_or_create_restrictions() {
    let fixture = Fixture::new();
    fixture.write_project("[extensions]\nruntime = \"node\"\n\n[extensions.quick]\nmodel = true\n");
    let extensions = fixture.extensions();
    assert_eq!(extensions.runtime, None);
    assert!(extensions.modules.is_empty());
    assert_eq!(extensions.ignored_settings.len(), 2);
}

#[test]
fn profile_overrides_are_ignored_and_reported() {
    let fixture = Fixture::new();
    fixture.write_user(&format!(
        "{USER}\n[profiles.work.extensions]\nruntime = \"deno\"\n\n[profiles.work.extensions.modules.quick]\nmodel = true\n"
    ));
    fixture.write_project(
        "[profiles.work.extensions.review-mode]\nmodel = true\nmodel_max_calls_per_turn = 4\n",
    );
    let resolution = resolve(&fixture.request()).expect("configuration resolves");
    assert_eq!(
        resolution.config.profile.as_ref().map(|p| p.value.as_str()),
        Some("work")
    );
    let extensions = resolution.extensions;
    assert_user_values(&extensions, &fixture);

    // A selected profile's value is reported once per written location, not
    // once per projection; the winning projection names the selected profile.
    let ignored = &extensions.ignored_settings;
    let lines = |key: &str| -> Vec<&String> {
        ignored
            .iter()
            .filter(|line| line.contains(&format!("key `{key}`")))
            .collect()
    };
    let runtime = lines("profiles.work.extensions.runtime");
    assert_eq!(runtime.len(), 1, "{ignored:#?}");
    assert!(runtime[0].contains("(selected profile)"), "{ignored:#?}");
    let modules = lines("profiles.work.extensions.modules");
    assert_eq!(modules.len(), 2, "user and project files: {ignored:#?}");
    let user_file = fixture.user_file().display().to_string();
    assert!(
        modules.iter().any(|line| line.contains(&user_file)),
        "{ignored:#?}"
    );
    assert!(
        modules
            .iter()
            .any(|line| !line.contains(&user_file) && line.contains("(selected profile)")),
        "{ignored:#?}"
    );
    assert_eq!(ignored.len(), 3, "{ignored:#?}");
}

#[test]
fn an_unselected_profile_is_reported_too() {
    let fixture = Fixture::new();
    fixture.write_user(USER);
    fixture.write_project(
        r#"
[profiles.other]
provider = "local"
model = "example-model"

[profiles.other.extensions]
runtime = "deno"
"#,
    );
    let extensions = fixture.extensions();
    assert_user_values(&extensions, &fixture);
    assert_eq!(extensions.ignored_settings.len(), 1);
    assert!(extensions.ignored_settings[0].contains("profiles.other.extensions.runtime"));
}

#[test]
fn model_limits_above_the_defaults_are_dropped_and_reported() {
    let fixture = Fixture::new();
    fixture.write_user(
        r#"
[extensions.greedy]
model = false
model_max_output_tokens = 8192
model_max_calls_per_turn = 10

[extensions.modest]
model_max_output_tokens = 4096
model_max_calls_per_turn = 1
"#,
    );
    let extensions = fixture.extensions();
    let greedy = &extensions.modules["greedy"];
    assert_eq!(greedy.model, Some(false), "other narrowing still applies");
    assert_eq!(greedy.model_max_output_tokens, None);
    assert_eq!(greedy.model_max_calls_per_turn, None);
    let modest = &extensions.modules["modest"];
    assert_eq!(modest.model_max_output_tokens, Some(4096));
    assert_eq!(modest.model_max_calls_per_turn, Some(1));
    assert_eq!(
        extensions.ignored_settings,
        [
            "extensions.modules.greedy.model_max_calls_per_turn ignored: may only lower the default of 4",
            "extensions.modules.greedy.model_max_output_tokens ignored: may only lower the default of 4096",
        ]
    );
}

#[test]
fn an_invalid_user_runtime_is_an_error_and_a_project_one_is_not() {
    let fixture = Fixture::new();
    fixture.write_user("[extensions]\nruntime = \"python\"\n");
    match resolve(&fixture.request()) {
        Err(ConfigError::InvalidValue { source, message }) => {
            assert_eq!(source.layer, Layer::UserFile);
            assert_eq!(source.key, "extensions.runtime");
            assert!(message.contains("absolute"), "{message}");
        }
        other => panic!("expected an invalid runtime, got {other:?}"),
    }

    let fixture = Fixture::new();
    fixture.write_user("[extensions]\nruntime = \"/opt/homebrew/bin/bun\"\n");
    fixture.write_project("[extensions]\nruntime = \"relative/runner\"\n");
    let extensions = fixture.extensions();
    assert_eq!(
        extensions.runtime.map(|runtime| runtime.value).as_deref(),
        Some("/opt/homebrew/bin/bun")
    );
    assert_eq!(extensions.ignored_settings.len(), 1);
}

#[test]
fn a_misspelled_user_field_is_refused_with_a_suggestion() {
    let fixture = Fixture::new();
    fixture.write_user("[extensions]\nruntme = \"bun\"\n");
    match resolve(&fixture.request()) {
        Err(ConfigError::UnknownKey {
            key, suggestions, ..
        }) => {
            assert_eq!(key, "runtme");
            assert!(
                suggestions.iter().any(|s| s == "runtime"),
                "{suggestions:?}"
            );
        }
        other => panic!("expected an unknown key, got {other:?}"),
    }
}

#[test]
fn the_runtime_is_not_an_environment_setting() {
    let fixture = Fixture::new();
    let request = fixture
        .request()
        .with_env([("SMITH_EXTENSIONS_RUNTIME", "/tmp/runner")]);
    assert!(matches!(
        resolve(&request),
        Err(ConfigError::UnknownKey { .. })
    ));
}

#[test]
fn a_plugin_named_extensions_keeps_its_own_restrictions() {
    let fixture = Fixture::new();
    fixture.write_user("[plugins.extensions.modules.\"extensions/tool\"]\nmodel = false\n");
    let request = fixture.request().with_known_plugins(vec![KnownPlugin {
        name: "extensions".to_owned(),
        default_enabled: true,
    }]);
    let resolution = resolve(&request).expect("configuration resolves");
    assert_eq!(resolution.extensions, ResolvedExtensions::default());
    assert_eq!(
        resolution.config.plugins["extensions"].modules["extensions/tool"].model,
        Some(false)
    );
}

#[test]
fn plugin_selection_resolves_extensions_without_a_provider() {
    let fixture = Fixture::new();
    fixture.write_user(USER);
    fixture.write_project("[extensions]\nruntime = \"deno\"\n");
    let selection = resolve_plugin_selection(&fixture.request()).expect("selection");
    assert_user_values(&selection.extensions, &fixture);
    assert_eq!(selection.extensions.ignored_settings.len(), 1);
}

#[test]
fn the_section_round_trips_through_the_file_model() {
    let file = ConfigFile::parse(USER).expect("user file parses");
    let section = file.extensions.as_ref().expect("extensions section");
    assert_eq!(section.runtime.as_deref(), Some("bun"));
    assert_eq!(section.modules.len(), 2);
    let text = toml::to_string(&file).expect("serializes");
    assert!(text.contains("[extensions.modules.quick]"), "{text}");
    assert_eq!(ConfigFile::parse(&text).expect("re-parses"), file);
}
