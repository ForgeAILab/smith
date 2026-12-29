use std::time::Duration;

use super::{
    ApplyOutcome, ConfigFile, ConfigReadiness, CredentialEnroller, CredentialEnrollmentError,
    CredentialRef, EffectCancellation, EnrollmentReceipt, FactoryError, HostSurface, Path,
    ResolveRequest, Result, SetupContext, SetupSubmission, factory, inspect,
    prepare_user_config_edit, setup_keychain_reference, setup_plan,
};

const CANCELLED: &str = "Setup cancelled · nothing was written";

pub(super) async fn apply_submission(
    context: &SetupContext,
    submission: SetupSubmission,
    allow_collisions: bool,
    cancellation: &EffectCancellation,
) -> ApplyOutcome {
    if cancellation.requested() {
        return ApplyOutcome::Cancelled;
    }
    if let SetupSubmission::AddModel {
        provider, model, ..
    } = &submission
        && let Some(catalog) = context.catalog.endpoint_catalogs.get(provider)
        && catalog.catalog.models.contains_key(model)
        && let Err(error) =
            crate::model_sync::validate_frozen_catalog(&context.user_dir, provider, catalog).await
    {
        return ApplyOutcome::Failed {
            message: error.to_string(),
            authentication: false,
        };
    }
    if cancellation.requested() {
        return ApplyOutcome::Cancelled;
    }
    let refresh = match &submission {
        SetupSubmission::ChangeCredential { provider, .. } => {
            Some((provider.clone(), context.selection.model.clone()))
        }
        SetupSubmission::AddProvider {
            provider, model, ..
        } => Some((provider.clone(), Some(model.clone()))),
        SetupSubmission::QuickGlm { .. } => Some((
            super::GLM_PROVIDER.into(),
            Some(super::GLM_5_3.model.into()),
        )),
        _ => None,
    };
    let credential_only = matches!(submission, SetupSubmission::ChangeCredential { .. });
    let enroller = CredentialEnroller::new();
    let outcome =
        apply_submission_with(context, submission, allow_collisions, &enroller, || async {
            let mut result = preflight(context).await;
            // Model validation can fail before the factory ever reads a reference.
            if credential_only
                && matches!(result, Err((_, false)))
                && let Some((provider, _)) = &refresh
                && let Err(error) = verify_credential(&context.user_dir, provider).await
            {
                result = Err((error.to_string(), true));
            }
            if cancellation.requested() {
                Err((CANCELLED.to_owned(), false))
            } else {
                result
            }
        })
        .await;
    match (outcome, refresh) {
        (ApplyOutcome::Failed { message, .. }, _) if message == CANCELLED => {
            ApplyOutcome::Cancelled
        }
        (ApplyOutcome::Completed(reason), Some((provider, model))) => {
            // Past the commit point: neither a timeout nor a rejected listing can roll back a key.
            let listing = refresh_models(&context.user_dir, &provider, model.as_deref()).await;
            let reasons = reason.into_iter().chain(listing).collect::<Vec<_>>();
            ApplyOutcome::Completed((!reasons.is_empty()).then(|| {
                format!(
                    "warning: credential saved for {provider}. {}. \
                 Choose a model with /model or run smith setup add-model --provider {provider}.",
                    reasons.join(". ")
                )
            }))
        }
        (outcome, _) => outcome,
    }
}

async fn verify_credential(user_dir: &Path, provider: &str) -> Result<()> {
    let file = std::fs::read_to_string(user_dir.join("config.toml"))?;
    let section = ConfigFile::parse(&file)
        .ok()
        .and_then(|mut file| file.providers.remove(provider))
        .ok_or_else(|| anyhow::anyhow!("could not read back the saved credential"))?;
    if section.api_key.is_some_and(|key| !key.is_empty()) {
        return Ok(());
    }
    let reference = CredentialRef::parse(section.credential.as_deref().unwrap_or_default())?;
    let resolver = smith_config::credential::CredentialResolver::new(user_dir);
    crate::model_sync::bounded_credential_lookup(
        move || resolver.resolve_blocking(&reference),
        Duration::from_secs(30),
    )
    .await?;
    Ok(())
}

async fn refresh_models(user_dir: &Path, provider: &str, model: Option<&str>) -> Option<String> {
    let refresh = crate::model_sync::sync_one_provider(user_dir, provider, true);
    let fresh = match tokio::time::timeout(Duration::from_secs(2), refresh).await {
        Err(_) => return Some("Model refresh timed out".into()),
        Ok(Err(error)) => return Some(format!("Model refresh failed: {error}")),
        Ok(Ok(catalog)) => catalog?,
    };
    let model = model?;
    let offered = &fresh.catalog.models;
    if offered.contains_key(model) {
        return None;
    }
    let mut message = format!("The configured model `{model}` is not in the refreshed list");
    let similar = smith_config::resolve::nearest(model, offered.keys().map(String::as_str));
    if !similar.is_empty() {
        message.push_str(&format!(". Similar models: {}", similar.join(", ")));
    }
    Some(message)
}

