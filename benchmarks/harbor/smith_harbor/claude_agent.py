"""Paired Harbor installed-agent bridge for Claude Code."""

from __future__ import annotations

import json
import tempfile
from collections.abc import Mapping
from pathlib import Path
from typing import Any, override

from harbor.agents.installed.claude_code import ClaudeCode
from harbor.environments.base import BaseEnvironment

from smith_harbor.auth import resolve_provider_api_key
from smith_harbor.constants import BRIDGE_VERSION, Serving, load_serving


class ClaudeBenchmarkAgent(ClaudeCode):
    """Run Claude Code inside a Harbor sandbox using the same serving contract as Smith."""

    def __init__(
        self,
        logs_dir: Path,
        *,
        profile_name: str = "prog-bench",
        serving_name: str = "opus-5.5",
        run_invariants: Mapping[str, object] | None = None,
        **kwargs: Any,
    ) -> None:
        self.serving: Serving = load_serving(serving_name)
        if self.serving.provider != "anthropic" or self.serving.oauth:
            raise ValueError(
                f"Claude Code benchmark bridge requires an Anthropic API-key serving, "
                f"not {self.serving.name!r}"
            )
        kwargs.setdefault("permission_mode", "bypassPermissions")
        if self.serving.effort:
            kwargs.setdefault("reasoning_effort", self.serving.effort)
        super().__init__(logs_dir, **kwargs)
        if self.model_name != self.serving.harbor_model:
            raise ValueError(
                f"Claude Code benchmark serving {self.serving.name!r} requires "
                f"model_name={self.serving.harbor_model!r}"
            )
        self.profile_name = profile_name
        self.run_invariants = dict(run_invariants or {})

    @staticmethod
    @override
    def name() -> str:
        return "claude-code-harbor"

    @override
    async def install(self, environment: BaseEnvironment) -> None:
        if self.serving.credential_env_var is None:
            raise RuntimeError("Anthropic serving lacks a credential environment variable")
        api_key = resolve_provider_api_key(
            self.serving.credential_env_var, self.serving.provider
        )
        # Inject only the resolved Anthropic API key and suppress OAuth/alternate tokens
        # so Claude Code authenticates identically to Smith.
        self._extra_env = {
            **self._extra_env,
            "ANTHROPIC_API_KEY": api_key,
            "CLAUDE_CODE_OAUTH_TOKEN": "",
            "ANTHROPIC_AUTH_TOKEN": "",
        }
        await super().install(environment)
        await self._write_safe_provenance(environment)

    async def _write_safe_provenance(self, environment: BaseEnvironment) -> None:
        safe = {
            "schema_version": 1,
            "bridge_version": BRIDGE_VERSION,
            "agent": "claude-code",
            "profile": self.profile_name,
            "serving": self.serving.name,
            "provider": self.serving.provider,
            "model": self.serving.model,
            "effort": self.serving.effort,
            "credential_policy": self.serving.credential_policy,
            "run_invariants": self.run_invariants,
        }
        with tempfile.TemporaryDirectory(prefix="claude-harbor-provenance-") as raw_dir:
            path = Path(raw_dir) / "provenance.json"
            path.write_text(json.dumps(safe, indent=2, sort_keys=True) + "\n", encoding="utf-8")
            await environment.upload_file(path, "/logs/agent/provenance.json")
