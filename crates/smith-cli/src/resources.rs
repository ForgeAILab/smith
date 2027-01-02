//! Runtime inventory, workspace/session resources, and resume selection.

use std::io::IsTerminal;

use agent_runtime_core::clock::Timestamp;
use agent_runtime_core::provider::ReasoningSupport;
use anyhow::{Context, Result};
use ignore::WalkBuilder;
use smith_config::inventory::{
    InventoryLimit, ModelInventoryEntry, ModelLimitOrigin, ProfileInventoryEntry,
    ProviderInventoryEntry, SelectionInventory,
};
use smith_config::model::ProfileUse;
use smith_config::resolve::ResolvedAgent;
use smith_runtime::factory::AVAILABLE_ADAPTER_KINDS;
use smith_runtime::reasoning::ChatGptMode;
use smith_runtime::rotation::SharedPool;
use smith_runtime::session::{SNAPSHOT_SCHEMA_VERSION, SessionListing};
use smith_tui::app::LEGACY_AGENT_PROFILE_PREFIX;
use smith_tui::{FlowOutcome, ResourceEntry, ResourcePicker, RuntimeResources};

use crate::cli::Selection;
use crate::config_command::prepare;
use crate::screen_runner::{ScreenContext, ScreenResult, ScreenSession};

#[allow(clippy::too_many_arguments)]
pub(super) fn runtime_resources(
    inventory: SelectionInventory,
    sessions: Vec<SessionListing>,
    current_session: &str,
    project: &std::path::Path,
    agents: &ResolvedAgent,
    reasoning: &smith_runtime::reasoning::ReasoningRuntimePolicy,
    context_windows: &[String],
    context_window: Option<&str>,
    credential_pool: Option<&SharedPool>,
    harness: Option<&smith_config::resolve::ResolvedHarness>,
) -> RuntimeResources {
    let model_limits = model_limit_details(&inventory.models);
    let profile_inventory = inventory.profiles;
    let profiles = profile_entries(&profile_inventory);
    let mut connections = connection_entries(&inventory.providers);
    let disconnections = disconnection_entries(&inventory.providers);
    append_connectable_connections(&mut connections);
    let kind = inventory
        .providers
        .iter()
        .find(|provider| provider.active)
        .and_then(|provider| provider.kind.as_deref())
        .unwrap_or_default();
    let efforts = effort_entries(reasoning, kind, agents.profile.delegation.value);
    let providers = provider_entries(inventory.providers);
    let models = append_cli_agent_models(
        model_entries(inventory.models.clone(), context_window),
        harness,
    );
    let advisors = advisor_entries(agents, &inventory.models, &models);
    let session_entries = session_resource_entries(sessions, Some(current_session));
    let files = workspace_file_entries(project, 4_096);
    let child_agents = child_agent_entries(&profile_inventory, agents, &model_limits);
    let main_profiles = main_profile_entries(agents, &profile_inventory);

    let thinking = thinking_entries(reasoning);

    RuntimeResources {
        models,
        providers,
        connections,
        disconnections,
        profiles,
        context_windows: context_window_entries(context_windows, context_window),
        context_window: context_window.map(str::to_owned),
        sessions: session_entries,
        files,
        child_agents,
        main_profiles,
        thinking,
        efforts,
        advisors,
        capability_denials: Vec::new(),
        accounts: account_entries(credential_pool, None),
        current_session: Some(current_session.to_owned()),
    }
}

fn model_limit_details(
    models: &[ModelInventoryEntry],
) -> std::collections::BTreeMap<String, String> {
    models
        .iter()
        .map(|model| {
            (
                model.id(),
                format!(
                    "ctx {} · input {} · output ceiling {} · request {}",
                    render_optional_context_limit(model.context_tokens.as_ref()),
                    render_optional_inventory_limit(model.max_input_tokens.as_ref()),
                    render_optional_inventory_limit(model.max_output_tokens.as_ref()),
                    render_optional_output_budget(model.output_budget.as_ref()),
                ),
            )
        })
        .collect::<std::collections::BTreeMap<_, _>>()
}

fn display_model_pair(pair: &str) -> &str {
    pair.split_once('/')
        .map(|(_, model)| model)
        .filter(|model| smith_config::cli_agents::parse_cli_model_id(model).is_some())
        .unwrap_or(pair)
}

fn profile_entries(profile_inventory: &[ProfileInventoryEntry]) -> Vec<ResourceEntry> {
    profile_inventory
        .iter()
        .filter(|profile| profile.uses.contains(&ProfileUse::Main))
        .map(|profile| {
            let pair = profile
                .pair()
                .unwrap_or_else(|| "incomplete provider/model selection".to_owned());
            let description = profile.description.as_deref().unwrap_or("agent profile");
            let placements = profile
                .uses
                .iter()
                .map(|placement| placement.as_str())
                .collect::<Vec<_>>()
                .join("+");
            let revision = bounded_text(&profile.revision, 12);
            let source = profile
                .source
                .as_ref()
                .map_or_else(|| "unknown source".to_owned(), ToString::to_string);
            let legacy = if profile.legacy {
                format!(
                    " · legacy from {}; migrate to [profiles.{}]",
                    bounded_text(&source, 48),
                    profile.name
                )
            } else {
                format!(" · source {}", bounded_text(&source, 48))
            };
            let model_label = display_model_pair(&pair);
            let detail = format!("use {placements} · {model_label} · rev {revision}{legacy}");
            let id = if profile.legacy {
                format!("{LEGACY_AGENT_PROFILE_PREFIX}{}", profile.name)
            } else {
                profile.name.clone()
            };
            let entry = ResourceEntry::new(id, profile.name.clone(), detail)
                .description(format!("{} · {description}", profile.posture.as_str()))
                .active(profile.active);
            if profile.selectable {
                entry
            } else {
                entry.disabled("profile does not resolve to a usable provider/model pair")
            }
        })
        .collect()
}