/// A new default joins the user's profile cycle instead of replacing it.
///
/// Read from the user file, which is the only layer setup writes. Without an
/// explicit order the resolver already cycles every main profile, so writing
/// one would only hide the profiles it leaves out.
pub(super) fn merge_profile_order(user_dir: &Path, patch: &mut ConfigFile) {
    let Some(added) = patch.profile_order.take() else {
        return;
    };
    let Some(mut order) = std::fs::read_to_string(user_dir.join("config.toml"))
        .ok()
        .and_then(|text| ConfigFile::parse(&text).ok())
        .and_then(|file| file.profile_order)
    else {
        return;
    };
    let before = order.len();
    for name in added {
        if !order.contains(&name) {
            order.push(name);
        }
    }
    if order.len() != before {
        patch.profile_order = Some(order);
    }
}

pub(super) async fn apply_submission_with<F, Fut>(
    context: &SetupContext,
    submission: SetupSubmission,
    allow_collisions: bool,
    enroller: &CredentialEnroller,
    run_preflight: F,
) -> ApplyOutcome
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<(), (String, bool)>>,
{
    let credential_only = matches!(submission, SetupSubmission::ChangeCredential { .. });
    let explicit_model = match &submission {
        SetupSubmission::AddModel {
            provider,
            model,
            limits,
            ..
        } => Some((
            format!("{provider}/{model}"),
            *limits,
            super::model_limits::configured_model_section(context, provider, model),
        )),
        _ => None,
    };
    let cache_backed_model = match &submission {
        SetupSubmission::AddModel {
            provider,
            model,
            limits,
            ..
        } if cache_supplies_limits(context, provider, model, *limits) => {
            Some(format!("{provider}/{model}"))
        }
        _ => None,
    };
    let mut plan = match setup_plan(submission) {
        Ok(plan) => plan,
        Err(error) => {
            return ApplyOutcome::Failed {
                message: error.to_string(),
                authentication: false,
            };
        }
    };
    merge_profile_order(&context.user_dir, &mut plan.patch);
    if let Some(model) = cache_backed_model {
        // Discovery publishes generated metadata in the scoped cache. An
        // unchanged selection must not turn it into a permanent TOML override.
        plan.patch.models.remove(&model);
    } else if let Some((model, limits, explicit)) = explicit_model
        && let Some(patch) = plan.patch.models.get_mut(&model)
    {
        // Setup writes the user file, but a reviewed value may already belong
        // to a higher project layer. Do not copy unchanged effective leaves
        // into lower-precedence user overrides or create false collisions.
        if explicit.context_tokens == Some(limits.context_tokens) {
            patch.context_tokens = None;
        }
        if explicit.max_input_tokens == Some(limits.max_input_tokens) {
            patch.max_input_tokens = None;
        }
        if explicit.max_output_tokens == Some(limits.max_output_tokens) {
            patch.max_output_tokens = None;
        }
        if patch.context_tokens.is_none()
            && patch.max_input_tokens.is_none()
            && patch.max_output_tokens.is_none()
        {
            plan.patch.models.remove(&model);
        }
    }
    let prepared = match prepare_user_config_edit(&context.user_dir, &plan.patch) {
        Ok(prepared) => prepared,
        Err(error) => {
            return ApplyOutcome::Failed {
                message: error.to_string(),
                authentication: false,
            };
        }
    };
    if !allow_collisions && !prepared.collisions().is_empty() {
        return ApplyOutcome::Collision(prepared.preview());
    }

    let receipt = match enroll_if_needed(enroller, plan.credential_reference.as_ref(), plan.secret)
        .await
    {
        Ok(receipt) => receipt,
        Err(error) => {
            return ApplyOutcome::Failed {
                authentication: error.can_use_environment_instead(),
                message: format!(
                    "{error}. Choose the environment-variable option if protected storage is unavailable."
                ),
            };
        }
    };

    let committed = match prepared.commit(allow_collisions) {
        Ok(committed) => committed,
        Err(error) => {
            let cleanup = restore_enrollment(enroller, receipt);
            return ApplyOutcome::Failed {
                message: append_cleanup(error.to_string(), cleanup.err()),
                authentication: false,
            };
        }
    };

    match run_preflight().await {
        Ok(()) => {
            committed.accept();
            ApplyOutcome::Completed(None)
        }
        Err((message, false)) if credential_only && message != CANCELLED => {
            committed.accept();
            ApplyOutcome::Completed(Some(message))
        }
        Err((message, authentication)) => {
            let rollback = committed.rollback();
            let cleanup = restore_enrollment(enroller, receipt);
            let message = append_cleanup(append_cleanup(message, rollback.err()), cleanup.err());
            ApplyOutcome::Failed {
                message,
                authentication,
            }
        }
    }
}

