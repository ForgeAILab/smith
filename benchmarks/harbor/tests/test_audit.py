from __future__ import annotations

import json
from pathlib import Path

import pytest

from smith_harbor.audit import JobAuditError, audit_job
from smith_harbor.auth import SelectedAuth


@pytest.fixture(autouse=True)
def _no_host_codex_auth(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("CODEX_AUTH_JSON_PATH", str(tmp_path / "absent-codex-auth.json"))


def _codex_auth(tmp_path: Path) -> Path:
    path = tmp_path / "codex-auth.json"
    path.write_text(
        json.dumps(
            {
                "OPENAI_API_KEY": None,
                "tokens": {
                    "access_token": "codex-access-secret",
                    "refresh_token": "codex-refresh-secret",
                    "id_token": "codex-id-secret",
                    "account_id": "acct-not-a-secret",
                },
            }
        ),
        encoding="utf-8",
    )
    return path


def test_job_audit_checks_codex_tokens_but_not_account_ids(tmp_path: Path) -> None:
    job = tmp_path / "job"
    job.mkdir()
    (job / "result.json").write_text("{}", encoding="utf-8")
    (job / "rollout.jsonl").write_text('{"account_id":"acct-not-a-secret"}', encoding="utf-8")

    report = audit_job(
        job,
        selected=SelectedAuth("chatgpt", "oauth-secret"),
        source_auth_path=tmp_path / "source-auth.json",
        codex_auth_path=_codex_auth(tmp_path),
    )

    assert report["status"] == "ok"
    assert report["codex_auth_tokens_checked"] == 3
    assert report["codex_auth_token_hits"] == 0


def test_job_audit_fails_closed_on_codex_token(tmp_path: Path) -> None:
    job = tmp_path / "job"
    job.mkdir()
    (job / "result.json").write_text("{}", encoding="utf-8")
    (job / "codex.txt").write_text("Bearer codex-refresh-secret", encoding="utf-8")

    with pytest.raises(JobAuditError, match="no credential content was printed"):
        audit_job(
            job,
            selected=SelectedAuth("chatgpt", "oauth-secret"),
            source_auth_path=tmp_path / "source-auth.json",
            codex_auth_path=_codex_auth(tmp_path),
        )


def test_job_audit_reports_safe_counts_without_credential_content(tmp_path: Path) -> None:
    job = tmp_path / "job"
    job.mkdir()
    (job / "result.json").write_text("{}", encoding="utf-8")
    (job / "trajectory.json").write_text("safe", encoding="utf-8")

    report = audit_job(
        job,
        selected=SelectedAuth("chatgpt", "oauth-secret"),
        source_auth_path=tmp_path / "source-auth.json",
    )

    assert report["status"] == "ok"
    assert report["credential_value_hits"] == 0
    assert report["collected_auth_documents"] == 0


@pytest.mark.parametrize(
    ("filename", "content"),
    [("leak.txt", "oauth-secret"), ("auth.json", "not-the-secret")],
)
def test_job_audit_fails_closed_on_oauth_material(
    tmp_path: Path, filename: str, content: str
) -> None:
    job = tmp_path / "job"
    job.mkdir()
    (job / "result.json").write_text("{}", encoding="utf-8")
    (job / filename).write_text(content, encoding="utf-8")

    with pytest.raises(JobAuditError, match="no credential content was printed"):
        audit_job(
            job,
            selected=SelectedAuth("chatgpt", "oauth-secret"),
            source_auth_path=tmp_path / "source-auth.json",
        )
