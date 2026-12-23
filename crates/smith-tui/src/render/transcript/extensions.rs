//! The `/extensions` listing: tier badge, health, grants, and stderr tail.

use ratatui::text::{Line, Span};
use smith_client::extensions_report::{
    self, ExtensionRow, ExtensionStatus, ExtensionTier, ExtensionsReport,
};

use crate::theme::{Theme, Tone};

use super::super::reports;
use super::text::report_field;

pub(super) fn render_extensions_report(
    report: &ExtensionsReport,
    width: u16,
    theme: Theme,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if report.rows.is_empty() && report.problems.is_empty() {
        lines.extend(reports::text(
            "no extensions are installed; add one under ~/.smith/extensions or .smith/extensions",
            width,
            theme.style(Tone::Dim),
        ));
    }
    let label_width = reports::label_width(
        report
            .rows
            .iter()
            .flat_map(extensions_report::row_fields)
            .map(|(label, _)| label)
            .chain(["tier", "source"])
            .chain(report.runtime_label.as_ref().map(|_| "script runtime")),
        width,
    );
    for row in &report.rows {
        lines.extend(render_row(row, label_width, width, theme));
    }
    if !report.problems.is_empty() {
        lines.extend(reports::text(
            "not loaded",
            width,
            theme.style(Tone::Heading),
        ));
        for problem in &report.problems {
            lines.extend(reports::text(
                &extensions_report::problem_line(problem),
                width,
                theme.style(Tone::Danger),
            ));
        }
    }
    if let Some(runtime) = &report.runtime_label {
        lines.extend(report_field(
            "script runtime",
            runtime,
            Tone::Default,
            label_width,
            width,
            theme,
        ));
    }
    if !report.ignored_settings.is_empty() {
        lines.extend(reports::text(
            "ignored settings (only your user configuration can narrow grants)",
            width,
            theme.style(Tone::Warning),
        ));
        for setting in &report.ignored_settings {
            lines.extend(reports::text(
                &format!("  {setting}"),
                width,
                theme.style(Tone::Warning),
            ));
        }
    }
    lines.extend(reports::text(
        extensions_report::GUIDANCE,
        width,
        theme.style(Tone::Dim),
    ));
    lines
}

fn render_row(
    row: &ExtensionRow,
    label_width: usize,
    width: u16,
    theme: Theme,
) -> Vec<Line<'static>> {
    let mut lines = reports::spans(
        Line::from(vec![
            Span::styled(row.id.clone(), theme.style(Tone::Heading)),
            Span::styled(" · ", theme.style(Tone::Dim)),
            Span::styled(
                format!("[{}]", row.tier.label()),
                theme.style(tier_tone(row.tier)),
            ),
            Span::styled(" · ", theme.style(Tone::Dim)),
            Span::styled(row.status_label(), theme.style(status_tone(&row.status))),
        ]),
        width,
    );
    if !row.description.is_empty() {
        lines.extend(reports::text(
            &row.description,
            width,
            theme.style(Tone::Default),
        ));
    }
    let mut fields = vec![
        ("tier", row.tier.isolation().to_owned()),
        ("source", row.source.label()),
    ];
    fields.extend(extensions_report::row_fields(row));
    for (label, value) in fields {
        let tone = match label {
            "withheld by you" | "diagnostic" => Tone::Warning,
            "tier" if row.tier == ExtensionTier::Process => Tone::Warning,
            _ => Tone::Default,
        };
        lines.extend(report_field(label, &value, tone, label_width, width, theme));
    }
    let (omitted, stderr) = row.stderr_window();
    if !stderr.is_empty() {
        let tone = if matches!(row.status, ExtensionStatus::Failed(_)) {
            Tone::Danger
        } else {
            Tone::Dim
        };
        lines.extend(reports::text(
            &extensions_report::stderr_heading(omitted, stderr.len()),
            width,
            theme.style(Tone::Dim),
        ));
        for line in stderr {
            lines.extend(reports::text(
                &format!("  {line}"),
                width,
                theme.style(tone),
            ));
        }
    }
    lines
}

fn tier_tone(tier: ExtensionTier) -> Tone {
    match tier {
        // A subprocess has host OS access, so its badge never reads as safe.
        ExtensionTier::Process => Tone::Warning,
        ExtensionTier::Wasm => Tone::Success,
        ExtensionTier::BuiltIn => Tone::Dim,
        ExtensionTier::ThirdParty => Tone::Accent,
    }
}

fn status_tone(status: &ExtensionStatus) -> Tone {
    match status {
        ExtensionStatus::Active => Tone::Success,
        ExtensionStatus::Off => Tone::Dim,
        ExtensionStatus::Inactive(_) | ExtensionStatus::Untrusted | ExtensionStatus::Changed => {
            Tone::Warning
        }
        ExtensionStatus::Failed(_) => Tone::Danger,
    }
}