fn cache_supplies_limits(
    context: &SetupContext,
    provider: &str,
    model: &str,
    limits: super::SetupModelLimits,
) -> bool {
    let Some(section) = super::model_limits::configured_provider_section(context, provider) else {
        return false;
    };
    let Some(kind) = section.kind.as_deref() else {
        return false;
    };
    let Some(binding) = context
        .catalog
        .bound_provider(provider, kind, section.base_url.as_deref())
    else {
        return false;
    };
    if binding
        .provider
        .models
        .get(model)
        .and_then(|model| model.limits)
        .is_none()
    {
        return false;
    }
    super::model_limits::prepared_model_limits(context, provider, model).is_some_and(|resolved| {
        resolved.context_tokens == limits.context_tokens
            && resolved.max_input_tokens == limits.max_input_tokens
            && resolved.max_output_tokens == limits.max_output_tokens
    })
}

async fn enroll_if_needed(
    enroller: &CredentialEnroller,
    reference: Option<&CredentialRef>,
    secret: Option<agent_runtime_core::store::Secret>,
) -> Result<Option<EnrollmentReceipt>, CredentialEnrollmentError> {
    let (Some(reference), Some(secret)) = (reference, secret) else {
        return Ok(None);
    };
    let enroller = enroller.clone();
    let reference = reference.clone();
    tokio::task::spawn_blocking(move || enroller.enroll(&reference, &secret))
        .await
        .map_err(|_| CredentialEnrollmentError::Backend {
            reference: reference_for_task_failure(),
            operation: smith_config::credential::EnrollmentOperation::Store,
            cause: smith_config::credential::KeychainError::Unavailable(
                "the credential task did not complete".into(),
            ),
        })?
        .map(Some)
}

fn reference_for_task_failure() -> CredentialRef {
    setup_keychain_reference("unknown").expect("the fixed reference is valid")
}

fn restore_enrollment(
    enroller: &CredentialEnroller,
    receipt: Option<EnrollmentReceipt>,
) -> Result<(), CredentialEnrollmentError> {
    match receipt {
        Some(receipt) => enroller.restore(receipt),
        None => Ok(()),
    }
}

fn append_cleanup(mut message: String, cleanup: Option<impl std::fmt::Display>) -> String {
    if let Some(cleanup) = cleanup {
        message.push_str(&format!("; rollback also reported: {cleanup}"));
    }
    message
}

async fn preflight(context: &SetupContext) -> Result<(), (String, bool)> {
    let request = crate::plugins::with_known_plugins(
        ResolveRequest::for_project(&context.project)
            .with_home_dir(
                context
                    .user_dir
                    .parent()
                    .expect("setup has a user directory"),
            )
            .with_catalog(context.catalog.clone())
            .with_known_modules(crate::modules::known_modules())
            .with_env(std::env::vars())
            .with_cli(context.selection.overrides()),
    )
    .map_err(|error| (error.to_string(), false))?;
    let request = crate::config_command::authorize_catalog(request)
        .map_err(|error| (error.to_string(), false))?;
    let resolution = match inspect(&request) {
        ConfigReadiness::Ready(resolution) => *resolution,
        ConfigReadiness::Unconfigured(_) => {
            return Err((
                "the reviewed edit still leaves Smith unconfigured; make the new pair the default"
                    .into(),
                false,
            ));
        }
        ConfigReadiness::Invalid(error) => return Err((error.to_string(), false)),
    };
    if let Err(error) =
        smith_runtime::host::validate_host_policy(&resolution.config, &context.project)
    {
        return Err((error.to_string(), false));
    }
    let runtime = crate::runtime_host::preflight_request(
        &resolution,
        &context.project,
        HostSurface::Terminal,
        Some(context.catalog.clone()),
    )
    .map_err(|error| (error.to_string(), false))?;
    factory::preflight(&runtime)
        .await
        .map(|_| ())
        .map_err(|error| {
            let authentication = matches!(
                error,
                FactoryError::Credential(_)
                    | FactoryError::CredentialReference { .. }
                    | FactoryError::CredentialTask
                    | FactoryError::CredentialTimeout { .. }
            );
            (error.to_string(), authentication)
        })
}
