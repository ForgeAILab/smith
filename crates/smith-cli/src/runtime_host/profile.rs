use crate::cli::Selection;

pub(crate) fn restore(
    selection: &mut Selection,
    previous: Selection,
    error: anyhow::Error,
) -> String {
    selection.profile = previous.profile;
    selection.provider = previous.provider;
    selection.model = previous.model;
    format!("profile unchanged · {error:#}")
}