fn connection_entries(provider_inventory: &[ProviderInventoryEntry]) -> Vec<ResourceEntry> {
    provider_inventory
        .iter()
        .map(|provider| {
            let authentication = if provider.kind.as_deref()
                == Some(smith_config::model::KIND_CHATGPT_RESPONSES)
            {
                "ChatGPT sign-in · experimental"
            } else if provider.kind.as_deref()
                == Some(smith_config::model::KIND_GEMINI_INTERACTIONS)
            {
                "Gemini API key"
            } else if provider.kind.as_deref() == Some(smith_config::model::KIND_XAI_RESPONSES) {
                "xAI sign-in"
            } else {
                "API key"
            };
            let entry = ResourceEntry::new(
                provider.name.clone(),
                provider.name.clone(),
                format!(
                    "{authentication} · {} · {}",
                    provider.kind.as_deref().unwrap_or("unknown adapter"),
                    if provider.active {
                        "active"
                    } else {
                        "configured"
                    }
                ),
            )
            .description(authentication)
            .active(provider.active);
            if provider.selectable {
                entry
            } else {
                entry.disabled("configure an available adapter and at least one model first")
            }
        })
        .collect::<Vec<_>>()
}

fn disconnection_entries(provider_inventory: &[ProviderInventoryEntry]) -> Vec<ResourceEntry> {
    provider_inventory
        .iter()
        .map(|provider| {
            ResourceEntry::new(
                provider.name.clone(),
                provider.name.clone(),
                format!(
                    "remove only the configured authentication source · {}",
                    provider.kind.as_deref().unwrap_or("unknown adapter")
                ),
            )
            .description(provider.kind.as_deref().unwrap_or("unknown adapter"))
            .active(provider.active)
        })
        .collect::<Vec<_>>()
}

fn append_connectable_connections(connections: &mut Vec<ResourceEntry>) {
    for descriptor in smith_config::setup::connectable_provider_descriptors(AVAILABLE_ADAPTER_KINDS)
    {
        if !connections.iter().any(|entry| entry.id == descriptor.id) {
            let connection = descriptor
                .connection
                .expect("a connectable descriptor has a ceremony");
            let description = if descriptor.id == "openai-compatible" {
                "any OpenAI-compatible endpoint · API key"
            } else {
                connection.description
            };
            connections.push(
                ResourceEntry::new(descriptor.id, connection.label, connection.description)
                    .description(description),
            );
        }
    }
}

fn provider_entries(provider_inventory: Vec<ProviderInventoryEntry>) -> Vec<ResourceEntry> {
    provider_inventory
        .into_iter()
        .map(|provider| {
            let kind = provider.kind.as_deref().unwrap_or("missing adapter kind");
            let detail = format!(
                "{kind} · {} {}",
                provider.model_count,
                if provider.model_count == 1 {
                    "model"
                } else {
                    "models"
                }
            );
            let source = provider
                .source
                .as_ref()
                .map_or_else(|| "unknown source".to_owned(), ToString::to_string);
            let entry = ResourceEntry::new(
                provider.name.clone(),
                provider.name,
                format!("{detail} · source {source}"),
            )
            .description(detail)
            .active(provider.active);
            if provider.selectable {
                entry
            } else {
                entry.disabled("adapter unavailable or no model with enforceable limits")
            }
        })
        .collect::<Vec<_>>()
}

fn model_entries(
    model_inventory: Vec<ModelInventoryEntry>,
    context_window: Option<&str>,
) -> Vec<ResourceEntry> {
    model_inventory
        .into_iter()
        // Installed coding agents are rendered once, through the curated
        // `cli/<kind>/<model>` rows below that carry the PATH check and the
        // `[built-in]` limit labeling. The provider-qualified inventory pairs
        // exist for profile matching and direct selection, not as a second
        // display row for the same agent.
        .filter(|model| smith_config::cli_agents::parse_cli_model_id(&model.model).is_none())
        .map(|model| model_entry(model, context_window))
        .collect::<Vec<_>>()
}

