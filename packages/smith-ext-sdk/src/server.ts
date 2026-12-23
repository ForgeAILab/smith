import { createInterface } from "node:readline";
import type { Readable, Writable } from "node:stream";
import { HostClient } from "./host.ts";
import {
  MAX_MESSAGE_BYTES,
  PROTOCOL_VERSION,
  ProtocolError,
  isRecord,
  type CommandRunParams,
  type ContextViewParams,
  type HistoryProjectParams,
  type JsonObject,
  type JsonRpcResponse,
  type ModelInterceptParams,
  type MountContext,
  type ToolCallParams,
  type ToolOutputParams,
  type ToolViewParams,
  type TurnCommitParams,
} from "./protocol.ts";
import { ExtensionContext, type ExtensionModule, type RegisteredHandlers } from "./sdk.ts";

/** How long a stopping extension waits for running handlers. */
const STOP_GRACE_MS = 200;

function requireString(obj: Record<string, unknown>, key: string): string {
  const value = obj[key];
  if (typeof value !== "string") {
    throw new ProtocolError(-32602, `Expected string field '${key}'`);
  }
  return value;
}

function asMountContext(value: unknown): MountContext {
  if (!isRecord(value)) {
    throw new ProtocolError(-32602, "Expected mount_context object");
  }
  return {
    settings: Array.isArray(value["settings"]) ? (value["settings"] as MountContext["settings"]) : [],
    plugin_data_root:
      typeof value["plugin_data_root"] === "string" ? value["plugin_data_root"] : "plugin-data",
    posture: value["posture"] === "read_only" ? "read_only" : "read_write",
    has_image_binding: Boolean(value["has_image_binding"]),
    has_session_history: Boolean(value["has_session_history"]),
    semantic_summary_enabled: Boolean(value["semantic_summary_enabled"]),
    max_input_tokens:
      typeof value["max_input_tokens"] === "number" ? value["max_input_tokens"] : 0,
    built_in_tools: Boolean(value["built_in_tools"]),
    grants: Array.isArray(value["grants"]) ? (value["grants"] as MountContext["grants"]) : [],
  };
}

export class ExtensionServer {
  readonly #module: ExtensionModule;
  readonly #input: Readable;
  readonly #host: HostClient;
  #handlers: RegisteredHandlers | null = null;
  #shutdownRequested = false;

  constructor(module: ExtensionModule, input: Readable, output: Writable) {
    this.#module = module;
    this.#input = input;
    this.#host = new HostClient(output);
  }

  async run(): Promise<void> {
    const rl = createInterface({ input: this.#input, crlfDelay: Infinity });
    const inFlight = new Set<Promise<void>>();

    for await (const line of rl) {
      if (line.trim().length === 0) {
        continue;
      }
      const task = this.#handleLine(line).finally(() => {
        inFlight.delete(task);
      });
      inFlight.add(task);
      if (this.#shutdownRequested) {
        rl.close();
        break;
      }
    }

    // No reply can arrive any more. Handlers waiting for one must fail first,
    // or this would wait for them and they for it.
    this.#host.rejectAllPending("Extension transport closed");
    let timer: ReturnType<typeof setTimeout> | undefined;
    const limit = new Promise<void>((done) => {
      timer = setTimeout(done, STOP_GRACE_MS);
    });
    await Promise.race([Promise.allSettled(inFlight), limit]);
    clearTimeout(timer);
  }

  async #handleLine(line: string): Promise<void> {
    const byteLength = Buffer.byteLength(line, "utf8");
    if (byteLength > MAX_MESSAGE_BYTES) {
      this.#sendError(null, -32600, `Incoming frame exceeds ${MAX_MESSAGE_BYTES} byte limit`);
      return;
    }

    let parsed: unknown;
    try {
      parsed = JSON.parse(line);
    } catch (error) {
      const detail = error instanceof Error ? error.message : "malformed JSON";
      this.#sendError(null, -32700, `Parse error: ${detail}`);
      return;
    }

    if (!isRecord(parsed) || parsed["jsonrpc"] !== "2.0") {
      this.#sendError(null, -32600, "Invalid JSON-RPC 2.0 envelope");
      return;
    }

    if (typeof parsed["method"] !== "string") {
      const response: JsonRpcResponse = {
        jsonrpc: "2.0",
        id:
          typeof parsed["id"] === "string" || typeof parsed["id"] === "number"
            ? parsed["id"]
            : null,
        ...(parsed["result"] !== undefined
          ? { result: parsed["result"] as JsonRpcResponse["result"] }
          : {}),
        ...(isRecord(parsed["error"])
          ? {
              error: {
                code: typeof parsed["error"]["code"] === "number" ? parsed["error"]["code"] : -32603,
                message:
                  typeof parsed["error"]["message"] === "string"
                    ? parsed["error"]["message"]
                    : "Host error",
                ...(parsed["error"]["data"] !== undefined
                  ? { data: parsed["error"]["data"] as JsonRpcResponse["result"] }
                  : {}),
              },
            }
          : {}),
      };
      this.#host.handleResponse(response);
      return;
    }

    const id =
      typeof parsed["id"] === "string" || typeof parsed["id"] === "number"
        ? parsed["id"]
        : undefined;
    const params = isRecord(parsed["params"]) ? parsed["params"] : {};

