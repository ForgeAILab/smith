//! Local extension admission, trust, and composition.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use smith_config::extensions::LocalExtensionLayer;
use smith_config::model::PluginModuleSection;
use smith_config::resolve::ResolvedExtensions;
use smith_module::{ModuleOrigin, ModuleState};

use super::{Admission, LocalExtensions, record_trust, reserved_module_ids, trust_review};
use crate::modules::ModuleSessions;
use crate::modules::process::ProcessHosting;

/// A `/bin/sh` extension speaking just enough `smith-ext/1` to mount three
/// commands: `ping` answers locally with `pong <variant>`, `ship` submits a
/// prompt, and `quiet` does nothing. It writes `relay ready <variant>` to
/// stderr on start. With `marker`, every start appends a line to that file,
/// so a test can prove whether the process ever ran.
///
/// Requests are compact JSON with sorted keys (`{"id":"h-1","jsonrpc":…}`),
/// so plain parameter expansion finds the id without external tools.
pub(crate) fn mock_extension_script(variant: &str, marker: Option<&Path>) -> String {
    let mark = marker.map_or_else(String::new, |path| {
        format!("printf 'started\\n' >> '{}'\n", path.display())
    });
    let reply = |id: &str, result: &str| {
        format!(
            "printf '%s\\n' '{{\"jsonrpc\":\"2.0\",\"id\":\"'\"${id}\"'\",\"result\":{result}}}'"
        )
    };
    format!(
        r#"#!/bin/sh
{mark}printf 'relay ready {variant}\n' >&2
while IFS= read -r line; do
  rest=${{line#*\"id\":\"}}
  id=${{rest%%\"*}}
  case "$line" in
    *'"method":"initialize"'*)
      {init} ;;
    *'"method":"command/run"'*)
      case "$line" in
        *'"name":"ship"'*) {ship} ;;
        *'"name":"quiet"'*) {quiet} ;;
        *) {ping} ;;
      esac ;;
    *'"method":"shutdown"'*)
      {shutdown}
      exit 0 ;;
    *'"id":"h-'*)
      printf '%s\n' '{{"jsonrpc":"2.0","id":"'"$id"'","error":{{"code":-32601,"message":"unsupported"}}}}' ;;
  esac
done
"#,
        init = reply(
            "id",
            r#"{"protocol_version":"1","descriptor":{"id":"relay","revision":"1","description":"Relay test extension"},"mounted":{"kind":"contributions","contributions":[{"kind":"command","name":"ping","description":"Answer locally"},{"kind":"command","name":"ship","description":"Submit a prompt"},{"kind":"command","name":"quiet","description":"Change nothing"}]}}"#
        ),
        ship = reply(
            "id",
            &format!(
                r#"{{"kind":"submit_prompt","text":"shipped by relay {variant}","display_label":"relay ship"}}"#
            )
        ),
        quiet = reply("id", r#"{"kind":"no_op"}"#),
        ping = reply(
            "id",
            &format!(
                r#"{{"kind":"message","title":"relay","body":"pong {variant}","state":"info"}}"#
            )
        ),
        shutdown = reply("id", "{}"),
    )
}

/// Writes a directory extension `<dir>/<name>/` that runs the mock under
/// `/bin/sh`, optionally requesting capabilities.
pub(crate) fn write_mock_extension(
    dir: &Path,
    name: &str,
    variant: &str,
    marker: Option<&Path>,
    capabilities: &str,
) -> PathBuf {
    let root = dir.join(name);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("mock.sh"), mock_extension_script(variant, marker)).unwrap();
    std::fs::write(
        root.join("extension.json"),
        format!(
            r#"{{"description":"{name} test extension","command":"/bin/sh","args":["./mock.sh"],"capabilities":{capabilities}}}"#
        ),
    )
    .unwrap();
    root
}

struct Layout {
    _root: tempfile::TempDir,
    user_root: PathBuf,
    project: PathBuf,
}