/// One `/model` row: the model's label, `provider · N context`, and its limit
/// facts beneath the selected row.
///
/// Setup's default-model choice builds its rows here too, so both lists read
/// the same.
pub(crate) fn model_entry(
    model: ModelInventoryEntry,
    context_window: Option<&str>,
) -> ResourceEntry {
    let id = model.id();
    let profiles = if model.profiles.is_empty() {
        String::new()
    } else {
        format!(" · profiles {}", model.profiles.join(","))
    };
    let capabilities = [
        model
            .tool_call
            .is_some_and(|enabled| enabled)
            .then_some("tools"),
        model
            .reasoning
            .is_some_and(|enabled| enabled)
            .then_some("reasoning"),
        model
            .structured_output
            .is_some_and(|enabled| enabled)
            .then_some("structured"),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>();
    let capabilities = if capabilities.is_empty() {
        String::new()
    } else {
        format!(" · {}", capabilities.join("+"))
    };
    let provenance = match (
        model.catalog_provider.as_deref(),
        model.catalog_revision.as_deref(),
        model.catalog_retrieved_at_ms,
    ) {
        (Some(provider), Some(revision), Some(retrieved)) => {
            let source = match model.catalog_source.as_deref() {
                None | Some("models.dev") => format!("models.dev/{provider}"),
                Some(source) => bounded_text(source, 96),
            };
            format!(
                " · {source} advertised · rev {} · {} old",
                bounded_text(revision, 12),
                catalog_age(retrieved)
            )
        }
        _ => String::new(),
    };
    let window_detail = if model.context_windows.len() > 1 {
        let active = if model.active {
            context_window
                .map(|name| format!(" · active window {name}"))
                .unwrap_or_default()
        } else {
            String::new()
        };
        format!(" · windows {}{active}", model.context_windows.join("/"))
    } else {
        String::new()
    };
    let limit_source = model.context_tokens.as_ref().map_or_else(
        || "unknown source".to_owned(),
        |limit| picker_limit_source(&limit.origin),
    );
    let source_detail = if provenance.is_empty() {
        format!(" · {limit_source}")
    } else {
        String::new()
    };
    let prices = model.catalog_cost.map_or_else(
        || {
            if model
                .catalog_source
                .as_deref()
                .is_some_and(|source| source != "models.dev")
            {
                " · price unknown".to_owned()
            } else {
                String::new()
            }
        },
        |cost| {
            let rates = [
                ("input", cost.input),
                ("output", cost.output),
                ("cache read", cost.cache_read),
                ("cache write", cost.cache_write),
            ]
            .into_iter()
            .filter_map(|(name, value)| {
                let value = value?;
                let decimal = format!("{}.{:06}", value / 1_000_000, value % 1_000_000);
                let decimal = decimal.trim_end_matches('0').trim_end_matches('.');
                Some(format!("{name} ${decimal}"))
            })
            .collect::<Vec<_>>();
            if rates.is_empty() {
                String::new()
            } else {
                format!(" · USD/M tokens: {}", rates.join(", "))
            }
        },
    );
    let entry = ResourceEntry::new(
                id.clone(),
                model.label,
                format!(
                    "{} context · {} input · {} output ceiling · request {} · {id}{source_detail}{capabilities}{provenance}{profiles}{window_detail}{prices}",
                    render_picker_limit(model.context_tokens.as_ref(), &limit_source),
                    render_picker_limit(model.max_input_tokens.as_ref(), &limit_source),
                    render_picker_limit(model.max_output_tokens.as_ref(), &limit_source),
                    model.output_budget.as_ref().map_or_else(
                        || "unknown".to_owned(),
                        |budget| format!(
                            "{} {}",
                            context_quantity(budget.request_tokens),
                            budget.request_origin.label()
                        ),
                    ),
                ),
            )
            .description(format!(
                "{} · {} context", model.provider,
                model.context_tokens.as_ref().map_or_else(|| "unknown".to_owned(), |limit| context_quantity(limit.value)),
            ))
            .active(model.active);
    match model.disabled_reason {
        Some(reason) => entry.disabled(reason),
        None if model.selectable => entry,
        None => entry.disabled("model is not locally selectable"),
    }
}

/// Setup's default-model choices, in the rows `/model` shows.
///
/// Setup has always let any listed provider pair become the default, so a
/// provider row `/model` would mark unavailable stays selectable here.
/// Installed agents are the `/model` agent rows, installation check included.
/// A default is written as a provider/model pair, so each agent row's id also
/// carries the provider it is written with: the current default's, as
/// `/model` keeps the current provider, or the first usable one.
pub(crate) fn default_model_entries(
    inventory: &SelectionInventory,
    available: impl Fn(&str) -> bool,
) -> Vec<ResourceEntry> {
    let mut entries = model_entries(inventory.models.clone(), None)
        .into_iter()
        .map(|mut entry| {
            entry.disabled_reason = None;
            entry
        })
        .collect::<Vec<_>>();
    let carrier = inventory
        .providers
        .iter()
        .find(|provider| provider.active && provider.adapter_available)
        .or_else(|| {
            inventory
                .providers
                .iter()
                .find(|provider| provider.adapter_available)
        });
    let Some(carrier) = carrier else {
        return entries;
    };
    let active_agent = inventory
        .models
        .iter()
        .find(|model| {
            model.active && smith_config::cli_agents::parse_cli_model_id(&model.model).is_some()
        })
        .map(|model| model.model.as_str());
    entries.extend(
        append_cli_agent_models_with_availability(Vec::new(), active_agent, available)
            .into_iter()
            .map(|mut entry| {
                entry.id = format!("{}/{}", carrier.name, entry.id);
                entry
            }),
    );
    entries
}

/// Whether a program is present and executable on `PATH`.
pub(crate) fn program_on_path(program: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|directory| {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::metadata(directory.join(program))
            .map(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    })
}

fn child_agent_entries(
    profile_inventory: &[ProfileInventoryEntry],
    agents: &ResolvedAgent,
    model_limits: &std::collections::BTreeMap<String, String>,
) -> Vec<ResourceEntry> {
    profile_inventory
        .iter()
        .filter(|profile| profile.uses.contains(&ProfileUse::Child))
        .map(|profile| {
            let description = profile
                .description
                .as_deref()
                .unwrap_or("read-only child profile");
            let pair = profile.pair().unwrap_or_else(|| {
                format!(
                    "{}/{}",
                    agents
                        .profile
                        .provider
                        .as_ref()
                        .map_or("current", |value| value.value.as_str()),
                    agents
                        .profile
                        .model
                        .as_ref()
                        .map_or("model", |value| value.value.as_str())
                )
            });
            let limits = model_limits
                .get(&pair)
                .map_or("limits inherited from active runtime", String::as_str);
            let model_label = display_model_pair(&pair);
            let instructions = agents
                .profiles
                .get(&profile.name)
                .and_then(|resolved| resolved.instructions.as_ref())
                .map_or("default instructions", |_| "custom instructions configured");
            let revision = bounded_text(&profile.revision, 12);
            let source = profile
                .source
                .as_ref()
                .map_or_else(|| "unknown source".to_owned(), ToString::to_string);
            let legacy = if profile.legacy {
                format!(
                    " · legacy from {}; migrate to [profiles.{}] use=[\"child\"]",
                    bounded_text(&source, 48),
                    profile.name
                )
            } else {
                format!(" · source {}", bounded_text(&source, 48))
            };
            let entry = ResourceEntry::new(
                format!("agent:{}", profile.name),
                profile.name.clone(),
                format!(
                    "child profile · {} · {model_label} · {limits} · {instructions} · {description} · rev {revision}{legacy}",
                    profile.posture.as_str(),
                ),
            );
            if profile.selectable {
                entry
            } else {
                entry.disabled("child profile does not resolve a usable provider/model pair")
            }
        })
        .collect()
}

fn main_profile_entries(
    agents: &ResolvedAgent,
    profile_inventory: &[ProfileInventoryEntry],
) -> Vec<ResourceEntry> {
    agents
        .profile_order
        .value
        .iter()
        .filter_map(|name| {
            let profile = profile_inventory
                .iter()
                .find(|profile| profile.name == *name)?;
            let description = profile
                .description
                .as_deref()
                .unwrap_or("main agent profile");
            Some(
                ResourceEntry::new(
                    if profile.legacy {
                        format!("{LEGACY_AGENT_PROFILE_PREFIX}{name}")
                    } else {
                        name.clone()
                    },
                    name.clone(),
                    format!(
                        "main profile · {} · {description} · rev {}",
                        profile.posture.as_str(),
                        bounded_text(&profile.revision, 12)
                    ),
                )
                .active(agents.profile.name == *name),
            )
        })
        .collect()
}

fn reasoning_capability_reason(
    reasoning: &smith_runtime::reasoning::ReasoningRuntimePolicy,
) -> String {
    match reasoning.support {
        ReasoningSupport::Unsupported => {
            "this model does not advertise reasoning support".to_owned()
        }
        ReasoningSupport::Fixed => {
            format!("reasoning is fixed; {}", reasoning.capability_source)
        }
        ReasoningSupport::Controllable => format!(
            "the active binding has no explicit switch; {}",
            reasoning.capability_source
        ),
    }
}

/// The effective advisor and whether configuration or the session chose it.
pub(crate) fn advisor_status(agents: &ResolvedAgent) -> String {
    match (&agents.profile.advisor, agents.advisor_overridden) {
        (Some(advisor), true) => format!("{} · session override", advisor.value),
        (Some(advisor), false) => {
            format!("{} · {}", advisor.value, advisor.source.layer.label())
        }
        (None, true) => "off · session override".to_owned(),
        (None, false) => "off · none configured".to_owned(),
    }
}

/// Choices for `/advisor`: the keywords, then every profile and model the
/// resolver would accept as this session's advisor.
fn advisor_entries(
    agents: &ResolvedAgent,
    models: &[ModelInventoryEntry],
    model_rows: &[ResourceEntry],
) -> Vec<ResourceEntry> {
    let overridden = agents.advisor_overridden;
    let effective = agents
        .profile
        .advisor
        .as_ref()
        .map(|advisor| advisor.value.to_string());
    let configured = agents
        .configured_advisor
        .as_ref()
        .map(|advisor| advisor.value.to_string());
    let on = ResourceEntry::new("on", "on", "use the configured advisor");
    let mut entries = vec![
        ResourceEntry::new(
            "default",
            "configured default",
            configured.as_deref().map_or_else(
                || "none configured".to_owned(),
                |name| format!("advisor {name}"),
            ),
        )
        .active(!overridden),
        match configured {
            Some(_) => on,
            None => {
                on.disabled("no advisor is configured; name a profile or provider/model instead")
            }
        },
        ResourceEntry::new("off", "off", "consult no advisor in this session")
            .active(overridden && effective.is_none()),
    ];
    let active = |id: &str| overridden && effective.as_deref() == Some(id);
    // A profile cannot advise itself, and legacy adapters are not profiles.
    entries.extend(
        agents
            .profiles
            .values()
            .filter(|profile| !profile.legacy && profile.name != agents.profile.name)
            .map(|profile| {
                let pair = match (&profile.provider, &profile.model) {
                    (Some(provider), Some(model)) => {
                        format!("{}/{}", provider.value, model.value)
                    }
                    _ => "inherits the default provider and model".to_owned(),
                };
                ResourceEntry::new(
                    profile.name.clone(),
                    profile.name.clone(),
                    display_model_pair(&pair),
                )
                .active(active(&profile.name))
            }),
    );
    // Reuse model labels and availability, then apply reviewer-specific limits
    // and selection. The active model row names the session's own binding.
    entries.extend(model_rows.iter().filter(|row| !row.active).map(|row| {
        let mut row = row.clone();
        row.active = active(&row.id);
        if row.disabled_reason.is_none()
            && models
                .iter()
                .any(|model| model.id() == row.id && model.context_tokens.is_none())
        {
            row = row.disabled("advisor requires usable context limits");
        }
        row
    }));
    entries
}

fn thinking_entries(
    reasoning: &smith_runtime::reasoning::ReasoningRuntimePolicy,
) -> Vec<ResourceEntry> {
    let capability_reason = || reasoning_capability_reason(reasoning);
    let mut thinking = vec![
        ResourceEntry::new(
            "default",
            "provider default",
            "clear the session thinking override",
        )
        .active(reasoning.selected_enabled.is_none()),
    ];
    let on = ResourceEntry::new("on", "on", "enable thinking for the next turn")
        .active(reasoning.selected_enabled == Some(true));
    thinking.push(match reasoning.switch {
        smith_runtime::reasoning::ReasoningSwitch::Optional
        | smith_runtime::reasoning::ReasoningSwitch::MandatoryOn
            if !matches!(
                reasoning.dialect,
                Some(
                    smith_config::model::ReasoningDialect::OpenaiEffort
                        | smith_config::model::ReasoningDialect::GeminiThinking
                        | smith_config::model::ReasoningDialect::AnthropicEffort,
                )
            ) || reasoning.selected_effort.is_some()
                || reasoning.default_effort.is_some() =>
        {
            on
        }
        smith_runtime::reasoning::ReasoningSwitch::Optional
        | smith_runtime::reasoning::ReasoningSwitch::MandatoryOn => {
            on.disabled("choose an advertised /effort to turn reasoning on")
        }
        smith_runtime::reasoning::ReasoningSwitch::Unavailable => on.disabled(capability_reason()),
    });
    let off = ResourceEntry::new("off", "off", "disable thinking for the next turn")
        .active(reasoning.selected_enabled == Some(false));
    thinking.push(match reasoning.switch {
        // The OpenAI-effort dialect sends off as the effort `none`, so off is
        // selectable only when that effort is advertised. Mirrors the
        // validation in `smith_runtime::reasoning::resolve_reasoning_policy`.
        smith_runtime::reasoning::ReasoningSwitch::Optional
            if reasoning.dialect == Some(smith_config::model::ReasoningDialect::OpenaiEffort)
                && !reasoning.efforts.iter().any(|effort| effort == "none") =>
        {
            off.disabled("off requires this binding to advertise the `none` effort")
        }
        smith_runtime::reasoning::ReasoningSwitch::Optional => off,
        smith_runtime::reasoning::ReasoningSwitch::MandatoryOn => {
            off.disabled("reasoning is mandatory for this provider/model")
        }
        smith_runtime::reasoning::ReasoningSwitch::Unavailable => off.disabled(capability_reason()),
    });
    thinking
}

pub(super) fn mode_description(kind: &str, effort: &str, delegation: bool) -> Option<&'static str> {
    Some(match ChatGptMode::for_effort(kind, effort)? {
        ChatGptMode::Ultra if delegation => "Delegates independent work to subagents when allowed",
        ChatGptMode::Ultra => "Delegation is off for this profile",
        ChatGptMode::Persistent => "Keeps working until the goal is met and checked",
    })
}

