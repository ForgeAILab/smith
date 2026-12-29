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

### Choose a ChatGPT login

`smith setup account` lists ids, masked emails, plans, usage, reserves and
which login is in use. `/connect chatgpt` offers to replace a chosen login
or add another by name. From a shell:

```sh
smith setup account add backup
smith setup account rename chatgpt main
smith setup account reserve main 10
smith setup account use backup
smith --account backup -p 'Review the changes'
```

`use` saves the main login, like `/account backup`. A one-run flag overrides
a profile's `account = "backup"`. Both pin a login and ignore its reserve.
Without a pin, Smith automatically tries another login until reset, before
switching models. `rotate = "ask"` prompts instead; `"off"` disables swaps.
`reserve_percent = 10` stops at 90% used in any window; `rotate_at_percent`
only prompts. See [named accounts](../configuration.md#choose-a-chatgpt-login)
for the TOML tables. Never paste tokens in chat.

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
