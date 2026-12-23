// Types only: they are erased before the extension runs. An installed copy has
// no SDK beside it, so nothing may be imported from the SDK at run time.
import type { ExtensionModule } from "../../packages/smith-ext-sdk/src/index.ts";

let reviewActive = false;
let turnsObserved = 0;

export const extension: ExtensionModule = {
  descriptor: {
    id: "review-mode",
    revision: "1",
    description: "Toggleable read-only code review mode via ToolViewResolver and a toggle command",
    default_enabled: true,
    requirements: [],
  },
  setup(ctx) {
    ctx.registerCommand({
      name: "toggle",
      description: "Toggle read-only review mode on or off",
      execute(input) {
        const arg = input.args.trim().toLowerCase();
        if (arg === "on") {
          reviewActive = true;
        } else if (arg === "off") {
          reviewActive = false;
        } else {
          reviewActive = !reviewActive;
        }
        return {
          kind: "message",
          title: "review-mode",
          body: reviewActive
            ? "Review mode is now ON (`edit` and `shell` tools are denied)."
            : "Review mode is now OFF (normal tool posture restored).",
          state: "info",
        };
      },
    });

    ctx.onToolView(
      { id: "review-mode.tool-view", revision: "1" },
      () => ({
        deny: reviewActive ? ["edit", "shell"] : [],
      }),
    );

    ctx.onContext(
      { id: "review-mode.context", revision: "1" },
      () =>
        reviewActive
          ? [
              {
                id: "review-mode.active",
                kind: "developer_instruction",
                lane: "instructions",
                sequence: 0,
                revision: "on",
                text: "Review mode is active: inspect code thoroughly, cite concrete file and line numbers, and do not attempt mutating tool calls.",
                cache_class: "ephemeral",
              },
            ]
          : [],
    );

    ctx.onEvent("turn-counter", (event) => {
      const payload = event["payload"];
      if (
        typeof payload === "object" &&
        payload !== null &&
        !Array.isArray(payload) &&
        payload["event"] === "turn_completed"
      ) {
        turnsObserved += 1;
      }
    });

    ctx.registerStatus("mode", () => ({
      name: "mode",
      label: reviewActive
        ? `review-mode on (${turnsObserved} turns)`
        : `review-mode off (${turnsObserved} turns)`,
      ...(reviewActive ? { severity: "warning" as const } : {}),
    }));
  },
};

export default extension;
