"""Paired Harbor installed-agent bridge for @earendil-works/pi-coding-agent."""

from __future__ import annotations

import json
import shlex
import tempfile
from collections.abc import Mapping
from pathlib import Path, PurePosixPath
from typing import Any, override

from harbor.agents.installed.base import BaseInstalledAgent, NonZeroAgentExitCodeError
from harbor.agents.installed.node_install import nvm_node_install_snippet
from harbor.environments.base import BaseEnvironment
from harbor.models.agent.context import AgentContext

from smith_harbor.auth import resolve_provider_api_key
from smith_harbor.constants import BRIDGE_VERSION, Serving, load_serving
from smith_harbor.smith_agent import SmithAgent

PI_PACKAGE_NAME = "@earendil-works/pi-coding-agent"
DEFAULT_PI_VERSION = "1.4.0"


class PiBenchmarkAgent(BaseInstalledAgent):
    """Run Pi inside a Harbor task sandbox using the same serving contract as Smith."""

    SUPPORTS_ATIF = False
    SUPPORTS_RESUME = False
    SUPPORTS_WINDOWS = False

    _OUTPUT_FILENAME = "pi.txt"
    _STDERR_FILENAME = "pi-stderr.log"
    _EXIT_FILENAME = "pi-exit-code.txt"
    _REMOTE_OUTPUT = PurePosixPath("/logs/agent/pi.txt")
    _REMOTE_STDERR = PurePosixPath("/logs/agent/pi-stderr.log")
    _REMOTE_EXIT = PurePosixPath("/logs/agent/pi-exit-code.txt")

    def __init__(
        self,
        logs_dir: Path,
        *,
        profile_name: str = "coding-bench",
        serving_name: str = "glm-5.3",
        run_invariants: Mapping[str, object] | None = None,
        pi_version: str = DEFAULT_PI_VERSION,
        **kwargs: Any,
    ) -> None:
        super().__init__(logs_dir, version=pi_version, **kwargs)
        self.serving: Serving = load_serving(serving_name)
        if self.serving.oauth:
            raise ValueError(
                f"Pi benchmark bridge only supports API-key servings, not {self.serving.name!r}"
            )
        if self.model_name != self.serving.harbor_model:
            raise ValueError(
                f"Pi benchmark serving {self.serving.name!r} requires "
                f"model_name={self.serving.harbor_model!r}"
            )
        self.profile_name = profile_name
        self.run_invariants = dict(run_invariants or {})
        self.pi_version = pi_version
        self._api_key: str | None = None
        self._installed_version: str | None = None

    @staticmethod
    @override
    def name() -> str:
        return "pi-harbor"

    async def _ensure_curl(self, environment: BaseEnvironment) -> None:
        check = await environment.exec(
            command="command -v curl >/dev/null && test -r /etc/ssl/certs/ca-certificates.crt",
            user="root",
            timeout_sec=15,
        )
        if check.return_code == 0:
            return
        command = (
            "if command -v apt-get >/dev/null 2>&1; then "
            "apt-get update -qq && DEBIAN_FRONTEND=noninteractive "
            "apt-get install -y -qq ca-certificates curl >/dev/null; "
            "elif command -v dnf >/dev/null 2>&1; then "
            "dnf install -y ca-certificates curl >/dev/null; "
            "elif command -v yum >/dev/null 2>&1; then "
            "yum install -y ca-certificates curl >/dev/null; "
            "elif command -v apk >/dev/null 2>&1; then "
            "apk add --no-cache ca-certificates curl bash >/dev/null; "
            "else exit 42; fi"
        )
        result = await environment.exec(command=command, user="root", timeout_sec=180)
        if result.return_code != 0:
            raise RuntimeError("sandbox lacks curl/TLS dependencies for Pi installation")

    @override
    async def install(self, environment: BaseEnvironment) -> None:
        if self.serving.credential_env_var is None:
            raise RuntimeError("API-key serving lacks a credential environment variable")
        self._api_key = resolve_provider_api_key(
            self.serving.credential_env_var, self.serving.provider
        )
        await self._ensure_curl(environment)
        package_spec = f"{PI_PACKAGE_NAME}@{self.pi_version}"
        install_result = await environment.exec(
            command=(
                "bash -c "
                + shlex.quote(
                    "set -euo pipefail; "
                    f"{nvm_node_install_snippet()} && "
                    f"npm install -g --no-audit --no-fund {shlex.quote(package_spec)} && "
                    "pi --version"
                )
            ),
            user=environment.default_user,
            timeout_sec=300,
        )
        if install_result.return_code != 0:
            detail = (install_result.stderr or install_result.stdout or "")[-1000:]
            raise RuntimeError(f"Pi installation failed: {detail}")
        lines = [
            line.strip()
            for line in (install_result.stdout or "").splitlines()
            if line.strip()
        ]
        self._installed_version = lines[-1] if lines else self.pi_version
        await self._write_safe_provenance(environment)

    async def _write_safe_provenance(self, environment: BaseEnvironment) -> None:
        safe = {
            "schema_version": 1,
            "bridge_version": BRIDGE_VERSION,
            "agent": "pi",
            "pi_package": PI_PACKAGE_NAME,
            "pi_version": self._installed_version or self.pi_version,
            "profile": self.profile_name,
            "serving": self.serving.name,
            "provider": self.serving.provider,
            "model": self.serving.model,
            "effort": self.serving.effort,
            "credential_policy": self.serving.credential_policy,
            "run_invariants": self.run_invariants,
        }
        with tempfile.TemporaryDirectory(prefix="pi-harbor-provenance-") as raw_dir:
            path = Path(raw_dir) / "provenance.json"
            path.write_text(json.dumps(safe, indent=2, sort_keys=True) + "\n", encoding="utf-8")
            await environment.upload_file(path, "/logs/agent/provenance.json")

    @staticmethod
    def _pi_command(instruction: str, serving: Serving) -> str:
        """Build the sandboxed Pi invocation without embedding credentials."""
        thinking_flag = f"--thinking {shlex.quote(serving.effort)} " if serving.effort else ""
        return (
            'export NVM_DIR="$HOME/.nvm"; '
            '[ -s "$NVM_DIR/nvm.sh" ] && . "$NVM_DIR/nvm.sh"; '
            "mkdir -p /tmp/pi-harbor-agent /logs/agent/pi/sessions; "
            f"pi --print --mode json --session-dir /logs/agent/pi/sessions "
            f"--provider {shlex.quote(serving.provider)} "
            f"--model {shlex.quote(serving.model)} "
            f"{thinking_flag}"
            f"{shlex.quote(instruction)} "
            f"</dev/null 2>{PiBenchmarkAgent._REMOTE_STDERR} "
            f"| grep -v '\"type\":\"message_update\"' "
            f"> {PiBenchmarkAgent._REMOTE_OUTPUT}; "
            "code=${PIPESTATUS[0]:-$?}; "
            f"printf '%s\\n' \"$code\" >{PiBenchmarkAgent._REMOTE_EXIT}; "
            'exit "$code"'
        )

    def _run_environment(self) -> dict[str, str]:
        if self.serving.credential_env_var is None or self._api_key is None:
            raise RuntimeError("Pi benchmark serving lacks resolved credential material")
        return {
            "PI_CODING_AGENT_DIR": "/tmp/pi-harbor-agent",
            "PI_TELEMETRY": "0",
            self.serving.credential_env_var: self._api_key,
        }

    @override
    async def run(
        self,
        instruction: str,
        environment: BaseEnvironment,
        context: AgentContext,
    ) -> None:
        with tempfile.TemporaryDirectory(prefix="pi-harbor-instruction-") as raw_dir:
            instruction_path = Path(raw_dir) / "instruction.txt"
            instruction_path.write_text(instruction, encoding="utf-8")
            await environment.upload_file(instruction_path, "/logs/agent/instruction.txt")
        pi_command = self._pi_command(instruction, self.serving)
        command = SmithAgent._task_login_command(pi_command)
        result = await environment.exec(
            command=command,
            user=environment.default_user,
            env=self._run_environment(),
        )
        if result.return_code != 0:
            raise NonZeroAgentExitCodeError(
                f"Pi returned non-zero exit code {result.return_code}; "
                "inspect pi-stderr.log and pi.txt"
            )

    @staticmethod
    def parse_output_lines(lines: list[str]) -> dict[str, Any]:
        """Parse Pi JSON stream events into apples-to-apples token and step counters."""
        input_uncached = 0
        input_cached = 0
        cache_write = 0
        output_tokens = 0
        reasoning_tokens = 0
        total_cost = 0.0
        assistant_turns = 0
        tool_calls = 0
        compactions = 0
        stop_reasons: list[str] = []
        error_messages: list[str] = []
        aborted = False

        for raw in lines:
            line = raw.strip()
            if not line:
                continue
            try:
                event = json.loads(line)
            except json.JSONDecodeError:
                continue
            if not isinstance(event, dict):
                continue
            event_type = event.get("type")
            if isinstance(event_type, str) and "compact" in event_type:
                compactions += 1
            if event_type == "agent_settled" and event.get("aborted") is True:
                aborted = True
            if event_type != "message_end":
                continue
            message = event.get("message")
            if not isinstance(message, dict) or message.get("role") != "assistant":
                continue
            assistant_turns += 1
            content = message.get("content")
            if isinstance(content, list):
                for block in content:
                    if isinstance(block, dict) and block.get("type") in {
                        "toolCall",
                        "tool_use",
                        "tool_call",
                    }:
                        tool_calls += 1
            stop_reason = message.get("stopReason")
            if isinstance(stop_reason, str):
                stop_reasons.append(stop_reason)
            error_message = message.get("errorMessage")
            if isinstance(error_message, str) and error_message:
                error_messages.append(error_message[:300])
            usage = message.get("usage")
            if isinstance(usage, dict):
                input_uncached += int(usage.get("input") or 0)
                input_cached += int(usage.get("cacheRead") or 0)
                cache_write += int(usage.get("cacheWrite") or 0)
                output_tokens += int(usage.get("output") or 0)
                reasoning_tokens += int(usage.get("reasoning") or 0)
                cost = usage.get("cost")
                if isinstance(cost, dict):
                    total_cost += float(cost.get("total") or 0.0)

        total_input = input_uncached + input_cached + cache_write
        total_output = output_tokens + reasoning_tokens
        last_stop = stop_reasons[-1] if stop_reasons else None
        reported_success = (
            assistant_turns > 0
            and not aborted
            and last_stop != "error"
            and not error_messages
        )
        return {
            "input_uncached": input_uncached,
            "input_cached": input_cached,
            "cache_write": cache_write,
            "output": output_tokens,
            "reasoning": reasoning_tokens,
            "total_input_tokens": total_input,
            "total_output_tokens": total_output,
            "cost_usd": total_cost if total_cost > 0 else None,
            "assistant_turns": assistant_turns,
            "tool_calls": tool_calls,
            "compactions": compactions,
            "stop_reasons": stop_reasons,
            "error_messages": error_messages,
            "aborted": aborted,
            "reported_success": reported_success,
        }

    @override
    def populate_context_post_run(self, context: AgentContext) -> None:
        output_file = self.logs_dir / self._OUTPUT_FILENAME
        if not output_file.exists():
            context.metadata = {"agent": "pi", "reported_success": False}
            return
        parsed = self.parse_output_lines(
            output_file.read_text(encoding="utf-8", errors="replace").splitlines()
        )
        context.n_input_tokens = parsed["total_input_tokens"]
        context.n_cache_tokens = parsed["input_cached"]
        context.n_output_tokens = parsed["total_output_tokens"]
        context.cost_usd = parsed["cost_usd"]
        context.metadata = {
            "agent": "pi",
            "pi_package": PI_PACKAGE_NAME,
            "pi_version": self._installed_version or self.pi_version,
            "serving": self.serving.name,
            **parsed,
        }