fn effort_entries(
    reasoning: &smith_runtime::reasoning::ReasoningRuntimePolicy,
    kind: &str,
    delegation: bool,
) -> Vec<ResourceEntry> {
    let capability_reason = || reasoning_capability_reason(reasoning);
    // A binding that sends its own default names it, so "default" never
    // reads as the provider's unknown level.
    let default_label = match (&reasoning.default_effort, reasoning.sends_default_effort) {
        (Some(effort), true) => format!("default ({effort})"),
        _ => "provider default".to_owned(),
    };
    let mut efforts = vec![
        ResourceEntry::new(
            "default",
            default_label,
            "clear the session effort override",
        )
        .active(reasoning.selected_effort.is_none()),
    ];
    efforts.extend(reasoning.efforts.iter().map(|effort| {
        ResourceEntry::new(
            effort.clone(),
            effort.clone(),
            mode_description(kind, effort, delegation)
                .unwrap_or("applies to every request in the next turn"),
        )
        .active(reasoning.selected_effort.as_deref() == Some(effort.as_str()))
    }));
    if reasoning.efforts.is_empty() {
        efforts.push(
            ResourceEntry::new("unavailable", "not adjustable", capability_reason())
                .disabled(capability_reason()),
        );
    }
    efforts
}

// Installed coding agents appear alongside provider models, under their
// own `cli/<agent>/<model>` namespace, and in the same row shape: the
// model name, short agent description, then selected bookkeeping detail.
// They are listed whether or not the CLI is installed -- a row
// that says the program is missing is how someone discovers the
// capability exists at all.
fn append_cli_agent_models(
    models: Vec<ResourceEntry>,
    harness: Option<&smith_config::resolve::ResolvedHarness>,
) -> Vec<ResourceEntry> {
    if !cfg!(feature = "cli-agents") {
        return models;
    }
    let active = harness.map(|harness| {
        smith_config::cli_agents::cli_model_id(&harness.kind.value, &harness.model.value)
    });
    append_cli_agent_models_with_availability(models, active.as_deref(), program_on_path)
}