    try {
      const result = await this.#dispatch(parsed["method"], params);
      if (id !== undefined) {
        this.#host.writeFrame({ jsonrpc: "2.0", id, result });
      }
    } catch (error) {
      if (id !== undefined) {
        if (error instanceof ProtocolError) {
          this.#sendError(id, error.code, error.message);
        } else if (error instanceof Error) {
          this.#sendError(id, -32000, error.message);
        } else {
          this.#sendError(id, -32603, String(error));
        }
      }
    }
  }

  #sendError(id: string | number | null, code: number, message: string): void {
    this.#host.writeFrame({
      jsonrpc: "2.0",
      id,
      error: { code, message },
    });
  }

  #requireHandlers(): RegisteredHandlers {
    if (this.#handlers === null) {
      throw new ProtocolError(-32002, "Extension not initialized");
    }
    return this.#handlers;
  }

  async #dispatch(method: string, params: Record<string, unknown>): Promise<unknown> {
    switch (method) {
      case "initialize": {
        const version = requireString(params, "protocol_version");
        if (version !== PROTOCOL_VERSION) {
          throw new ProtocolError(
            -32602,
            `Unsupported protocol_version '${version}'; expected '${PROTOCOL_VERSION}'`,
          );
        }
        const ctx = new ExtensionContext(asMountContext(params["mount_context"]), this.#host);
        await this.#module.setup(ctx);
        const { mounted, handlers } = ctx.finalize();
        this.#handlers = handlers;
        return {
          protocol_version: PROTOCOL_VERSION,
          descriptor: this.#module.descriptor,
          mounted,
        };
      }

      case "tool/call": {
        const handlers = this.#requireHandlers();
        const id = requireString(params, "id");
        const handler = handlers.tools.get(id);
        if (handler === undefined) {
          throw new ProtocolError(-32601, `Unknown tool '${id}'`);
        }
        const input: ToolCallParams = {
          id,
          session: requireString(params, "session"),
          turn: requireString(params, "turn"),
          request: requireString(params, "request"),
          call_id: requireString(params, "call_id"),
          arguments_json: requireString(params, "arguments_json"),
        };
        return await handler(input);
      }

      case "command/run": {
        const handlers = this.#requireHandlers();
        const name = requireString(params, "name");
        const handler = handlers.commands.get(name);
        if (handler === undefined) {
          throw new ProtocolError(-32601, `Unknown command '${name}'`);
        }
        const input: CommandRunParams = {
          name,
          session: requireString(params, "session"),
          args: typeof params["args"] === "string" ? params["args"] : "",
          interactive: Boolean(params["interactive"]),
        };
        return await handler(input);
      }

      case "pipeline/contribute_context": {
        const handlers = this.#requireHandlers();
        const id = requireString(params, "id");
        const handler = handlers.contextContributors.get(id);
        if (handler === undefined) {
          throw new ProtocolError(-32601, `Unknown context contributor '${id}'`);
        }
        const fragments = await handler(params as unknown as ContextViewParams);
        return { fragments };
      }

      case "pipeline/history_project": {
        const handlers = this.#requireHandlers();
        const id = requireString(params, "id");
        const handler = handlers.historyProjectors.get(id);
        if (handler === undefined) {
          throw new ProtocolError(-32601, `Unknown history projector '${id}'`);
        }
        return await handler(params as unknown as HistoryProjectParams);
      }

      case "pipeline/resolve_tool_view": {
        const handlers = this.#requireHandlers();
        const id = requireString(params, "id");
        const handler = handlers.toolViewResolvers.get(id);
        if (handler === undefined) {
          throw new ProtocolError(-32601, `Unknown tool view resolver '${id}'`);
        }
        return await handler(params as unknown as ToolViewParams);
      }

      case "pipeline/intercept_model": {
        const handlers = this.#requireHandlers();
        const id = requireString(params, "id");
        const handler = handlers.modelInterceptors.get(id);
        if (handler === undefined) {
          throw new ProtocolError(-32601, `Unknown model interceptor '${id}'`);
        }
        return await handler(params as unknown as ModelInterceptParams);
      }

      case "pipeline/process_tool_output": {
        const handlers = this.#requireHandlers();
        const id = requireString(params, "id");
        const handler = handlers.toolOutputProcessors.get(id);
        if (handler === undefined) {
          throw new ProtocolError(-32601, `Unknown tool output processor '${id}'`);
        }
        const outcome = await handler(params as unknown as ToolOutputParams);
        return { outcome };
      }

      case "pipeline/turn_commit": {
        const handlers = this.#requireHandlers();
        const id = requireString(params, "id");
        const handler = handlers.turnCommitHooks.get(id);
        if (handler === undefined) {
          throw new ProtocolError(-32601, `Unknown turn commit hook '${id}'`);
        }
        await handler(params as unknown as TurnCommitParams);
        return {};
      }

      case "observer/event": {
        const handlers = this.#requireHandlers();
        const name = requireString(params, "name");
        const handler = handlers.observers.get(name);
        if (handler !== undefined && isRecord(params["event"])) {
          await handler(params["event"] as JsonObject);
        }
        return {};
      }

      case "watcher/poll": {
        const handlers = this.#requireHandlers();
        const id = requireString(params, "id");
        const handler = handlers.watchers.get(id);
        if (handler === undefined) {
          throw new ProtocolError(-32601, `Unknown watcher '${id}'`);
        }
        const notices = await handler();
        return { notices };
      }

      case "status/read": {
        const handlers = this.#requireHandlers();
        const id = requireString(params, "id");
        const handler = handlers.statuses.get(id);
        if (handler === undefined) {
          throw new ProtocolError(-32601, `Unknown status item '${id}'`);
        }
        const item = await handler();
        return { item };
      }

      case "shutdown": {
        this.#shutdownRequested = true;
        return {};
      }

      default:
        throw new ProtocolError(-32601, `Unknown method '${method}'`);
    }
  }
}
