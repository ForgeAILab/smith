//! Process module declarations: scanning, validation, diffing, and grants.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::json;
use smith_config::trust::ContentDigest;
use smith_plugin::{
    InstalledState, InventoryDifference, ModuleCapabilities, PluginInventory, PluginSource,
    PluginStore, ProcessEntryKind, inspect,
};
use tempfile::TempDir;

fn fixture() -> (TempDir, PathBuf) {
    let temp = tempfile::tempdir().expect("fixture");
    let root = temp.path().canonicalize().expect("canonical fixture");
    (temp, root)
}

fn write(root: &Path, path: &str, body: impl AsRef<[u8]>) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().expect("parent")).expect("directory");
    fs::write(path, body).expect("fixture file");
}

fn smith_modules(root: &Path, modules: serde_json::Value) {
    write(
        root,
        ".smith-plugin/plugin.json",
        json!({"name": "relay", "modules": modules}).to_string(),
    );
}

fn reasons(inventory: &PluginInventory) -> String {
    inventory
        .not_loaded
        .iter()
        .map(|component| component.reason.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn entry(kind: &ProcessEntryKind) -> (&str, &ContentDigest, &[String]) {
    let ProcessEntryKind::Entry {
        relative,
        digest,
        args,
        ..
    } = kind
    else {
        panic!("expected an entry declaration, found {kind:?}");
    };
    (relative, digest, args)
}

fn command(kind: &ProcessEntryKind) -> (&str, &[String]) {
    let ProcessEntryKind::Command { command, args } = kind else {
        panic!("expected a command declaration, found {kind:?}");
    };
    (command, args)
}

#[test]
fn entry_process_modules_scan_with_stable_ids_and_digests() {
    let (_temp, root) = fixture();
    write(&root, "ext/index.ts", "export default 1;");
    write(&root, "helper.js", "console.log(1)");
    write(&root, "scripts/run.py", "print(1)");
    smith_modules(
        &root,
        json!([
            {"process": {"entry": "./ext/index.ts", "args": ["--watch", "--verbose"]},
             "capabilities": {"workspace_read": true, "network": ["api.example.test", "api.example.test"]}},
            {"process": {"entry": "./helper.js"}},
            {"process": {"entry": "./scripts/run.py"}, "name": "runner",
             "capabilities": {"model": true, "data_egress": ["logs.example.test", "api.example.test"]}}
        ]),
    );
    let inventory = inspect(&root, "relay").expect("inventory");
    assert!(inventory.not_loaded.is_empty(), "{}", reasons(&inventory));
    assert_eq!(inventory.modules, Vec::new());
    assert_eq!(
        inventory
            .process_modules
            .iter()
            .map(|module| module.id.as_str())
            .collect::<Vec<_>>(),
        ["relay/ext/index", "relay/helper", "relay/runner"]
    );

    let first = &inventory.process_modules[0];
    assert_eq!(first.name, None);
    let (relative, digest, args) = entry(&first.kind);
    assert_eq!(relative, "ext/index.ts");
    assert_eq!(*digest, ContentDigest::of(b"export default 1;"));
    assert_eq!(*args, ["--watch".to_owned(), "--verbose".to_owned()]);
    assert_eq!(
        first.capabilities,
        ModuleCapabilities {
            network: vec!["api.example.test".into()],
            workspace_read: true,
            ..Default::default()
        }
    );
    assert_eq!(
        first.target_label(),
        "process ./ext/index.ts --watch --verbose"
    );

    let plain = &inventory.process_modules[1];
    assert_eq!(entry(&plain.kind).0, "helper.js");
    assert!(entry(&plain.kind).2.is_empty());
    assert_eq!(plain.capabilities, ModuleCapabilities::default());
    assert_eq!(plain.target_label(), "process ./helper.js");

    // A declared name replaces the path-derived id basis.
    let named = &inventory.process_modules[2];
    assert_eq!(named.name.as_deref(), Some("runner"));
    assert_eq!(entry(&named.kind).0, "scripts/run.py");
    assert_eq!(named.target_label(), "process ./scripts/run.py");
    // Endpoints are sorted and deduplicated exactly as for wasm modules.
    assert_eq!(
        named.capabilities,
        ModuleCapabilities {
            model: true,
            data_egress: vec!["api.example.test".into(), "logs.example.test".into()],
            ..Default::default()
        }
    );
}

#[test]
fn command_process_modules_scan_with_names() {
    let (_temp, root) = fixture();
    smith_modules(
        &root,
        json!([
            {"process": {"command": "python3", "args": ["./ext.py"]},
             "name": "py-ext", "capabilities": {"session_notify": true}},
            {"process": {"command": "./tools/runner"}, "name": "local-runner"}
        ]),
    );
    let inventory = inspect(&root, "relay").expect("inventory");
    assert!(inventory.not_loaded.is_empty(), "{}", reasons(&inventory));
    assert_eq!(
        inventory
            .process_modules
            .iter()
            .map(|module| module.id.as_str())
            .collect::<Vec<_>>(),
        ["relay/local-runner", "relay/py-ext"]
    );
    let module = &inventory.process_modules[1];
    assert_eq!(module.name.as_deref(), Some("py-ext"));
    let (command, args) = command(&module.kind);
    assert_eq!(command, "python3");
    assert_eq!(*args, ["./ext.py".to_owned()]);
    assert!(module.capabilities.session_notify);
    assert_eq!(module.target_label(), "process python3 ./ext.py");
}

#[test]
fn wasm_and_process_modules_coexist() {
    let (_temp, root) = fixture();
    write(&root, "mod/mailbox.wasm", b"wasm-bytes");
    write(&root, "ext.ts", "export default 1;");
    smith_modules(
        &root,
        json!([
            {"wasm": "./mod/mailbox.wasm", "capabilities": {"workspace_write": true}},
            {"process": {"entry": "./ext.ts"}, "capabilities": {"plugin_data_read": true}}
        ]),
    );
    let inventory = inspect(&root, "relay").expect("inventory");
    assert!(inventory.not_loaded.is_empty(), "{}", reasons(&inventory));
    assert_eq!(
        inventory
            .modules
            .iter()
            .map(|module| module.id.as_str())
            .collect::<Vec<_>>(),
        ["relay/mod/mailbox"]
    );
    assert_eq!(
        inventory
            .process_modules
            .iter()
            .map(|module| module.id.as_str())
            .collect::<Vec<_>>(),
        ["relay/ext"]
    );
    assert!(inventory.modules[0].capabilities.workspace_write);
    assert!(inventory.process_modules[0].capabilities.plugin_data_read);
}

#[test]
fn process_declarations_with_invalid_paths_or_capabilities_are_not_loaded() {
    let (_temp, root) = fixture();
    write(&root, "ext.ts", "export default 1;");
    fs::create_dir_all(root.join("scripts")).expect("directory");
    smith_modules(
        &root,
        json!([
            {"process": {"entry": "./../evil.ts"}},
            {"process": {"entry": "./missing.ts"}},
            {"process": {"entry": "./scripts"}},
            {"process": {"entry": "./ext.ts"}, "capabilities": {"network": ["Bad Host"]}},
            {"process": {"entry": "./ext.ts"}, "capabilities": {"data_egress": ["api.EXAMPLE.test"]}}
        ]),
    );
    let inventory = inspect(&root, "relay").expect("inventory");
    assert!(inventory.process_modules.is_empty());
    let problems = reasons(&inventory);
    for expected in [
        "`./../evil.ts` escapes the plugin root",
        "`./missing.ts` is missing",
        "process entry must be a regular file",
        "network grants must name exact lowercase hosts or HTTP origins",
    ] {
        assert!(problems.contains(expected), "{problems}");
    }
}

#[test]
fn process_declarations_with_invalid_shapes_are_not_loaded() {
    let (_temp, root) = fixture();
    write(&root, "ext.ts", "export default 1;");
    smith_modules(
        &root,
        json!([
            {"wasm": "./ext.ts", "process": {"entry": "./ext.ts"}},
            {"process": {"entry": "./ext.ts"}, "unknown": 1},
            {"process": {"entry": "./ext.ts", "entrypoint": "./ext.ts"}},
            {"process": {"entry": "./ext.ts", "command": "node"}},
            {"process": {"args": []}},
            {"process": {"command": "python3"}},
            {"entry": "./ext.ts"}
        ]),
    );
    let inventory = inspect(&root, "relay").expect("inventory");
    assert!(inventory.process_modules.is_empty());
    let problems = reasons(&inventory);
    for expected in [
        "module cannot declare both wasm and process",
        "unknown field `unknown`",
        "unknown field `entrypoint`",
        "process cannot declare both entry and command",
        "process must declare entry or command",
        "process command modules must declare a name",
        // Module-level entry shorthand is rejected as an unknown field.
        "unknown field `entry`",
    ] {
        assert!(problems.contains(expected), "{problems}");
    }
}

#[test]
fn process_commands_names_and_args_are_bounded() {
    let (_temp, root) = fixture();
    write(&root, "ext.ts", "export default 1;");
    let long_command = "x".repeat(257);
    let many_args: Vec<String> = (0..65).map(|index| index.to_string()).collect();
    let long_arg = "y".repeat(4097);
    smith_modules(
        &root,
        json!([
            {"process": {"command": "   "}, "name": "blank"},
            {"process": {"command": "python3\n"}, "name": "newline"},
            {"process": {"command": long_command}, "name": "long"},
            {"process": {"command": "python3", "args": many_args}, "name": "many"},
            {"process": {"command": "python3", "args": [long_arg]}, "name": "wide"},
            {"process": {"entry": "./ext.ts"}, "name": "bad name"}
        ]),
    );
    let inventory = inspect(&root, "relay").expect("inventory");
    assert!(inventory.process_modules.is_empty());
    let problems = reasons(&inventory);
    for expected in [
        "process command must not be empty",
        "process command must not contain NUL or newlines",
        "process command must be at most 256 bytes",
        "process modules accept at most 64 arguments",
        "process module arguments must be at most 4096 bytes",
        "invalid plugin or component name `bad name`",
    ] {
        assert!(problems.contains(expected), "{problems}");
    }
}

#[test]
fn process_and_wasm_modules_sharing_an_id_are_rejected() {
    let (_temp, root) = fixture();
    write(&root, "ext.wasm", b"wasm-bytes");
    write(&root, "ext.ts", "export default 1;");
    smith_modules(
        &root,
        json!([
            {"wasm": "./ext.wasm"},
            {"process": {"entry": "./ext.ts"}},
            {"process": {"entry": "./ext.ts"}}
        ]),
    );
    let inventory = inspect(&root, "relay").expect("inventory");
    assert_eq!(inventory.modules.len(), 1);
    assert_eq!(inventory.modules[0].id, "relay/ext");
    assert!(inventory.process_modules.is_empty());
    // Identical problems are deduplicated in the inventory surface.
    assert_eq!(inventory.not_loaded.len(), 1);
    assert!(
        inventory.not_loaded[0]
            .reason
            .contains("duplicate module id"),
        "{:?}",
        inventory.not_loaded
    );
}

#[test]
fn process_module_updates_detect_added_removed_and_changed() {
    let (_old, old_root) = fixture();
    write(&old_root, "ext.ts", b"old-ext");
    write(&old_root, "helper.py", b"helper-bytes");
    write(&old_root, "same.ts", b"same-bytes");
    write(&old_root, "mod.wasm", b"wasm-bytes");
    smith_modules(
        &old_root,
        json!([
            {"process": {"entry": "./ext.ts"}, "capabilities": {"workspace_read": true}},
            {"process": {"entry": "./helper.py"}, "name": "helper"},
            {"process": {"command": "python3"}, "name": "runner"},
            {"process": {"command": "deno"}, "name": "gone"},
            {"process": {"entry": "./same.ts"}},
            {"wasm": "./mod.wasm"}
        ]),
    );
    let old = inspect(&old_root, "relay").expect("old inventory");

    let (_new, new_root) = fixture();
    write(&new_root, "ext.ts", b"new-ext");
    write(&new_root, "helper.py", b"helper-bytes");
    write(&new_root, "same.ts", b"same-bytes");
    write(&new_root, "fresh.ts", b"fresh-bytes");
    write(&new_root, "mod.wasm", b"wasm-bytes");
    smith_modules(
        &new_root,
        json!([
            {"process": {"entry": "./ext.ts"}, "capabilities": {"model": true}},
            {"process": {"entry": "./helper.py", "args": ["--flag"]}, "name": "helper"},
            {"process": {"command": "python3", "args": ["-u"]}, "name": "runner"},
            {"process": {"entry": "./fresh.ts"}},
            {"process": {"entry": "./same.ts"}},
            {"wasm": "./mod.wasm"}
        ]),
    );
    let new = inspect(&new_root, "relay").expect("new inventory");

    let difference = InventoryDifference::between(&old, &new);
    assert_eq!(
        difference
            .added_process_modules
            .iter()
            .map(|module| module.id.as_str())
            .collect::<Vec<_>>(),
        ["relay/fresh"]
    );
    assert_eq!(
        difference
            .removed_process_modules
            .iter()
            .map(|module| module.id.as_str())
            .collect::<Vec<_>>(),
        ["relay/gone"]
    );
    let mut changed: Vec<&str> = difference
        .changed_process_modules
        .iter()
        .map(|change| change.name.as_str())
        .collect();
    changed.sort_unstable();
    // `relay/same` differs only by absolute install path, so it is unchanged.
    assert_eq!(changed, ["relay/ext", "relay/helper", "relay/runner"]);

    // The entry script bytes changed while the relative path stayed.
    let ext = difference
        .changed_process_modules
        .iter()
        .find(|change| change.name == "relay/ext")
        .expect("ext change");
    let (old_relative, old_digest, old_args) = entry(&ext.old.kind);
    let (new_relative, new_digest, new_args) = entry(&ext.new.kind);
    assert_eq!(old_relative, new_relative);
    assert_ne!(old_digest, new_digest);
    assert!(old_args.is_empty() && new_args.is_empty());
    assert!(ext.old.capabilities.workspace_read && !ext.old.capabilities.model);
    assert!(ext.new.capabilities.model && !ext.new.capabilities.workspace_read);

    // `helper` gained launch arguments on unchanged script bytes.
    let helper = difference
        .changed_process_modules
        .iter()
        .find(|change| change.name == "relay/helper")
        .expect("helper change");
    let (_, helper_digest, helper_args) = entry(&helper.old.kind);
    let (_, new_helper_digest, new_helper_args) = entry(&helper.new.kind);
    assert_eq!(helper_digest, new_helper_digest);
    assert!(helper_args.is_empty() && !new_helper_args.is_empty());

    // `runner` gained command arguments.
    let runner = difference
        .changed_process_modules
        .iter()
        .find(|change| change.name == "relay/runner")
        .expect("runner change");
    let (old_command, runner_args) = command(&runner.old.kind);
    let (new_command, new_runner_args) = command(&runner.new.kind);
    assert_eq!(old_command, new_command);
    assert!(runner_args.is_empty() && !new_runner_args.is_empty());

    // The wasm module is reported through the wasm fields, not the process ones.
    assert!(difference.added_modules.is_empty());
    assert!(difference.removed_modules.is_empty());
    assert!(difference.changed_modules.is_empty());

    let same = InventoryDifference::between(&old, &old);
    assert!(same.added_process_modules.is_empty());
    assert!(same.removed_process_modules.is_empty());
    assert!(same.changed_process_modules.is_empty());
}

#[test]
fn store_persists_and_loads_process_module_grants() {
    let (_source, source) = fixture();
    let (_state, state) = fixture();
    write(&source, "mod.wasm", b"wasm-bytes");
    write(&source, "ext.ts", "export default 1;");
    write(
        &source,
        ".smith-plugin/plugin.json",
        json!({
            "name": "relay",
            "modules": [
                {"wasm": "./mod.wasm", "capabilities": {"workspace_read": true}},
                {"process": {"entry": "./ext.ts"},
                 "capabilities": {"session_history": true, "model": true}},
                {"process": {"command": "python3", "args": ["./ext.py"]},
                 "name": "py-ext", "capabilities": {"plugin_data_write": true}}
            ]
        })
        .to_string(),
    );
    let store = PluginStore::new(&state);
    let prepared = store
        .prepare_install(
            &PluginSource::Local {
                path: source.clone(),
            },
            None,
        )
        .expect("prepare");
    assert_eq!(prepared.inventory().modules.len(), 1);
    assert_eq!(prepared.inventory().process_modules.len(), 2);
    let installed = store.commit_install(prepared).expect("commit");

    // Process grants are recorded next to wasm grants, keyed by module id.
    let grants = &installed.module_grants;
    assert_eq!(grants.len(), 3);
    assert!(grants["relay/mod"].workspace_read);
    assert!(grants["relay/ext"].session_history && grants["relay/ext"].model);
    assert!(grants["relay/py-ext"].plugin_data_write);

    // The persisted record reloads from disk with the same grants.
    let listed = store.list().expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(&listed[0].module_grants, grants);

    // The installed copy re-scans process modules with the same stable ids.
    match store.load("relay").expect("load") {
        InstalledState::Unchanged(inventory) => {
            assert_eq!(
                inventory
                    .process_modules
                    .iter()
                    .map(|module| module.id.as_str())
                    .collect::<Vec<_>>(),
                ["relay/ext", "relay/py-ext"]
            );
        }
        other => panic!("expected an unchanged install, found {other:?}"),
    }
}