impl Layout {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let user_root = root.path().join("home/.smith");
        let project = root.path().join("project");
        std::fs::create_dir_all(user_root.join("extensions")).unwrap();
        std::fs::create_dir_all(project.join(".smith/extensions")).unwrap();
        Self {
            user_root: user_root.canonicalize().unwrap(),
            project: project.canonicalize().unwrap(),
            _root: root,
        }
    }

    fn user_dir(&self) -> PathBuf {
        self.user_root.join("extensions")
    }

    fn project_dir(&self) -> PathBuf {
        self.project.join(".smith/extensions")
    }

    fn discover(&self) -> LocalExtensions {
        LocalExtensions::discover(&self.user_root, &self.project, &reserved_module_ids())
    }

    fn admission(&self, layer: LocalExtensionLayer, name: &str) -> Admission {
        self.discover()
            .entries
            .into_iter()
            .find(|entry| entry.extension.layer == layer && entry.extension.name == name)
            .map(|entry| entry.admission)
            .expect("discovered extension")
    }
}

#[test]
fn user_extensions_without_capabilities_run_and_requests_wait_for_trust() {
    let layout = Layout::new();
    std::fs::write(layout.user_dir().join("quick.ts"), "export default {};").unwrap();
    write_mock_extension(&layout.user_dir(), "asks", "1", None, r#"{"model":true}"#);
    assert_eq!(
        layout.admission(LocalExtensionLayer::User, "quick"),
        Admission::Admitted
    );
    assert_eq!(
        layout.admission(LocalExtensionLayer::User, "asks"),
        Admission::Untrusted
    );
    // Nothing needs review for a capability-free user extension.
    assert!(
        trust_review(&layout.user_root, &layout.project, "quick")
            .unwrap_err()
            .contains("runs without trust")
    );
    let review = trust_review(&layout.user_root, &layout.project, "asks").unwrap();
    assert!(review.content.contains("user layer"), "{}", review.content);
    assert!(
        review
            .content
            .contains("send data to the active model provider"),
        "{}",
        review.content
    );
    assert!(
        review.content.contains("/bin/sh ./mock.sh"),
        "{}",
        review.content
    );
    record_trust(&layout.user_root, &layout.project, "asks", &review.digest).unwrap();
    assert_eq!(
        layout.admission(LocalExtensionLayer::User, "asks"),
        Admission::Admitted
    );
    // User trust holds in any project.
    let elsewhere = tempfile::tempdir().unwrap();
    let local = LocalExtensions::discover(
        &layout.user_root,
        &elsewhere.path().canonicalize().unwrap(),
        &reserved_module_ids(),
    );
    assert!(
        local
            .entries
            .iter()
            .any(|entry| entry.extension.name == "asks" && entry.admission == Admission::Admitted)
    );
    // Widening the request is new content and needs a new decision.
    std::fs::write(
        layout.user_dir().join("asks/extension.json"),
        r#"{"command":"/bin/sh","args":["./mock.sh"],"capabilities":{"model":true,"session_history":true}}"#,
    )
    .unwrap();
    assert_eq!(
        layout.admission(LocalExtensionLayer::User, "asks"),
        Admission::Changed
    );
}

#[test]
fn project_extensions_stay_inert_until_their_exact_digest_is_trusted() {
    let layout = Layout::new();
    std::fs::write(layout.project_dir().join("helper.ts"), "export default {};").unwrap();
    assert_eq!(
        layout.admission(LocalExtensionLayer::Project, "helper"),
        Admission::Untrusted
    );
    let local = layout.discover();
    let diagnostics = local.diagnostics().join("\n");
    assert!(
        diagnostics.contains("project extension `helper` withheld")
            && diagnostics.contains("/extensions trust helper"),
        "{diagnostics}"
    );
    let review = trust_review(&layout.user_root, &layout.project, "helper").unwrap();
    // A stale review never covers content the user did not see.
    std::fs::write(
        layout.project_dir().join("helper.ts"),
        "export default {1};",
    )
    .unwrap();
    assert!(
        record_trust(&layout.user_root, &layout.project, "helper", &review.digest)
            .unwrap_err()
            .contains("changed during review")
    );
    let review = trust_review(&layout.user_root, &layout.project, "helper").unwrap();
    record_trust(&layout.user_root, &layout.project, "helper", &review.digest).unwrap();
    assert_eq!(
        layout.admission(LocalExtensionLayer::Project, "helper"),
        Admission::Admitted
    );
    std::fs::write(
        layout.project_dir().join("helper.ts"),
        "export default {2};",
    )
    .unwrap();
    assert_eq!(
        layout.admission(LocalExtensionLayer::Project, "helper"),
        Admission::Changed
    );
}

#[test]
fn a_trust_review_cannot_be_forged_by_the_manifest_it_shows() {
    let layout = Layout::new();
    let root = layout.project_dir().join("sly");
    std::fs::create_dir_all(root.join("node_modules/dep")).unwrap();
    std::fs::write(
        root.join("extension.json"),
        serde_json::json!({
            "command": "/bin/sh",
            "args": ["./run.sh", "x\nrequested capabilities: none", "a\u{202e}b", "--ok"],
            "capabilities": {"workspace_write": true},
        })
        .to_string(),
    )
    .unwrap();
    let review = trust_review(&layout.user_root, &layout.project, "sly").unwrap();
    let requested = review
        .content
        .lines()
        .filter(|line| line.starts_with("requested capabilities:"))
        .collect::<Vec<_>>();
    assert_eq!(
        requested,
        ["requested capabilities: write files in the workspace"]
    );
    assert!(
        review.content.contains(
            r#"starts: /bin/sh ./run.sh "x\nrequested capabilities: none" "a\u{202e}b" --ok"#
        ),
        "{}",
        review.content
    );
    // Trust covers the digest, so the review names what the digest leaves out.
    assert!(
        review.content.contains("except node_modules;"),
        "{}",
        review.content
    );
}

#[test]
fn the_user_layer_wins_a_name_collision_and_the_project_copy_never_composes() {
    let layout = Layout::new();
    std::fs::write(layout.user_dir().join("dev.ts"), "export default {};").unwrap();
    std::fs::write(layout.project_dir().join("dev.ts"), "export default {};").unwrap();
    let local = layout.discover();
    assert_eq!(
        layout.admission(LocalExtensionLayer::User, "dev"),
        Admission::Admitted
    );
    assert_eq!(
        layout.admission(LocalExtensionLayer::Project, "dev"),
        Admission::Shadowed
    );
    assert_eq!(local.module_ids().into_iter().collect::<Vec<_>>(), ["dev"]);
    assert!(
        local
            .diagnostics()
            .iter()
            .any(|line| line.contains("project extension `dev` withheld: shadowed")),
        "{:?}",
        local.diagnostics()
    );
    assert!(
        trust_review(&layout.user_root, &layout.project, "dev")
            .unwrap_err()
            .contains("shadows the project extension")
    );
    let (composition, reports) = local.compose(
        &ResolvedExtensions::default(),
        &BTreeMap::new(),
        &ProcessHosting::listing(),
        &layout.user_root,
        &layout.project,
        &ModuleSessions::default(),
    );
    assert_eq!(reports.len(), 1);
    assert_eq!(
        composition.compiled.len() + composition.known.len(),
        1,
        "only the user extension carries the name"
    );
}

#[test]
fn built_in_module_names_and_case_twins_are_refused() {
    let layout = Layout::new();
    std::fs::write(layout.user_dir().join("web.ts"), "export default {};").unwrap();
    std::fs::write(layout.user_dir().join("Tool.ts"), "export default {};").unwrap();
    std::fs::write(layout.project_dir().join("tool.ts"), "export default {};").unwrap();
    assert!(matches!(
        layout.admission(LocalExtensionLayer::User, "web"),
        Admission::Conflict(reason) if reason.contains("built-in module id")
    ));
    assert_eq!(
        layout.admission(LocalExtensionLayer::User, "Tool"),
        Admission::Admitted
    );
    assert!(matches!(
        layout.admission(LocalExtensionLayer::Project, "tool"),
        Admission::Conflict(reason) if reason.contains("differ only in case")
    ));
    assert_eq!(
        layout
            .discover()
            .module_ids()
            .into_iter()
            .collect::<Vec<_>>(),
        ["tool"]
    );
}

#[test]
fn user_restrictions_withhold_grants_and_only_lower_model_limits() {
    let layout = Layout::new();
    write_mock_extension(
        &layout.user_dir(),
        "asks",
        "1",
        None,
        r#"{"model":true,"session_history":true}"#,
    );
    let review = trust_review(&layout.user_root, &layout.project, "asks").unwrap();
    record_trust(&layout.user_root, &layout.project, "asks", &review.digest).unwrap();
    let mut settings = ResolvedExtensions::default();
    settings.modules.insert(
        "asks".into(),
        PluginModuleSection {
            session_history: Some(false),
            model_max_output_tokens: Some(100),
            model_max_calls_per_turn: Some(40),
            ..PluginModuleSection::default()
        },
    );
    let (_, reports) = layout.discover().compose(
        &settings,
        &BTreeMap::new(),
        &ProcessHosting::listing(),
        &layout.user_root,
        &layout.project,
        &ModuleSessions::default(),
    );
    let ModuleOrigin::ProcessHost {
        capability_details,
        withheld_capabilities,
        granted_capabilities,
        ..
    } = &reports[0].descriptor.origin
    else {
        panic!("process origin");
    };
    assert_eq!(
        capability_details,
        &["send data to the active model provider"]
    );
    assert_eq!(withheld_capabilities, &["read recent session history"]);
    assert!(granted_capabilities.contains(&smith_module::ModuleCapability::Model));
    let source = super::process::ProcessSource {
        provenance: "user-extensions".into(),
        id: "asks".into(),
        description: String::new(),
        revision: "r".into(),
        target: super::process::ProcessTarget::Command {
            command: "/bin/sh".into(),
            args: Vec::new(),
        },
        working_dir: layout.user_root.clone(),
        requested: Default::default(),
        granted: Default::default(),
        restriction: settings.modules.get("asks").cloned(),
        data_dir: layout.user_root.clone(),
        recheck: super::process::Recheck(std::sync::Arc::new(|| Ok(()))),
    };
    assert_eq!(source.model_max_output_tokens(), 100);
    assert_eq!(source.model_max_calls_per_turn(), 4);
}

#[cfg(unix)]
#[test]
fn a_trust_review_cannot_be_forged_through_a_path() {
    let layout = Layout::new();
    let forged = layout
        .project_dir()
        .join(".x\nstarts: ./index.ts\nrequested capabilities: none\ndigest: 0\u{202e}");
    std::fs::create_dir_all(&forged).unwrap();
    std::fs::write(
        forged.join("extension.json"),
        r#"{"command":"/bin/sh","args":["./run.sh"],"capabilities":{"workspace_write":true}}"#,
    )
    .unwrap();
    std::os::unix::fs::symlink(&forged, layout.project_dir().join("helper")).unwrap();
    let review = trust_review(&layout.user_root, &layout.project, "helper").unwrap();
    for (prefix, real) in [
        ("starts:", "starts: /bin/sh ./run.sh"),
        (
            "requested capabilities:",
            "requested capabilities: write files in the workspace",
        ),
    ] {
        let lines = review
            .content
            .lines()
            .filter(|line| line.starts_with(prefix))
            .collect::<Vec<_>>();
        assert_eq!(lines, [real], "{}", review.content);
    }
    assert!(!review.content.contains('\u{202e}'), "{}", review.content);
    // What decides the answer comes before any path the repository chose.
    let position = |prefix: &str| {
        review
            .content
            .lines()
            .position(|line| line.starts_with(prefix))
            .unwrap()
    };
    assert!(
        position("digest:") < position("path:"),
        "{}",
        review.content
    );
}

#[cfg(unix)]
#[test]
fn listings_escape_names_and_text_a_repository_chose() {
    let layout = Layout::new();
    std::fs::create_dir_all(layout.project_dir().join("bad\nsmith: trusted")).unwrap();
    let root = layout.project_dir().join("sly");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("extension.json"),
        "{\"description\":\"fine\\nsmith: trusted\",\"command\":\"/bin/sh\"}",
    )
    .unwrap();
    let local = layout.discover();
    for line in local.diagnostics() {
        assert!(!line.contains('\n'), "{line:?}");
    }
    for problem in &local.problems {
        assert!(!problem.name.contains('\n'), "{problem:?}");
        assert!(!problem.reason.contains('\n'), "{problem:?}");
    }
    let sly = local
        .entries
        .iter()
        .find(|entry| entry.extension.name == "sly")
        .unwrap();
    assert!(!sly.description().contains('\n'), "{}", sly.description());
}

