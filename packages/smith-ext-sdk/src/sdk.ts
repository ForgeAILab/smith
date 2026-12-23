import type { HostClient } from "./host.ts";
import type {
  CommandOutcome,
  CommandRunParams,
  ContextFragment,
  ContextViewParams,
  Contribution,
  Descriptor,
  HistoryProjectParams,
  HistoryProjectResult,
  JsonObject,
  ModelInterceptParams,
  ModelInterceptResult,
  MountContext,
  MountedResult,
  Notice,
  PipelineSpec,
  StatusItem,
  ToolCallParams,
  ToolOutcome,
  ToolOutputParams,
  ToolViewParams,
  ToolViewResult,
  TurnCommitParams,
} from "./protocol.ts";

export type MaybePromise<T> = T | Promise<T>;

export type ToolHandler = (input: ToolCallParams) => MaybePromise<ToolOutcome>;
export type CommandHandler = (input: CommandRunParams) => MaybePromise<CommandOutcome>;
export type ContextHandler = (
  view: ContextViewParams,
) => MaybePromise<readonly ContextFragment[]>;
export type HistoryHandler = (view: HistoryProjectParams) => MaybePromise<HistoryProjectResult>;
export type ToolViewHandler = (view: ToolViewParams) => MaybePromise<ToolViewResult>;
export type ModelInterceptHandler = (
  view: ModelInterceptParams,
) => MaybePromise<ModelInterceptResult>;
export type ToolOutputHandler = (view: ToolOutputParams) => MaybePromise<ToolOutcome>;
export type TurnCommitHandler = (view: TurnCommitParams) => MaybePromise<void>;
export type EventHandler = (event: JsonObject) => MaybePromise<void>;
export type WatcherHandler = () => MaybePromise<readonly Notice[]>;
export type StatusHandler = () => MaybePromise<StatusItem | null>;

export interface RegisteredHandlers {
  readonly tools: Map<string, ToolHandler>;
  readonly commands: Map<string, CommandHandler>;
  readonly contextContributors: Map<string, ContextHandler>;
  readonly historyProjectors: Map<string, HistoryHandler>;
  readonly toolViewResolvers: Map<string, ToolViewHandler>;
  readonly modelInterceptors: Map<string, ModelInterceptHandler>;
  readonly toolOutputProcessors: Map<string, ToolOutputHandler>;
  readonly turnCommitHooks: Map<string, TurnCommitHandler>;
  readonly observers: Map<string, EventHandler>;
  readonly watchers: Map<string, WatcherHandler>;
  readonly statuses: Map<string, StatusHandler>;
}

export class ExtensionContext {
  readonly mountContext: MountContext;
  readonly host: HostClient;
  readonly #contributions: Contribution[] = [];
  readonly #handlers: RegisteredHandlers = {
    tools: new Map(),
    commands: new Map(),
    contextContributors: new Map(),
    historyProjectors: new Map(),
    toolViewResolvers: new Map(),
    modelInterceptors: new Map(),
    toolOutputProcessors: new Map(),
    turnCommitHooks: new Map(),
    observers: new Map(),
    watchers: new Map(),
    statuses: new Map(),
  };
  #inactiveReason: string | null = null;

  constructor(mountContext: MountContext, host: HostClient) {
    this.mountContext = mountContext;
    this.host = host;
  }

  hasCapability(capability: string, root?: string): boolean {
    return this.mountContext.grants.some(
      (grant) =>
        grant.capability === capability && (root === undefined || grant.roots.includes(root)),
    );
  }

  inactive(reason: string): void {
    this.#inactiveReason = reason;
  }

  registerTool(spec: {
    readonly name: string;
    readonly description: string;
    readonly parameters: JsonObject | string;
    readonly execute: ToolHandler;
  }): void {
    const parametersJson =
      typeof spec.parameters === "string" ? spec.parameters : JSON.stringify(spec.parameters);
    this.#contributions.push({
      kind: "tool",
      name: spec.name,
      description: spec.description,
      parameters_json: parametersJson,
    });
    this.#handlers.tools.set(spec.name, spec.execute);
  }

  registerCommand(spec: {
    readonly name: string;
    readonly description: string;
    readonly execute: CommandHandler;
  }): void {
    this.#contributions.push({
      kind: "command",
      name: spec.name,
      description: spec.description,
    });
    this.#handlers.commands.set(spec.name, spec.execute);
  }

  onContext(spec: PipelineSpec, handler: ContextHandler): void {
    this.#contributions.push({ kind: "context_contributor", ...spec });
    this.#handlers.contextContributors.set(spec.id, handler);
  }

  onHistoryProject(spec: PipelineSpec, handler: HistoryHandler): void {
    this.#contributions.push({ kind: "history_projector", ...spec });
    this.#handlers.historyProjectors.set(spec.id, handler);
  }

  onToolView(spec: PipelineSpec, handler: ToolViewHandler): void {
    this.#contributions.push({ kind: "tool_view_resolver", ...spec });
    this.#handlers.toolViewResolvers.set(spec.id, handler);
  }

  onModelIntercept(spec: PipelineSpec, handler: ModelInterceptHandler): void {
    this.#contributions.push({ kind: "model_interceptor", ...spec });
    this.#handlers.modelInterceptors.set(spec.id, handler);
  }

  onToolOutput(spec: PipelineSpec, handler: ToolOutputHandler): void {
    this.#contributions.push({ kind: "tool_output_processor", ...spec });
    this.#handlers.toolOutputProcessors.set(spec.id, handler);
  }

  onTurnCommit(spec: PipelineSpec, handler: TurnCommitHandler): void {
    this.#contributions.push({ kind: "turn_commit_hook", ...spec });
    this.#handlers.turnCommitHooks.set(spec.id, handler);
  }

  onEvent(name: string, handler: EventHandler): void {
    this.#contributions.push({ kind: "observer", name });
    this.#handlers.observers.set(name, handler);
  }

  registerWatcher(name: string, handler: WatcherHandler): void {
    this.#contributions.push({ kind: "watcher", name });
    this.#handlers.watchers.set(name, handler);
  }

  registerStatus(name: string, handler: StatusHandler): void {
    this.#contributions.push({ kind: "status_item", name });
    this.#handlers.statuses.set(name, handler);
  }

  finalize(): { readonly mounted: MountedResult; readonly handlers: RegisteredHandlers } {
    if (this.#inactiveReason !== null) {
      return {
        mounted: { kind: "inactive", reason: this.#inactiveReason },
        handlers: this.#handlers,
      };
    }
    return {
      mounted: { kind: "contributions", contributions: [...this.#contributions] },
      handlers: this.#handlers,
    };
  }
}

export interface ExtensionDefinition {
  readonly id: string;
  readonly revision: string;
  readonly description: string;
  readonly defaultEnabled?: boolean;
  readonly requirements?: readonly string[];
  readonly setup: (ctx: ExtensionContext) => MaybePromise<void>;
}

export interface ExtensionModule {
  readonly descriptor: Descriptor;
  readonly setup: (ctx: ExtensionContext) => MaybePromise<void>;
}

export function defineExtension(def: ExtensionDefinition): ExtensionModule {
  return {
    descriptor: {
      id: def.id,
      revision: def.revision,
      description: def.description,
      default_enabled: def.defaultEnabled ?? true,
      requirements: def.requirements ?? [],
    },
    setup: def.setup,
  };
}

export function textOutcome(text: string, isError = false): ToolOutcome {
  return {
    value: null,
    content: [{ type: "text", text }],
    is_error: isError,
  };
}