fn append_cli_agent_models_with_availability(
    models: Vec<ResourceEntry>,
    active_cli_model: Option<&str>,
    available: impl Fn(&str) -> bool,
) -> Vec<ResourceEntry> {
    let mut models = models;
    for entry in smith_config::cli_agents::CLI_AGENTS {
        let installed = available(entry.program);
        for model in entry.models {
            let id = smith_config::cli_agents::cli_model_id(entry.kind, model);
            let active = active_cli_model == Some(id.as_str());
            // The limits are Smith's own bookkeeping, not the agent's: it owns
            // its context, so they are labelled as the default they are rather
            // than dressed up as advertised capability.
            let row = ResourceEntry::new(
                id.clone(),
                *model,
                format!(
                    "limits from built-in · input {} · output {} [built-in] · ctx {} · {id} · agent runs its own tools",
                    token_quantity(smith_config::cli_agents::CLI_AGENT_MAX_INPUT_TOKENS),
                    token_quantity(smith_config::cli_agents::CLI_AGENT_MAX_OUTPUT_TOKENS),
                    context_quantity(smith_config::cli_agents::CLI_AGENT_CONTEXT_TOKENS),
                ),
            )
            .description(format!(
                "{} CLI · {} context",
                entry.description,
                context_quantity(smith_config::cli_agents::CLI_AGENT_CONTEXT_TOKENS)
            ))
            .active(active);
            models.push(match installed {
                true => row,
                false => row.disabled(format!("`{}` is not on PATH", entry.program)),
            });
        }
    }
    models
}

