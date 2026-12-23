import { describe, expect, test } from "bun:test";
import { spawn } from "node:child_process";
import { mkdtemp, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { PassThrough } from "node:stream";
import {
  ExtensionServer,
  MAX_MESSAGE_BYTES,
  PROTOCOL_VERSION,
  defineExtension,
  isRecord,
  textOutcome,
  type MountContext,
} from "../src/index.ts";

const defaultMountContext: MountContext = {
  settings: [],
  plugin_data_root: "plugin-data",
  posture: "read_write",
  has_image_binding: false,
  has_session_history: true,
  semantic_summary_enabled: false,
  max_input_tokens: 128_000,
  built_in_tools: true,
  grants: [
    { capability: "model", roots: [], hosts: [] },
    { capability: "host_read", roots: ["session-history", "plugin-data"], hosts: [] },
    { capability: "workspace_read", roots: ["workspace"], hosts: [] },
  ],
};

describe("ExtensionServer smith-ext/1 protocol", () => {
  test("initializes, handles tools with bidirectional host broker calls, commands, all 6 pipeline seams, observer, watcher, status, and shutdown", async () => {
    const observed: string[] = [];
    const committed: string[] = [];
    const ext = defineExtension({
      id: "full-test",
      revision: "1",
      description: "Full seam test extension",
      setup(ctx) {
        ctx.registerTool({
          name: "inspect",
          description: "Inspect via host broker",
          parameters: { type: "object", properties: {} },
          async execute() {
            const text = await ctx.host.fsReadText("workspace", "README.md");
            const kv = await ctx.host.kvGet("token");
            const completion = await ctx.host.complete({
              messages: [{ role: "user", text }],
              max_output_tokens: 64,
            });
            return textOutcome(`${text}|${kv === null ? "none" : "hit"}|${completion.text}`);
          },
        });
        ctx.registerCommand({
          name: "ping",
          description: "Ping command",
          execute(input) {
            if (input.args.trim() === "prompt") {
              return { kind: "submit_prompt", text: "Run tests now", display_label: "/full-test:ping" };
            }
            return { kind: "message", title: "ping", body: `pong:${input.args}`, state: "info" };
          },
        });
        ctx.onContext({ id: "c1", revision: "1" }, () => [
          { id: "f1", kind: "memory", lane: "memory", sequence: 0, revision: "1", text: "note" },
        ]);
        ctx.onHistoryProject({ id: "h1", revision: "1" }, () => ({ unchanged: true }));
        ctx.onToolView({ id: "tv1", revision: "1" }, () => ({ deny: ["shell"] }));
        ctx.onModelIntercept({ id: "m1", revision: "1" }, () => ({ temperature: 0.2 }));
        ctx.onToolOutput({ id: "to1", revision: "1" }, (view) => ({
          ...view.outcome,
          content: [...view.outcome.content, { type: "text", text: "annotated" }],
        }));
        ctx.onTurnCommit({ id: "tc1", revision: "1" }, (view) => {
          committed.push(view.phase);
        });
        ctx.onEvent("obs1", (event) => {
          if (typeof event["kind"] === "string") {
            observed.push(event["kind"]);
          }
        });
        ctx.registerWatcher("w1", () => [{ text: "new mail" }]);
        ctx.registerStatus("s1", () => ({ name: "s1", label: "ready", severity: "info" }));
      },
    });

    const sIn = new PassThrough();
    const sOut = new PassThrough();
    const liveServer = new ExtensionServer(ext, sIn, sOut);
    const pending = new Map<string, (msg: Record<string, unknown>) => void>();
    let seq = 1;
    const rl = createInterface({ input: sOut, crlfDelay: Infinity });
    rl.on("line", (line) => {
      const msg = JSON.parse(line) as Record<string, unknown>;
      if (typeof msg["method"] === "string" && msg["id"] !== undefined) {
        const method = msg["method"];
        const result =
          method === "host/fs.read"
            ? { bytes_base64: Buffer.from("hello-readme", "utf8").toString("base64") }
            : method === "host/kv.get"
              ? { value_base64: null }
              : method === "host/model.complete"
                ? { text: "looks-good", finish_reason: "stop", usage: [] }
                : {};
        sIn.write(`${JSON.stringify({ jsonrpc: "2.0", id: msg["id"], result })}\n`);
        return;
      }
      if (typeof msg["id"] === "string") {
        const fn = pending.get(msg["id"]);
        pending.delete(msg["id"]);
        fn?.(msg);
      }
    });
    const runPromise = liveServer.run();
    const rpc = (method: string, params: Record<string, unknown> = {}) =>
      new Promise<Record<string, unknown>>((resolveFn) => {
        const id = `h-${seq++}`;
        pending.set(id, resolveFn);
        sIn.write(`${JSON.stringify({ jsonrpc: "2.0", id, method, params })}\n`);
      });

    const init = await rpc("initialize", {
      protocol_version: PROTOCOL_VERSION,
      mount_context: defaultMountContext,
    });
    const initResult = init["result"] as Record<string, unknown>;
    expect(initResult["protocol_version"]).toBe("1");
    expect((initResult["mounted"] as Record<string, unknown>)["kind"]).toBe("contributions");

    const toolRes = await rpc("tool/call", {
      id: "inspect",
      session: "s1",
      turn: "t1",
      request: "r1",
      call_id: "c1",
      arguments_json: "{}",
    });
    expect(toolRes["result"]).toEqual({
      value: null,
      content: [{ type: "text", text: "hello-readme|none|looks-good" }],
      is_error: false,
    });

    const cmdMsg = await rpc("command/run", {
      name: "ping",
      session: "s1",
      args: "abc",
      interactive: true,
    });
    expect(cmdMsg["result"]).toEqual({ kind: "message", title: "ping", body: "pong:abc", state: "info" });

    const cmdPrompt = await rpc("command/run", {
      name: "ping",
      session: "s1",
      args: "prompt",
      interactive: false,
    });
    expect(cmdPrompt["result"]).toEqual({
      kind: "submit_prompt",
      text: "Run tests now",
      display_label: "/full-test:ping",
    });

    expect(
      (await rpc("pipeline/contribute_context", { id: "c1", session: "s1", turn: "t1", history: [], activation: "a", state: null }))["result"],
    ).toEqual({
      fragments: [{ id: "f1", kind: "memory", lane: "memory", sequence: 0, revision: "1", text: "note" }],
    });
    expect(
      (await rpc("pipeline/history_project", { id: "h1", session: "s1", turn: "t1", messages: [] }))["result"],
    ).toEqual({ unchanged: true });
    expect(
      (await rpc("pipeline/resolve_tool_view", { id: "tv1", session: "s1", turn: "t1", available_tools: ["read", "shell"] }))["result"],
    ).toEqual({ deny: ["shell"] });
    expect(
      (await rpc("pipeline/intercept_model", { id: "m1", session: "s1", turn: "t1", model: "m" }))["result"],
    ).toEqual({ temperature: 0.2 });
    expect(
      (
        await rpc("pipeline/process_tool_output", {
          id: "to1",
          session: "s1",
          turn: "t1",
          request: "r1",
          call: { id: "c1", name: "read", arguments_json: "{}" },
          outcome: textOutcome("orig"),
        })
      )["result"],
    ).toEqual({
      outcome: {
        value: null,
        content: [
          { type: "text", text: "orig" },
          { type: "text", text: "annotated" },
        ],
        is_error: false,
      },
    });
    await rpc("pipeline/turn_commit", { id: "tc1", session: "s1", turn: "t1", phase: "committed", usage: {} });
    expect(committed).toEqual(["committed"]);

    sIn.write(`${JSON.stringify({ jsonrpc: "2.0", method: "observer/event", params: { name: "obs1", event: { kind: "turn_started" } } })}\n`);
    expect((await rpc("watcher/poll", { id: "w1" }))["result"]).toEqual({ notices: [{ text: "new mail" }] });
    expect((await rpc("status/read", { id: "s1" }))["result"]).toEqual({
      item: { name: "s1", label: "ready", severity: "info" },
    });
    expect(observed).toEqual(["turn_started"]);

    const unknownRes = await rpc("unknown/method", {});
    expect((unknownRes["error"] as Record<string, unknown>)["code"]).toBe(-32601);

    await rpc("shutdown", {});
    sIn.end();
    await runPromise;
    rl.close();
  });

  test("handles inactive extension, invalid JSON, and oversized frames safely", async () => {
    const ext = defineExtension({
      id: "inactive-ext",
      revision: "1",
      description: "Inactive test",
      setup(ctx) {
        ctx.inactive("missing capability");
      },
    });
    const sIn = new PassThrough();
    const sOut = new PassThrough();
    const server = new ExtensionServer(ext, sIn, sOut);
    const lines: Record<string, unknown>[] = [];
    const rl = createInterface({ input: sOut, crlfDelay: Infinity });
    const received = new Promise<void>((resolveDone) => {
      rl.on("line", (line) => {
        lines.push(JSON.parse(line) as Record<string, unknown>);
        if (lines.length === 4) {
          resolveDone();
        }
      });
    });
    const runPromise = server.run();
    sIn.write("not-json\n");
    sIn.write(`${"x".repeat(MAX_MESSAGE_BYTES + 16)}\n`);
    sIn.write(
      `${JSON.stringify({
        jsonrpc: "2.0",
        id: "h-1",
        method: "initialize",
        params: { protocol_version: "1", mount_context: defaultMountContext },
      })}\n`,
    );
    sIn.write(`${JSON.stringify({ jsonrpc: "2.0", id: "h-2", method: "shutdown", params: {} })}\n`);
    await received;
    sIn.end();
    await runPromise;
    rl.close();

    expect((lines[0]?.["error"] as Record<string, unknown>)["code"]).toBe(-32700);
    expect((lines[1]?.["error"] as Record<string, unknown>)["code"]).toBe(-32600);
    expect(((lines[2]?.["result"] as Record<string, unknown>)["mounted"] as Record<string, unknown>)).toEqual({
      kind: "inactive",
      reason: "missing capability",
    });
  });

  test("subprocess runner loads both example extensions end-to-end", async () => {
    const runner = resolve(import.meta.dir, "../src/runner.ts");
    const reviewEntry = resolve(import.meta.dir, "../../../examples/ext-review-mode/index.ts");
    const secondOpinionEntry = resolve(import.meta.dir, "../../../examples/ext-second-opinion-ts/index.ts");

    // 1. ext-review-mode subprocess test
    const child = spawn("bun", [runner, reviewEntry], { stdio: ["pipe", "pipe", "pipe"] });
    const rl = createInterface({ input: child.stdout, crlfDelay: Infinity });
    const pending = new Map<string, (msg: Record<string, unknown>) => void>();
    rl.on("line", (line) => {
      const msg = JSON.parse(line) as Record<string, unknown>;
      if (typeof msg["id"] === "string") {
        const fn = pending.get(msg["id"]);
        pending.delete(msg["id"]);
        fn?.(msg);
      }
    });
    const rpc = (id: string, method: string, params: Record<string, unknown>) =>
      new Promise<Record<string, unknown>>((resolveFn) => {
        pending.set(id, resolveFn);
        child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", id, method, params })}\n`);
      });

    const init = await rpc("1", "initialize", { protocol_version: "1", mount_context: defaultMountContext });
    expect(((init["result"] as Record<string, unknown>)["descriptor"] as Record<string, unknown>)["id"]).toBe(
      "review-mode",
    );
    expect((await rpc("2", "pipeline/resolve_tool_view", { id: "review-mode.tool-view", session: "s", turn: "t", available_tools: ["edit", "shell"] }))["result"]).toEqual({
      deny: [],
    });
    await rpc("3", "command/run", { name: "toggle", session: "s", args: "on", interactive: true });
    expect((await rpc("4", "pipeline/resolve_tool_view", { id: "review-mode.tool-view", session: "s", turn: "t", available_tools: ["edit", "shell"] }))["result"]).toEqual({
      deny: ["edit", "shell"],
    });
    await rpc("5", "shutdown", {});
    child.stdin.end();
    await new Promise<void>((resolveExit) => child.once("exit", () => resolveExit()));
    rl.close();

    // 2. ext-second-opinion-ts subprocess test with bidirectional host callbacks
    const child2 = spawn("bun", [runner, secondOpinionEntry], { stdio: ["pipe", "pipe", "pipe"] });
    const rl2 = createInterface({ input: child2.stdout, crlfDelay: Infinity });
    const pending2 = new Map<string, (msg: Record<string, unknown>) => void>();
    rl2.on("line", (line) => {
      const msg = JSON.parse(line) as Record<string, unknown>;
      if (typeof msg["method"] === "string" && msg["id"] !== undefined) {
        const result =
          msg["method"] === "host/session.history"
            ? { messages: [{ role: "user", content: [{ type: "text", text: "Fix bug" }] }] }
            : { text: "Check edge cases", finish_reason: "stop", usage: [] };
        child2.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", id: msg["id"], result })}\n`);
        return;
      }
      if (typeof msg["id"] === "string") {
        const fn = pending2.get(msg["id"]);
        pending2.delete(msg["id"]);
        fn?.(msg);
      }
    });
    const rpc2 = (id: string, method: string, params: Record<string, unknown>) =>
      new Promise<Record<string, unknown>>((resolveFn) => {
        pending2.set(id, resolveFn);
        child2.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", id, method, params })}\n`);
      });

    await rpc2("1", "initialize", { protocol_version: "1", mount_context: defaultMountContext });
    const review = await rpc2("2", "tool/call", {
      id: "review",
      session: "s",
      turn: "t",
      request: "r",
      call_id: "c",
      arguments_json: JSON.stringify({ question: "Any issues?" }),
    });
    expect(review["result"]).toEqual({
      value: null,
      content: [{ type: "text", text: "Check edge cases" }],
      is_error: false,
    });
    await rpc2("3", "shutdown", {});
    child2.stdin.end();
    await new Promise<void>((resolveExit) => child2.once("exit", () => resolveExit()));
    rl2.close();
  });
});

describe("the stdio runner", () => {
  const runner = resolve(import.meta.dir, "../src/runner.ts");

  async function start(source: string) {
    const dir = await mkdtemp(join(tmpdir(), "smith-ext-"));
    const entry = join(dir, "ext.ts");
    await writeFile(entry, source);
    const child = spawn(process.execPath, [runner, entry], { stdio: ["pipe", "pipe", "pipe"] });
    const lines: string[] = [];
    let stderr = "";
    createInterface({ input: child.stdout }).on("line", (line) => lines.push(line));
    child.stderr.on("data", (chunk) => (stderr += String(chunk)));
    const exited = new Promise<number | null>((done) => child.on("exit", done));
    const send = (id: string, method: string, params: object) =>
      child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", id, method, params })}\n`);
    const until = async (ready: () => boolean) => {
      for (let i = 0; i < 1000 && !ready(); i += 1) await Bun.sleep(10);
      expect(ready()).toBe(true);
    };
    send("1", "initialize", { protocol_version: "1", mount_context: defaultMountContext });
    await until(() => lines.some((line) => line.includes('"id":"1"')));
    return { child, lines, stderr: () => stderr, exited, send, until };
  }

  const descriptor = `descriptor: { id: "t", revision: "1", description: "", default_enabled: true, requirements: [] }`;

  test("console output never reaches the protocol stream", async () => {
    const ext = await start(`
      console.log("loading");
      export default { ${descriptor}, setup() { console.info("one"); console.debug("two"); console.table([1]); } };
    `);
    for (const line of ext.lines) expect(() => JSON.parse(line)).not.toThrow();
    await ext.until(() => ext.stderr().includes("two"));
    expect(ext.stderr()).toContain("loading");
    ext.child.kill();
  }, 30_000);

  test("shutdown ends handlers waiting on the host and open timers", async () => {
    const ext = await start(`
      setInterval(() => {}, 1000);
      export default { ${descriptor}, setup(ctx) {
        ctx.registerCommand({ name: "wait", description: "", async execute() { await ctx.host.kvGet("k"); } });
      } };
    `);
    ext.send("2", "command/run", { name: "wait", session: "s", args: "", interactive: true });
    await ext.until(() => ext.lines.some((line) => line.includes("host/kv.get")));
    ext.send("3", "shutdown", {});
    const code = await Promise.race([ext.exited, Bun.sleep(5000).then(() => "still running")]);
    ext.child.kill("SIGKILL");
    expect(code).toBe(0);
    expect(ext.lines.some((line) => JSON.parse(line).id === "3")).toBe(true);
  }, 30_000);
});
