import type { Writable } from "node:stream";
import {
  MAX_MESSAGE_BYTES,
  ProtocolError,
  isRecord,
  type CompletionRequest,
  type CompletionResponse,
  type FsRoot,
  type HttpHeader,
  type HttpMethod,
  type JsonObject,
  type JsonRpcError,
  type JsonRpcResponse,
  type JsonValue,
  type LogLevel,
} from "./protocol.ts";

export interface HttpResponse {
  readonly status: number;
  readonly headers: readonly HttpHeader[];
  readonly body: Uint8Array;
}

interface PendingCall {
  readonly resolve: (value: unknown) => void;
  readonly reject: (error: Error) => void;
}

export class HostRpcError extends Error {
  readonly code: number;
  readonly data: JsonValue | undefined;

  constructor(error: JsonRpcError) {
    super(error.message);
    this.name = "HostRpcError";
    this.code = error.code;
    this.data = error.data;
  }
}

export class HostClient {
  readonly #output: Writable;
  readonly #pending = new Map<string, PendingCall>();
  #nextId = 1;

  constructor(output: Writable) {
    this.#output = output;
  }

  writeFrame(payload: object): void {
    const line = `${JSON.stringify(payload)}\n`;
    const byteLength = Buffer.byteLength(line, "utf8");
    if (byteLength > MAX_MESSAGE_BYTES) {
      throw new ProtocolError(
        -32602,
        `Outgoing JSON-RPC frame (${byteLength} bytes) exceeds ${MAX_MESSAGE_BYTES} byte limit`,
      );
    }
    this.#output.write(line);
  }

  handleResponse(response: JsonRpcResponse): boolean {
    if (typeof response.id !== "string") {
      return false;
    }
    const entry = this.#pending.get(response.id);
    if (entry === undefined) {
      return false;
    }
    this.#pending.delete(response.id);
    if (response.error !== undefined) {
      entry.reject(new HostRpcError(response.error));
    } else {
      entry.resolve(response.result);
    }
    return true;
  }

  rejectAllPending(reason: string): void {
    const error = new ProtocolError(-32000, reason);
    for (const entry of this.#pending.values()) {
      entry.reject(error);
    }
    this.#pending.clear();
  }

  call(method: string, params: Record<string, unknown>): Promise<unknown> {
    const id = `e-${this.#nextId}`;
    this.#nextId += 1;
    return new Promise<unknown>((resolve, reject) => {
      this.#pending.set(id, { resolve, reject });
      try {
        this.writeFrame({ jsonrpc: "2.0", id, method, params });
      } catch (error) {
        this.#pending.delete(id);
        reject(error instanceof Error ? error : new ProtocolError(-32603, String(error)));
      }
    });
  }

  async log(level: LogLevel, message: string): Promise<void> {
    await this.call("host/log", { level, message });
  }

  async fsRead(root: FsRoot, path: string): Promise<Uint8Array> {
    const result = await this.call("host/fs.read", { root, path });
    if (!isRecord(result) || typeof result["bytes_base64"] !== "string") {
      throw new ProtocolError(-32603, "Invalid host/fs.read response");
    }
    return new Uint8Array(Buffer.from(result["bytes_base64"], "base64"));
  }

  async fsReadText(root: FsRoot, path: string): Promise<string> {
    const bytes = await this.fsRead(root, path);
    return Buffer.from(bytes).toString("utf8");
  }

  async fsWrite(root: FsRoot, path: string, bytes: Uint8Array | string): Promise<void> {
    const encoded =
      typeof bytes === "string"
        ? Buffer.from(bytes, "utf8").toString("base64")
        : Buffer.from(bytes).toString("base64");
    await this.call("host/fs.write", { root, path, bytes_base64: encoded });
  }

  async kvGet(key: string): Promise<Uint8Array | null> {
    const result = await this.call("host/kv.get", { key });
    if (!isRecord(result)) {
      throw new ProtocolError(-32603, "Invalid host/kv.get response");
    }
    const raw = result["value_base64"];
    if (raw === null) {
      return null;
    }
    if (typeof raw !== "string") {
      throw new ProtocolError(-32603, "Invalid host/kv.get value_base64");
    }
    return new Uint8Array(Buffer.from(raw, "base64"));
  }

  async kvSet(key: string, value: Uint8Array | string): Promise<void> {
    const encoded =
      typeof value === "string"
        ? Buffer.from(value, "utf8").toString("base64")
        : Buffer.from(value).toString("base64");
    await this.call("host/kv.set", { key, value_base64: encoded });
  }

  async http(request: {
    readonly method: HttpMethod;
    readonly url: string;
    readonly headers?: readonly HttpHeader[];
    readonly body?: Uint8Array | string;
  }): Promise<HttpResponse> {
    const bodyBase64 =
      request.body === undefined
        ? ""
        : typeof request.body === "string"
          ? Buffer.from(request.body, "utf8").toString("base64")
          : Buffer.from(request.body).toString("base64");
    const result = await this.call("host/http", {
      method: request.method,
      url: request.url,
      headers: request.headers ?? [],
      body_base64: bodyBase64,
    });
    if (
      !isRecord(result) ||
      typeof result["status"] !== "number" ||
      !Array.isArray(result["headers"]) ||
      typeof result["body_base64"] !== "string"
    ) {
      throw new ProtocolError(-32603, "Invalid host/http response");
    }
    const headers: HttpHeader[] = [];
    for (const item of result["headers"]) {
      if (isRecord(item) && typeof item["name"] === "string" && typeof item["value"] === "string") {
        headers.push({ name: item["name"], value: item["value"] });
      }
    }
    return {
      status: result["status"],
      headers,
      body: new Uint8Array(Buffer.from(result["body_base64"], "base64")),
    };
  }

  async sessionHistory(limit: number): Promise<readonly JsonObject[]> {
    const result = await this.call("host/session.history", { limit });
    if (!isRecord(result) || !Array.isArray(result["messages"])) {
      throw new ProtocolError(-32603, "Invalid host/session.history response");
    }
    return result["messages"].filter((item): item is JsonObject => isRecord(item));
  }

  async complete(request: CompletionRequest): Promise<CompletionResponse> {
    const params: Record<string, unknown> = {
      messages: request.messages,
      max_output_tokens: request.max_output_tokens,
    };
    if (request.system !== undefined) {
      params["system"] = request.system;
    }
    const result = await this.call("host/model.complete", params);
    if (
      !isRecord(result) ||
      typeof result["text"] !== "string" ||
      typeof result["finish_reason"] !== "string" ||
      !Array.isArray(result["usage"])
    ) {
      throw new ProtocolError(-32603, "Invalid host/model.complete response");
    }
    const usage: { readonly kind: string; readonly value: number }[] = [];
    for (const item of result["usage"]) {
      if (isRecord(item) && typeof item["kind"] === "string" && typeof item["value"] === "number") {
        usage.push({ kind: item["kind"], value: item["value"] });
      }
    }
    return {
      text: result["text"],
      finish_reason: result["finish_reason"],
      usage,
    };
  }
}