fn context_window_entries(
    context_windows: &[String],
    context_window: Option<&str>,
) -> Vec<ResourceEntry> {
    // A window's name already reads as its size, so the row is only the name;
    // the selected row says what choosing it does.
    context_windows
        .iter()
        .map(|name| {
            ResourceEntry::new(
                name.clone(),
                name.clone(),
                format!("same as /context {name}"),
            )
            .description("")
            .active(context_window == Some(name.as_str()))
        })
        .collect()
}

/// A single ChatGPT login has a display row but no switch/rotation policy.
pub(super) fn account_entries(
    pool: Option<&SharedPool>,
    single: Option<&str>,
) -> Vec<ResourceEntry> {
    let Some(pool) = pool else {
        return single
            .into_iter()
            .map(|reference| {
                let mut row = ResourceEntry::new(
                    "0",
                    reference.strip_prefix("authfile:").unwrap_or(reference),
                    "",
                )
                .active(true);
                row.account_reference = Some(reference.into());
                row
            })
            .collect();
    };
    let now = smith_client::time_display::now_ms();
    let (members, active) = pool.read(|pool| (pool.view(now), pool.active_position()));
    let mut rows = smith_tui::accounts::account_entries(&members, active, now);
    pool.read(|p| {
        for (row, m) in rows.iter_mut().zip(p.members()) {
            row.account_reference = Some(m.reference.clone());
            if m.reference.starts_with("authfile:") {
                row.description = format!("reserve {}%", m.reserve_percent);
                if row.active
                    && let Some(at) = p.swap_until()
                {
                    row.temporary = true;
                    row.description.push_str(&format!(
                        " · until {}",
                        smith_client::time_display::local_timestamp(at)
                    ));
                }
            }
        }
    });
    rows
}

pub(super) fn account_status(
    pool: Option<&SharedPool>,
    accounts: &[ResourceEntry],
) -> Option<smith_tui::status::AccountStatus> {
    let active = accounts.iter().find(|row| row.active)?;
    Some(smith_tui::status::AccountStatus {
        label: active.label.clone(),
        used_percent: if active.chatgpt_usage.is_some() {
            None
        } else {
            pool.and_then(|pool| pool.read(|p| p.used_percent(p.active_position())))
        },
        chatgpt_usage: active.chatgpt_usage.clone(),
    })
}

/// Project live measurements without a storage lookup or rebuilding unrelated pickers.
pub(super) fn update_accounts(
    app: &mut smith_tui::App,
    host: &smith_runtime::host::HostSession,
    pool: Option<&SharedPool>,
) {
    let runtime = host.runtime();
    let policy = runtime.policy();
    let chatgpt = policy.provider_kind == smith_config::model::KIND_CHATGPT_RESPONSES;
    let single = if chatgpt {
        policy.credential.as_deref()
    } else {
        None
    };
    let mut rows = account_entries(pool, single);
    if chatgpt {
        let now = smith_client::time_display::now_ms();
        for (position, row) in rows.iter_mut().enumerate() {
            row.chatgpt_account = app
                .resources
                .accounts
                .get(position)
                .filter(|old| old.label == row.label)
                .and_then(|old| old.chatgpt_account.clone());
            let reading = runtime
                .chatgpt_usage()
                .map(|usage| usage.reading(position))
                .unwrap_or_default();
            crate::chatgpt_accounts::decorate(row, &reading, now);
        }
    }
    app.status.account = account_status(pool, &rows);
    app.set_accounts(rows);
}

pub(super) fn workspace_file_entries(
    project: &std::path::Path,
    limit: usize,
) -> Vec<ResourceEntry> {
    let Ok(root) = project.canonicalize() else {
        return Vec::new();
    };
    let mut walker = WalkBuilder::new(&root);
    walker
        .hidden(true)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .parents(true)
        .follow_links(false)
        .filter_entry(|entry| entry.file_name() != ".git");

    let mut entries = Vec::new();
    for entry in walker.build().filter_map(Result::ok) {
        if entries.len() >= limit {
            break;
        }
        if !entry.file_type().is_some_and(|kind| kind.is_file()) {
            continue;
        }
        let Ok(canonical) = entry.path().canonicalize() else {
            continue;
        };
        if !canonical.starts_with(&root) {
            continue;
        }
        let Ok(relative) = canonical.strip_prefix(&root) else {
            continue;
        };
        let path = relative.to_string_lossy().replace('\\', "/");
        if path.is_empty() {
            continue;
        }
        let bytes = entry.metadata().map(|metadata| metadata.len()).unwrap_or(0);
        entries.push(ResourceEntry::new(
            format!("file:{path}"),
            path,
            format!("file · {bytes} bytes"),
        ));
    }
    entries.sort_by(|left, right| left.label.cmp(&right.label));
    entries
}

pub(super) fn session_resource_entries(
    sessions: Vec<SessionListing>,
    current: Option<&str>,
) -> Vec<ResourceEntry> {
    session_resource_entries_with_updated(sessions, current, format_session_updated)
}

