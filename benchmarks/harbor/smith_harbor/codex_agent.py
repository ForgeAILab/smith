"""Paired Harbor installed-agent bridge for OpenAI Codex CLI."""

from __future__ import annotations

import json
import tempfile
from collections.abc import Mapping
from pathlib import Path
from typing import Any, override

from harbor.agents.installed.codex import Codex
from harbor.environments.base import BaseEnvironment

from smith_harbor.auth import default_codex_auth_path
from smith_harbor.constants import BRIDGE_VERSION, Serving, load_serving


class CodexBenchmarkAgent(Codex):
    """Run Codex CLI inside a Harbor sandbox using the same serving contract as Smith."""

    def __init__(
        self,
        logs_dir: Path,
        *,
        profile_name: str = "prog-bench",
        serving_name: str = "luna-max",
        run_invariants: Mapping[str, object] | None = None,
        **kwargs: Any,
    ) -> None:
        self.serving: Serving = load_serving(serving_name)
        if not self.serving.oauth or self.serving.provider != "chatgpt":
            raise ValueError(
                f"Codex benchmark bridge requires a ChatGPT OAuth serving, "
                f"not {self.serving.name!r}"
            )
        if self.serving.effort:
            kwargs.setdefault("reasoning_effort", self.serving.effort)
        super().__init__(logs_dir, **kwargs)
        if self.model_name != self.serving.harbor_model:
            raise ValueError(
                f"Codex benchmark serving {self.serving.name!r} requires "
                f"model_name={self.serving.harbor_model!r}"
            )
        self.profile_name = profile_name
        self.run_invariants = dict(run_invariants or {})

    @staticmethod
    @override
    def name() -> str:
        return "codex-harbor"

    @override
    async def install(self, environment: BaseEnvironment) -> None:
        auth_path = default_codex_auth_path()
        if not auth_path.is_file():
            raise RuntimeError(f"Codex OAuth auth file not found at {auth_path}")
        self._extra_env = {
            **self._extra_env,
            "CODEX_AUTH_JSON_PATH": str(auth_path),
        }
        await super().install(environment)
        await self._write_safe_provenance(environment)

    async def _write_safe_provenance(self, environment: BaseEnvironment) -> None:
        safe = {
            "schema_version": 1,
            "bridge_version": BRIDGE_VERSION,
            "agent": "codex",
            "profile": self.profile_name,
            "serving": self.serving.name,
            "provider": self.serving.provider,
            "model": self.serving.model,
            "effort": self.serving.effort,
            "credential_policy": "codex_oauth_auth_json",
            "run_invariants": self.run_invariants,
        }
        with tempfile.TemporaryDirectory(prefix="codex-harbor-provenance-") as raw_dir:
            path = Path(raw_dir) / "provenance.json"
            path.write_text(json.dumps(safe, indent=2, sort_keys=True) + "\n", encoding="utf-8")
            await environment.upload_file(path, "/logs/agent/provenance.json")