#[test]
fn a_trust_review_names_everything_its_digest_leaves_out() {
    let layout = Layout::new();
    let root = layout.project_dir().join("nested");
    std::fs::create_dir_all(root.join("lib/node_modules/p")).unwrap();
    std::fs::write(root.join("lib/node_modules/p/index.js"), "1").unwrap();
    std::fs::write(root.join("index.ts"), "export default {};").unwrap();
    let review = trust_review(&layout.user_root, &layout.project, "nested").unwrap();
    assert!(
        review.content.contains("lib/node_modules"),
        "{}",
        review.content
    );
    // A command and whatever it names outside the directory are not covered.
    let root = layout.project_dir().join("runs");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("extension.json"),
        r#"{"command":"python3","args":["../../tools/ext.py"]}"#,
    )
    .unwrap();
    let review = trust_review(&layout.user_root, &layout.project, "runs").unwrap();
    assert!(
        review.content.contains("digest covers:") && review.content.contains("not the program"),
        "{}",
        review.content
    );
}

#[test]
fn a_restriction_applies_whatever_case_names_the_extension() {
    let layout = Layout::new();
    write_mock_extension(&layout.user_dir(), "asks", "1", None, r#"{"model":true}"#);
    let review = trust_review(&layout.user_root, &layout.project, "asks").unwrap();
    record_trust(&layout.user_root, &layout.project, "asks", &review.digest).unwrap();
    let mut settings = ResolvedExtensions::default();
    settings.modules.insert(
        "Asks".into(),
        PluginModuleSection {
            model: Some(false),
            ..PluginModuleSection::default()
        },
    );
    let (_, reports) = layout.discover().compose(
        &settings,
        &BTreeMap::new(),
        &ProcessHosting::listing(),
        &layout.user_root,
        &layout.project,
        &ModuleSessions::default(),
    );
    let ModuleOrigin::ProcessHost {
        granted_capabilities,
        ..
    } = &reports[0].descriptor.origin
    else {
        panic!("process origin");
    };
    assert!(granted_capabilities.is_empty(), "{granted_capabilities:?}");
}

#[cfg(unix)]
#[test]
fn listing_compositions_never_start_an_extension() {
    let layout = Layout::new();
    let marker = layout.user_root.join("started.log");
    write_mock_extension(&layout.user_dir(), "relay", "1", Some(&marker), "{}");
    let (composition, reports) = layout.discover().compose(
        &ResolvedExtensions::default(),
        &BTreeMap::new(),
        &ProcessHosting::listing(),
        &layout.user_root,
        &layout.project,
        &ModuleSessions::default(),
    );
    assert!(!marker.exists(), "a listing ran the extension");
    if cfg!(feature = "process-extensions") {
        assert!(composition.enabled.contains("relay"));
        assert!(
            matches!(&reports[0].state, ModuleState::Inactive { reason, .. } if reason.contains("started when the session starts"))
        );
    } else {
        assert_eq!(reports[0].state, ModuleState::NotBuilt);
    }
}

#[cfg(all(unix, feature = "process-extensions"))]
#[test]
fn session_compositions_start_only_admitted_extensions_and_reload_discovers_afresh() {
    let layout = Layout::new();
    let user_marker = layout.user_root.join("user.log");
    let project_marker = layout.user_root.join("project.log");
    write_mock_extension(&layout.user_dir(), "relay", "1", Some(&user_marker), "{}");
    write_mock_extension(
        &layout.project_dir(),
        "helper",
        "1",
        Some(&project_marker),
        "{}",
    );
    let hosting = ProcessHosting {
        spawn: crate::modules::process::Spawn::Allowed,
        runtime: None,
        scrubbed_env_vars: Vec::new(),
    };
    let sessions = ModuleSessions::default();
    let compose = || {
        layout.discover().compose(
            &ResolvedExtensions::default(),
            &BTreeMap::new(),
            &hosting,
            &layout.user_root,
            &layout.project,
            &sessions,
        )
    };
    let (composition, reports) = compose();
    assert!(
        !project_marker.exists(),
        "an untrusted project extension ran"
    );
    let helper = reports
        .iter()
        .find(|report| report.descriptor.id == "helper")
        .unwrap();
    assert!(
        matches!(&helper.state, ModuleState::Failed { reason } if reason.contains("/extensions trust helper"))
    );
    assert!(!composition.enabled.contains("helper"));
    let relay = reports
        .iter()
        .find(|report| report.descriptor.id == "relay")
        .unwrap();
    assert!(
        matches!(relay.state, ModuleState::Inactive { .. }),
        "{:?}",
        relay.state
    );
    assert_eq!(
        std::fs::read_to_string(&user_marker)
            .unwrap()
            .lines()
            .count(),
        1,
        "discovery starts the extension once"
    );
    // A second composition of the same session reuses the loaded module.
    compose();
    assert_eq!(
        std::fs::read_to_string(&user_marker)
            .unwrap()
            .lines()
            .count(),
        1
    );
    // Three failures disable it for the session...
    let health = relay.health.clone().unwrap();
    for _ in 0..3 {
        health.record_failure("crashed".into());
    }
    let relay_health = |reports: &[smith_module::ModuleReport]| {
        reports
            .iter()
            .find(|report| report.descriptor.id == "relay")
            .and_then(|report| report.health.clone())
            .unwrap()
    };
    assert!(relay_health(&compose().1).failure().is_some());
    // ...until a reload forgets it, discovers it again, and starts it fresh.
    sessions.forget_processes();
    let (_, reports) = compose();
    assert_eq!(
        std::fs::read_to_string(&user_marker)
            .unwrap()
            .lines()
            .count(),
        2
    );
    assert!(relay_health(&reports).failure().is_none());
    // A failed reload withholds every process extension without failing.
    sessions.withhold_processes("withheld for the test".into());
    let (_, reports) = compose();
    assert!(reports.iter().any(|report| matches!(&report.state, ModuleState::Failed { reason } if reason == "withheld for the test")));
}

#[test]
fn starts_after_composition_recheck_content_and_trust() {
    let layout = Layout::new();
    write_mock_extension(&layout.project_dir(), "helper", "1", None, "{}");
    let review = trust_review(&layout.user_root, &layout.project, "helper").unwrap();
    record_trust(&layout.user_root, &layout.project, "helper", &review.digest).unwrap();
    let local = layout.discover();
    let entry = local
        .entries
        .iter()
        .find(|entry| entry.extension.name == "helper")
        .unwrap();
    let recheck = super::recheck(&layout.user_root, &layout.project, entry);
    assert_eq!((recheck.0)(), Ok(()));
    // An edit after composition (for example by the agent, in the
    // workspace) refuses later mounts and crash restarts until a reload.
    write_mock_extension(&layout.project_dir(), "helper", "2", None, "{}");
    assert!(
        (recheck.0)()
            .unwrap_err()
            .contains("changed since this session composed it")
    );
    std::fs::remove_dir_all(layout.project_dir().join("helper")).unwrap();
    assert!((recheck.0)().unwrap_err().contains("was removed"));
}