/// Builds the same resume entries with caller-supplied update-time formatting.
/// Fixtures fix the clock and offset without changing the production formatter.
/// Filtering here keeps startup and in-session pickers on the same eligibility
/// rule without excluding legacy sessions whose metadata is unknown.
pub(super) fn session_resource_entries_with_updated(
    sessions: Vec<SessionListing>,
    current: Option<&str>,
    format_updated: impl Fn(Timestamp) -> String,
) -> Vec<ResourceEntry> {
    sessions
        .into_iter()
        .filter(SessionListing::should_offer_resume)
        .map(|session| {
            let id = session.id.as_str().to_owned();
            let active = current.is_some_and(|session| id == session);
            let preview = session
                .user_preview
                .as_deref()
                .map(|preview| bounded_text(preview, 64))
                .unwrap_or_else(|| "unknown prompt".to_owned());
            let turns = session.turn_count.map_or_else(
                || "unknown turns".to_owned(),
                |count| format!("{count} turn{}", if count == 1 { "" } else { "s" }),
            );
            let provider = session.provider.as_deref().unwrap_or("unknown");
            let model = session.model.as_deref().unwrap_or("unknown");
            let updated = session
                .updated
                .map_or_else(|| "unknown".to_owned(), &format_updated);
            let entry = ResourceEntry::new(&id, preview, &id)
                .description(format!("{updated} · {turns} · {provider}/{model}"))
                .active(active);
            if session.is_supported() {
                entry
            } else {
                entry.disabled(format!(
                    "snapshot schema {} is unsupported by this build (expects {})",
                    session.schema_version, SNAPSHOT_SCHEMA_VERSION
                ))
            }
        })
        .collect()
}

pub(super) fn format_session_updated(timestamp: Timestamp) -> String {
    let offset = smith_client::time_display::local_offset_at(timestamp.as_millis())
        .unwrap_or(time::UtcOffset::UTC);
    let now = time::OffsetDateTime::now_utc();
    let now_millis = u64::try_from(now.unix_timestamp_nanos() / 1_000_000).unwrap_or(0);
    let now_offset =
        smith_client::time_display::local_offset_at(now_millis).unwrap_or(time::UtcOffset::UTC);
    format_session_updated_at(timestamp, offset, now.to_offset(now_offset))
}

/// Uses elapsed age for recent sessions and a local date for older ones, so
/// deterministic fixtures can cover every bucket without a wall-clock read.
pub(super) fn format_session_updated_at(
    timestamp: Timestamp,
    offset: time::UtcOffset,
    now: time::OffsetDateTime,
) -> String {
    let millis = timestamp.as_millis();
    let Ok(instant) =
        time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(millis) * 1_000_000)
    else {
        return "unknown".to_owned();
    };
    let instant = instant.to_offset(offset);
    let seconds = (now - instant).whole_seconds().max(0);
    if seconds < 60 {
        return "just now".to_owned();
    }
    if seconds < 3_600 {
        return format!("{} min ago", seconds / 60);
    }
    if seconds < 86_400 {
        return format!("{} h ago", seconds / 3_600);
    }
    let days = seconds / 86_400;
    if days == 1 {
        return "yesterday".to_owned();
    }
    if days < 7 {
        return format!("{days} days ago");
    }
    format!(
        "{:04}-{:02}-{:02}",
        instant.year(),
        u8::from(instant.month()),
        instant.day(),
    )
}

pub(super) fn render_inventory_limit(limit: &InventoryLimit) -> String {
    let provenance = inventory_limit_source(&limit.origin);
    format!("{} [{provenance}]", token_quantity(limit.value))
}

fn inventory_limit_source(origin: &ModelLimitOrigin) -> String {
    match origin {
        ModelLimitOrigin::Configured(source) => source.layer.label().to_owned(),
        ModelLimitOrigin::Trusted { catalog, revision } => {
            format!("{catalog} r{revision}")
        }
        ModelLimitOrigin::Catalog {
            catalog,
            revision: _,
            retrieved_at_ms: _,
        } => catalog.clone(),
        ModelLimitOrigin::BuiltIn => "built-in".to_owned(),
    }
}

fn render_picker_limit(limit: Option<&InventoryLimit>, source: &str) -> String {
    // Name a shared source once so the detail line has room for the limits.
    // Mixed sources keep their own labels so compactness loses no provenance.
    limit.map_or_else(
        || "unknown".to_owned(),
        |limit| {
            let origin = picker_limit_source(&limit.origin);
            if origin == source {
                context_quantity(limit.value)
            } else {
                format!("{} [{origin}]", context_quantity(limit.value))
            }
        },
    )
}

/// Names the reviewed catalog without exposing its internal package name in a picker.
fn picker_limit_source(origin: &ModelLimitOrigin) -> String {
    match origin {
        ModelLimitOrigin::Trusted { revision, .. } => format!("trusted catalog r{revision}"),
        _ => inventory_limit_source(origin),
    }
}

pub(super) fn render_optional_inventory_limit(limit: Option<&InventoryLimit>) -> String {
    limit.map_or_else(|| "unknown".to_owned(), render_inventory_limit)
}

fn render_optional_context_limit(limit: Option<&InventoryLimit>) -> String {
    limit.map_or_else(
        || "unknown".to_owned(),
        |limit| {
            format!(
                "{} [{}]",
                context_quantity(limit.value),
                inventory_limit_source(&limit.origin)
            )
        },
    )
}

pub(super) fn render_optional_output_budget(
    budget: Option<&smith_config::output_budget::OutputBudget>,
) -> String {
    budget.map_or_else(
        || "unknown".to_owned(),
        |budget| {
            format!(
                "{} [{}]",
                token_quantity(budget.request_tokens),
                budget.request_origin.label()
            )
        },
    )
}

pub(super) fn catalog_age(retrieved_at_ms: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| {
            u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
        });
    let seconds = now.saturating_sub(retrieved_at_ms) / 1_000;
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 60 * 60 {
        format!("{}m", seconds / 60)
    } else if seconds < 24 * 60 * 60 {
        format!("{}h", seconds / (60 * 60))
    } else {
        format!("{}d", seconds / (24 * 60 * 60))
    }
}

