from __future__ import annotations

import json
import tomllib
from pathlib import Path

import pytest
from harbor.models.agent.context import AgentContext

from smith_harbor.constants import load_serving, smith_config_toml
from smith_harbor.pi_agent import PiBenchmarkAgent
from smith_harbor.profiles import ProfileError, job_config, load_profile


def test_opus_serving_config_uses_anthropic_effort_dialect() -> None:
    rendered = smith_config_toml(serving=load_serving("opus-5.5"), persistence=True)
    assert "api_key" not in rendered
    config = tomllib.loads(rendered)
    assert config["profiles"]["harbor"]["provider"] == "anthropic"
    assert config["profiles"]["harbor"]["model"] == "claude-opus-5-5"
    assert config["providers"]["anthropic"]["kind"] == "anthropic-messages"
    assert config["providers"]["anthropic"]["credential"] == "env:ANTHROPIC_API_KEY"
    model = config["models"]["anthropic/claude-opus-5-5"]
    assert model["reasoning"]["dialect"] == "anthropic-effort"
    assert model["reasoning"]["default_effort"] == "high"
    assert config["persistence"]["enabled"] is True


def test_pi_agent_command_and_job_config(tmp_path: Path) -> None:
    opus = load_serving("opus-5.5")
    glm = load_serving("glm-5.3")

    opus_cmd = PiBenchmarkAgent._pi_command("fix bug", opus)
    assert "--provider anthropic" in opus_cmd
    assert "--model claude-opus-5-5" in opus_cmd
    assert "--thinking high" in opus_cmd

    glm_cmd = PiBenchmarkAgent._pi_command("fix bug", glm)
    assert "--provider zai" in glm_cmd
    assert "--model glm-5.3" in glm_cmd
    assert "--thinking" not in glm_cmd

    config = job_config(
        load_profile("coding-bench"),
        job_name="pi-opus-coding-bench",
        jobs_dir=tmp_path,
        concurrency=3,
        serving=opus,
        agent="pi",
    )
    (agent,) = config["agents"]
    assert agent["import_path"] == "smith_harbor.pi_agent:PiBenchmarkAgent"
    assert agent["model_name"] == "anthropic/claude-opus-5-5"
    assert agent["kwargs"]["run_invariants"]["agent"] == "pi"

    with pytest.raises(ProfileError, match="API-key"):
        job_config(
            load_profile("coding-bench"),
            job_name="pi-luna",
            jobs_dir=tmp_path,
            serving=load_serving("luna-max"),
            agent="pi",
        )


def test_pi_output_parser_counts_cache_write_and_errors(tmp_path: Path) -> None:
    logs = tmp_path / "logs"
    logs.mkdir()
    lines = [
        json.dumps({"type": "session", "version": 3}),
        json.dumps(
            {
                "type": "message_end",
                "message": {
                    "role": "assistant",
                    "content": [{"type": "toolCall", "id": "1", "name": "bash"}],
                    "stopReason": "toolUse",
                    "usage": {
                        "input": 100,
                        "cacheRead": 500,
                        "cacheWrite": 400,
                        "output": 50,
                        "reasoning": 20,
                        "cost": {"total": 0.01},
                    },
                },
            }
        ),
        json.dumps(
            {
                "type": "message_end",
                "message": {
                    "role": "assistant",
                    "content": [{"type": "text", "text": "done"}],
                    "stopReason": "stop",
                    "usage": {
                        "input": 10,
                        "cacheRead": 900,
                        "cacheWrite": 90,
                        "output": 30,
                        "reasoning": 0,
                        "cost": {"total": 0.005},
                    },
                },
            }
        ),
        json.dumps({"type": "agent_settled", "aborted": False}),
    ]
    (logs / "pi.txt").write_text("\n".join(lines) + "\n", encoding="utf-8")

    agent = PiBenchmarkAgent(
        logs,
        model_name="anthropic/claude-opus-5-5",
        serving_name="opus-5.5",
    )
    ctx = AgentContext()
    agent.populate_context_post_run(ctx)

    assert ctx.n_input_tokens == 2000
    assert ctx.n_cache_tokens == 1400
    assert ctx.n_output_tokens == 100
    assert ctx.cost_usd == pytest.approx(0.015)
    assert ctx.metadata is not None
    assert ctx.metadata["cache_write"] == 490
    assert ctx.metadata["tool_calls"] == 1
    assert ctx.metadata["reported_success"] is True
