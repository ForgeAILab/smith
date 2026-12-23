export const PROTOCOL_VERSION = "1" as const;
export const MAX_MESSAGE_BYTES = 1024 * 1024;

export type JsonPrimitive = string | number | boolean | null;
export type JsonValue = JsonPrimitive | readonly JsonValue[] | { readonly [key: string]: JsonValue };
export type JsonObject = { readonly [key: string]: JsonValue };

export const LOG_LEVELS = ["trace", "debug", "info", "warning", "error"] as const;
export type LogLevel = (typeof LOG_LEVELS)[number];

export const STATUS_SEVERITIES = ["info", "warning", "error"] as const;
export type StatusSeverity = (typeof STATUS_SEVERITIES)[number];

export const COMMAND_MESSAGE_STATES = ["info", "empty", "error"] as const;
export type CommandMessageState = (typeof COMMAND_MESSAGE_STATES)[number];

export const HTTP_METHODS = ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"] as const;
export type HttpMethod = (typeof HTTP_METHODS)[number];

export type FsRoot = "workspace" | "plugin-data";
export type Posture = "read_only" | "read_write";
export type MessageRole = "system" | "user" | "assistant" | "tool";

export type SettingValue =
  | { readonly kind: "text"; readonly value: string }
  | { readonly kind: "boolean"; readonly value: boolean }
  | { readonly kind: "integer"; readonly value: number };

export interface SettingEntry {
  readonly name: string;
  readonly value: SettingValue;
}

export interface CapabilityGrant {
  readonly capability: string;
  readonly roots: readonly string[];
  readonly hosts: readonly string[];
}

export interface MountContext {
  readonly settings: readonly SettingEntry[];
  readonly plugin_data_root: string;
  readonly posture: Posture;
  readonly has_image_binding: boolean;
  readonly has_session_history: boolean;
  readonly semantic_summary_enabled: boolean;
  readonly max_input_tokens: number;
  readonly built_in_tools: boolean;
  readonly grants: readonly CapabilityGrant[];
}

export interface Descriptor {
  readonly id: string;
  readonly revision: string;
  readonly description: string;
  readonly default_enabled: boolean;
  readonly requirements: readonly string[];
}

export interface PipelineSpec {
  readonly id: string;
  readonly revision: string;
  readonly before?: readonly string[];
  readonly after?: readonly string[];
}

export type Contribution =
  | {
      readonly kind: "tool";
      readonly name: string;
      readonly description: string;
      readonly parameters_json: string;
    }
  | { readonly kind: "command"; readonly name: string; readonly description: string }
  | ({ readonly kind: "context_contributor" } & PipelineSpec)
  | ({ readonly kind: "history_projector" } & PipelineSpec)
  | ({ readonly kind: "tool_view_resolver" } & PipelineSpec)
  | ({ readonly kind: "model_interceptor" } & PipelineSpec)
  | ({ readonly kind: "tool_output_processor" } & PipelineSpec)
  | ({ readonly kind: "turn_commit_hook" } & PipelineSpec)
  | { readonly kind: "observer"; readonly name: string }
  | { readonly kind: "watcher"; readonly name: string }
  | { readonly kind: "status_item"; readonly name: string };

export type MountedResult =
  | { readonly kind: "contributions"; readonly contributions: readonly Contribution[] }
  | { readonly kind: "inactive"; readonly reason: string };

export interface ToolCallParams {
  readonly id: string;
  readonly session: string;
  readonly turn: string;
  readonly request: string;
  readonly call_id: string;
  readonly arguments_json: string;
}

export interface ToolOutcome {
  readonly value: JsonValue;
  readonly content: readonly { readonly type: "text"; readonly text: string }[];
  readonly is_error: boolean;
}

export interface CommandRunParams {
  readonly name: string;
  readonly session: string;
  readonly args: string;
  readonly interactive: boolean;
}

export type CommandOutcome =
  | {
      readonly kind: "message";
      readonly title: string;
      readonly body: string;
      readonly state: CommandMessageState;
    }
  | {
      readonly kind: "submit_prompt";
      readonly text: string;
      readonly display_label?: string;
    }
  | { readonly kind: "no_op" };

export interface ContextFragment {
  readonly id: string;
  readonly kind: string;
  readonly lane: string;
  readonly sequence: number;
  readonly revision: string;
  readonly text: string;
  readonly cache_class?: "stable" | "ephemeral" | "no_cache";
}

export interface ContextViewParams {
  readonly id: string;
  readonly session: string;
  readonly turn: string;
  readonly history: readonly JsonObject[];
  readonly activation: string;
  readonly state: JsonValue;
}

export interface HistoryProjectParams {
  readonly id: string;
  readonly session: string;
  readonly turn: string;
  readonly messages: readonly JsonObject[];
}

export type HistoryProjectResult =
  | { readonly unchanged: true }
  | { readonly unchanged: false; readonly messages: readonly JsonObject[] };

export interface ToolViewParams {
  readonly id: string;
  readonly session: string;
  readonly turn: string;
  readonly available_tools: readonly string[];
}

export interface ToolViewResult {
  readonly deny: readonly string[];
}

export interface ModelInterceptParams {
  readonly id: string;
  readonly session: string;
  readonly turn: string;
  readonly model: string;
  readonly temperature?: number;
  readonly max_output_tokens?: number;
  readonly stop_sequences?: readonly string[];
}

export interface ModelInterceptResult {
  readonly temperature?: number;
  readonly max_output_tokens?: number;
  readonly stop_sequences?: readonly string[];
}

export interface ToolOutputParams {
  readonly id: string;
  readonly session: string;
  readonly turn: string;
  readonly request: string;
  readonly call: { readonly id: string; readonly name: string; readonly arguments_json: string };
  readonly outcome: ToolOutcome;
}

export interface TurnCommitParams {
  readonly id: string;
  readonly session: string;
  readonly turn: string;
  readonly phase: "before_provider" | "committed";
  readonly usage: JsonValue;
}

export interface ObserverEventParams {
  readonly name: string;
  readonly event: JsonObject;
}

export interface Notice {
  readonly text: string;
}

export interface StatusItem {
  readonly name: string;
  readonly label: string;
  readonly severity?: StatusSeverity;
}

export interface HttpHeader {
  readonly name: string;
  readonly value: string;
}

export interface CompletionMessage {
  readonly role: MessageRole;
  readonly text: string;
}

export interface CompletionRequest {
  readonly system?: string;
  readonly messages: readonly CompletionMessage[];
  readonly max_output_tokens: number;
}

export interface CompletionResponse {
  readonly text: string;
  readonly finish_reason: string;
  readonly usage: readonly { readonly kind: string; readonly value: number }[];
}

export interface JsonRpcError {
  readonly code: number;
  readonly message: string;
  readonly data?: JsonValue;
}

export interface JsonRpcRequest {
  readonly jsonrpc: "2.0";
  readonly id?: string | number;
  readonly method: string;
  readonly params?: JsonObject;
}

export interface JsonRpcResponse {
  readonly jsonrpc: "2.0";
  readonly id: string | number | null;
  readonly result?: JsonValue;
  readonly error?: JsonRpcError;
}

export class ProtocolError extends Error {
  readonly code: number;

  constructor(code: number, message: string) {
    super(message);
    this.name = "ProtocolError";
    this.code = code;
  }
}

export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

export function assertNever(value: never): never {
  throw new ProtocolError(-32603, `Unexpected variant: ${String(value)}`);
}