pub(super) fn token_quantity(tokens: u32) -> String {
    if tokens >= 1_000 && tokens.is_multiple_of(1_000) {
        format!("{}k", tokens / 1_000)
    } else {
        tokens.to_string()
    }
}

fn context_quantity(tokens: u32) -> String {
    smith_client::compact_tokens(u64::from(tokens))
}

pub(super) fn bounded_text(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let head = chars.by_ref().take(max_chars).collect::<String>();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

pub(super) async fn choose_resume_session(
    selection: &Selection,
    no_color: bool,
    no_motion: bool,
) -> Result<Option<String>> {
    let prepared = prepare(selection)?;
    let sessions = smith_runtime::host::list(&prepared.resolution.config, &prepared.project)
        .await
        .map_err(|error| anyhow::anyhow!("{error}"))
        .context("listing project sessions")?;
    let entries = session_resource_entries(sessions, None);
    let mut session =
        ScreenSession::enter(no_color, no_motion).context("entering the resume picker")?;
    let mut picker = ResourcePicker::new(
        "Resume session",
        entries,
        "No sessions to resume in this project · esc exits",
    )
    .with_empty_guidance_keys();
    let result = run_picker_in_screen(&mut picker, &mut session).await;
    session.finish(result, "restoring the terminal")
}

/// Runs fixed account actions with digit selection instead of inventory filtering.
///
/// Returns the selected entry's id, or `None` when the user backs out.
pub(super) async fn pick_one(
    title: &str,
    entries: Vec<ResourceEntry>,
    empty_hint: &str,
    session: &mut ScreenSession<'_>,
) -> Result<Option<String>> {
    let mut picker = ResourcePicker::choices(title, entries, empty_hint);
    run_picker_in_screen(&mut picker, session).await
}

/// Both fixed account choices and inventories use the same screen runner.
async fn run_picker_in_screen(
    picker: &mut ResourcePicker,
    session: &mut ScreenSession<'_>,
) -> Result<Option<String>> {
    match session
        .run(
            picker,
            ScreenContext {
                draw: None,
                input: "reading a terminal event",
            },
        )
        .await?
    {
        ScreenResult::Outcome(FlowOutcome::Completed(selected)) => Ok(Some(selected)),
        ScreenResult::Outcome(FlowOutcome::Back | FlowOutcome::Cancelled) => Ok(None),
        ScreenResult::InputEnded => Ok(None),
        ScreenResult::Effect(never) | ScreenResult::Completed(never) => match never {},
    }
}

pub(super) async fn list_sessions(selection: &Selection) -> Result<()> {
    let prepared = prepare(selection)?;
    let sessions = smith_runtime::host::list(&prepared.resolution.config, &prepared.project)
        .await
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    print!(
        "{}",
        format_session_list(&sessions, std::io::stdout().is_terminal(), |updated| {
            smith_client::time_display::local_timestamp(updated.as_millis())
        })
    );
    Ok(())
}

/// Formats terminal columns or the plugin's unchanged tab-separated rows.
/// The caller supplies local timestamp rendering so this function needs no
/// terminal or time-zone lookup of its own. Both forms hide known empty
/// sessions so plugins offer the same resumable inventory as the terminal.
pub(super) fn format_session_list(
    sessions: &[SessionListing],
    terminal: bool,
    format_updated: impl Fn(Timestamp) -> String,
) -> String {
    let mut rows = Vec::with_capacity(sessions.len() + usize::from(terminal));
    if terminal {
        rows.push(
            [
                "SESSION ID",
                "LAST UPDATED",
                "TURNS",
                "MODEL",
                "LATEST PROMPT",
            ]
            .map(str::to_owned),
        );
    }
    for session in sessions {
        if !session.should_offer_resume() {
            continue;
        }
        let updated = session.updated.map_or_else(
            || {
                if terminal {
                    "unknown update"
                } else {
                    "unknown-version"
                }
                .to_owned()
            },
            |updated| {
                if terminal {
                    format_updated(updated)
                } else {
                    updated.to_string()
                }
            },
        );
        let turns = session
            .turn_count
            .map_or_else(|| "?".to_owned(), |turns| turns.to_string());
        let provider = session.provider.as_deref().unwrap_or("?");
        let model = session.model.as_deref().unwrap_or("?");
        let preview = session.user_preview.as_deref().unwrap_or("no user preview");
        rows.push([
            session.id.as_str().to_owned(),
            updated,
            turns,
            format!("{provider}/{model}"),
            bounded_text(preview, 80),
        ]);
    }
    let display_width = |value: &str| ratatui::text::Line::from(value).width();
    let mut widths = [0; 5];
    if terminal {
        for row in &rows {
            for (width, value) in widths.iter_mut().zip(row) {
                *width = (*width).max(display_width(value));
            }
        }
    }
    let mut output = String::new();
    for row in rows {
        for (index, value) in row.iter().enumerate() {
            if index > 0 {
                output.push_str(if terminal { "  " } else { "\t" });
            }
            output.push_str(value);
            if terminal && index < row.len() - 1 {
                output.push_str(&" ".repeat(widths[index].saturating_sub(display_width(value))));
            }
        }
        output.push('\n');
    }
    output
}

/// Shortens a home-relative path to `~/…` for the header.
pub(super) fn abbreviate_home(path: &str) -> String {
    match std::env::var_os("HOME") {
        Some(home) => abbreviate(path, &home.to_string_lossy()),
        None => path.to_owned(),
    }
}

/// The pure half of [`abbreviate_home`].
pub(super) fn abbreviate(path: &str, home: &str) -> String {
    match path.strip_prefix(home) {
        Some("") => "~".to_owned(),
        Some(rest) => format!("~{rest}"),
        None => path.to_owned(),
    }
}

#[cfg(test)]
mod tests;
