# Setup: providers, credentials, image generation

## First run

The user runs `smith setup`. It is interactive: it picks a provider, takes
the credential with masked input, writes `~/.smith/config.toml`, and makes
a build profile with `-plan` and `-review` variants. You cannot drive the
prompts, so tell the user to run it.

## Add a provider

| Want | The user runs |
| --- | --- |
| ChatGPT subscription | `/connect chatgpt` |
| Check ChatGPT logins | `/account` or `smith setup account` from a shell |
| xAI browser login | `/connect xai` |
| OpenRouter, Google AI Studio, Claude API | `/connect openrouter`, `/connect google`, `/connect anthropic` |
| An Anthropic-compatible gateway | `smith setup`, then **Anthropic-compatible endpoint** |
| Any other endpoint | `smith setup add-provider` |
| A model on a custom endpoint | `smith setup add-model --provider <name>` |
| New or rotated key | `smith setup credential --provider <name>` |

If setup would replace a saved credential or other values, it shows the
changes and asks for confirmation. Press Enter again to replace the listed
values or Esc to go back without writing. In `/connect`, choose **Replace
these values** or **Go back** instead.

`/connect` and `/disconnect` work only while Smith is idle. They keep the
session going.

A successful ChatGPT login names the account you just connected. Use `/status`
for the active login or `/account` to compare logins and their usage windows.
`smith setup account` lists them from a shell without starting a session. It
can make one usage request per unexpired login, without refreshing, rewriting or
switching credentials. For an expired login, start a session to get usage again.

With one login, `/connect chatgpt` lets you add another or replace the stored
login. With several, choose **Sign in again to one account** and select its
reference (the email is a hint). The other logins keep their places. To remove
accounts, choose **Keep only one account**, select the login to keep and review
the removal list. Enter confirms; Esc goes back without removing anything.

These local displays show `name@example.com · Pro` when available, or the email
alone if the plan is unknown. With no usable email, Smith shows `Signed in ·
email not available`, the credential reference and any known plan. Treat the
output as private when sharing a terminal or screenshot. The label is a hint
from the stored token and usage response, not proof of identity or subscription access.

You may also write the provider table yourself, as long as you use a
credential *reference* and not a secret:

```toml
[providers.remote]
kind = "openai-compatible"
base_url = "https://provider.example/v1"
credential = "env:PROVIDER_API_KEY"
```

References are `env:VAR`, `keychain:service/account`, and
`session-json:<path>#/<field>`. Never put an `api_key` value in a file
yourself, and never put one in a project file. Common `kind` values are
`openai-compatible`, `openai-responses`, `anthropic-messages`, and
`gemini-interactions`. Known endpoints (OpenAI, OpenRouter, xAI, the Z.AI
Coding Plan, Google, Anthropic) take their model limits from the built-in
catalog.
Other endpoints need `smith setup add-model` or a `[models]` table.

Verify with `smith config explain model --profile <name>`. It fails with
the reason when a provider or model is incomplete, and it never reads a
credential.

## Installed coding agents

If Claude Code or Codex is installed, its models appear in `/model` as
`cli/claude-code/<alias>` and `cli/codex/<model>`. They need no provider
table.

## Image generation

`generate_image` exists only on the `chatgpt` provider, or on a provider
whose `base_url` is exactly `https://api.openai.com/v1`. It is also left out
in read-only postures. With another main provider, the user can switch
profile or model to one of those for the image work. To check, run
`smith config explain tools.image_generation.enabled`. `/modules` shows why
`image-generation` is inactive. To turn it off:

```toml
[modules.image-generation]
enabled = false
```

Changes apply when the session is rebuilt (`/profile`, `/model`, `/resume`)
or Smith restarts.
