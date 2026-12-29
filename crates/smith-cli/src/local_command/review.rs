//! Captures Git inspection data for a provider-backed read-only review.

use std::path::Path;

use smith_client::local_result::LocalResult;
use smith_client::review_report::{ReviewPreview, ReviewReport};
use smith_host::GitChanges;
use smith_runtime::host::HostSession;

use super::diff::patch_lines;

use super::CommandReport;

pub(super) fn command(host: &HostSession, project: &Path, scope: Option<String>) -> CommandReport {
    match report(host, project, scope) {
        ReviewReport::Confirmation(preview) => CommandReport::ReviewConfirmation(preview),
        report => CommandReport::Append(LocalResult::Review(Box::new(report))),
    }
}

pub(super) fn report(host: &HostSession, project: &Path, scope: Option<String>) -> ReviewReport {
    let scope = scope.unwrap_or_else(|| "all".to_owned());
    match GitChanges::discover(project).and_then(|git| git.inspect(Some(scope.as_str()))) {
        Ok(view) if view.content == ReviewReport::EMPTY_MESSAGE => ReviewReport::Empty,
        Ok(view) => ReviewReport::Confirmation(ReviewPreview {
            scope,
            title: view.title,
            patch: patch_lines(host, &view.content),
        }),
        Err(error) => ReviewReport::Error(error.message),
    }
}
