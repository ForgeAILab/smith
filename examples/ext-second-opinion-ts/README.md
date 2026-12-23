# `ext-second-opinion-ts`

TypeScript counterpart of `examples/wasm-module-second-opinion`, running over
Smith's capability-brokered `smith-ext/1` subprocess protocol.

It requests only `model` and `session_history` capabilities, reads recent
canonical history through `ctx.host.sessionHistory(16)`, and calls
`ctx.host.complete(...)` without ever seeing provider credentials.

## Try it

```sh
smith plugin add ./examples/ext-second-opinion-ts
```
